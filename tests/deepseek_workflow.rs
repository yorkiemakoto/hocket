//! One real scheduler, one CPU slot, one I/O slot, one provider stream.
mod common;
mod deepseek;
#[path = "deepseek/provider.rs"]
mod provider;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{wait_until, HarnessBuilder, WAIT};
use deepseek::{checked_sum, sample, A1, A2, INPUT};
use hocket_core::{
    CommandExecutor, CommandResult, LeaseSummary, NoopBackend, ResourceLedger, Result, Task,
    TaskState, TokioCommandExecutor, WorktreeKind,
};
use provider::Endpoint;
use tokio::sync::Notify;

const PROVIDER: &str = "deepseek";
const B: &str = "printf reuse > block && wc -c < block";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Case {
    Loopback,
    Timeout,
    Cancel,
    Saturated,
    RateLimited,
    Invalid,
    Oversized,
    #[cfg(feature = "deepseek-live")]
    Live,
}

struct Event {
    label: &'static str,
    at: Duration,
    used: [usize; 3],
    // Only a global ledger sample has a provider queue.
    waiters: Option<usize>,
}

struct Trace {
    start: Instant,
    ledger: OnceLock<ResourceLedger>,
    sending: Notify,
    events: Mutex<Vec<Event>>,
}

impl Trace {
    fn record(&self, label: &'static str) {
        let at = self.start.elapsed();
        let ledger = self.ledger.get().unwrap().snapshot();
        let stream = &ledger.llm_providers[PROVIDER];
        assert_eq!(
            (ledger.cpu_slots_total, ledger.io_slots_total, stream.max),
            (1, 1, 1)
        );
        let used = [ledger.cpu_slots_used, ledger.io_slots_used, stream.used];
        self.events.lock().unwrap().push(Event {
            label,
            at,
            used,
            waiters: Some(stream.waiters),
        });
    }

    // Store events are observed on delivery. Retain the published task's
    // leases even if another task already owns the slots by then.
    fn observe(&self, task: &Task) {
        let l = &task.leases;
        self.events.lock().unwrap().push(Event {
            label: task.state.as_str(),
            at: self.start.elapsed(),
            used: [l.cpu as usize, l.io as usize, l.llm_streams.len()],
            waiters: None,
        });
    }

    fn print(&self, case: Case) {
        println!("{case:?} relative_ms CPU/IO/{PROVIDER} cap=1/1/1");
        for e in self.events.lock().unwrap().iter() {
            let time = e.at.as_secs_f64() * 1000.;
            match e.waiters {
                Some(q) => println!("{time:.3} {} ledger={:?} queued={q}", e.label, e.used),
                None => println!("{time:.3} A {} task={:?}", e.label, e.used),
            }
        }
    }

    fn verify(&self, case: Case) {
        let events = self.events.lock().unwrap();
        let event = |name| {
            events
                .iter()
                .find(|e| e.label == name)
                .expect("missing event")
        };
        for name in ["A1_end", "A2_start", "A2_end"] {
            assert_eq!(event(name).used, [1, 1, 0]);
        }
        assert_eq!(event("body_poll").used, [0, 0, 1]);
        assert_eq!(event("response_eof").used[2], 1);
        for name in ["B_start", "B_end"] {
            assert_eq!(&event(name).used[..2], &[1, 1]);
        }
        let time = |name| event(name).at;
        assert!(time("A1_end") <= time("body_poll"));
        assert!(time("response_eof") <= time("A2_start"));
        let inside = time("body_poll") <= time("B_submit")
            && time("B_submit") <= time("B_start")
            && time("B_start") <= time("B_end")
            && time("B_end") <= time("B_completed")
            && time("B_completed") < time("response_eof");
        let duration = time("response_eof") - time("body_poll");
        println!(
            "{case:?} B_completed_in_window={inside} client_window_ms={:.3}",
            duration.as_secs_f64() * 1000.
        );
        assert!(inside, "B did not complete inside the client window");
        assert_eq!(event("B_start").used, [1, 1, 1]);
        assert_eq!(event("B_end").used, [1, 1, 1]);
    }
}

struct Probe {
    trace: Arc<Trace>,
    endpoint: Endpoint,
    input: OnceLock<[u8; 5]>,
    answer: OnceLock<PathBuf>,
}

#[async_trait]
impl CommandExecutor for Probe {
    async fn run(
        &self,
        id: &str,
        cwd: &Path,
        command: &str,
        out: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        let (start, end) = match command {
            A1 => ("A1_start", "A1_end"),
            B => ("B_start", "B_end"),
            A2 => {
                tokio::fs::copy(self.answer.get().unwrap(), cwd.join("sum.txt")).await?;
                ("A2_start", "A2_end")
            }
            _ => unreachable!(),
        };
        self.trace.record(start);
        let result = TokioCommandExecutor::new(Arc::new(NoopBackend))
            .run(id, cwd, command, out, timeout)
            .await?;
        self.trace.record(end);
        assert!(!result.output_truncated);
        match command {
            A1 => self.input.set(sample(&result.stdout)?).unwrap(),
            B => assert_eq!(result.stdout.trim(), "5"),
            A2 => assert_eq!(result.stdout.trim(), "28"),
            _ => unreachable!(),
        }
        Ok(result)
    }
}

async fn run(case: Case) {
    let received = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let endpoint = match case {
        #[cfg(feature = "deepseek-live")]
        Case::Live => Endpoint::Live,
        _ => provider::fixture(case, received.clone(), release.clone()).await,
    };
    let trace = Arc::new(Trace {
        start: Instant::now(),
        ledger: OnceLock::new(),
        sending: Notify::new(),
        events: Mutex::default(),
    });
    let probe = Arc::new(Probe {
        trace: trace.clone(),
        endpoint,
        input: OnceLock::new(),
        answer: OnceLock::new(),
    });
    let timeout = if case == Case::Timeout {
        Duration::from_millis(500)
    } else {
        Duration::from_secs(20)
    };
    let h = HarnessBuilder::new()
        .without_repo()
        .worktree_kind(WorktreeKind::Plain)
        .cpu_slots(1)
        .io_slots(1)
        .llm_streams(HashMap::from([(PROVIDER.into(), 1)]))
        .llm_timeout(timeout)
        .executor(probe.clone())
        .llm(probe.clone())
        .build();
    let scheduler = &h.scheduler;
    let ledger = scheduler.ledger();
    trace.ledger.get_or_init(|| ledger.clone());
    let mut events = scheduler.store().subscribe();
    let mut held =
        (case == Case::Saturated).then(|| ledger.llm().try_acquire(PROVIDER).unwrap().unwrap());
    let mut spec = h.spec(&[A1], 1);
    spec.llm_provider = PROVIDER.into();
    let a = h.submit_spec(spec);
    let queued = wait_until(|| ledger.llm().waiters(PROVIDER) == 1, WAIT, "stream queue");
    tokio::pin!(queued);
    let success = match case {
        Case::Loopback => true,
        #[cfg(feature = "deepseek-live")]
        Case::Live => true,
        _ => false,
    };
    let mut b_submitted = false;
    let mut b_done = false;
    let mut a_done = None;
    let mut a2_done = false;
    let mut stream_seen = false;
    let mut released = false;
    let mut resumed = false;
    loop {
        let task = tokio::select! {
            biased;
            _ = trace.sending.notified(), if success && !b_submitted => {
                trace.record("B_submit");
                h.submit(&[B], 0);
                b_submitted = true;
                continue;
            }
            _ = received.notified(), if case == Case::Cancel => {
                trace.record("cancel_in_flight");
                scheduler.cancel(&a).await.unwrap();
                continue;
            }
            _ = &mut queued, if held.is_some() => {
                trace.record("local_saturation");
                let task = scheduler.task(&a).unwrap();
                assert_eq!(task.state, TaskState::SuspendedLlm);
                assert_eq!(task.leases, LeaseSummary::default());
                scheduler.cancel(&a).await.unwrap();
                assert_eq!(ledger.llm().waiters(PROVIDER), 0);
                assert_eq!(ledger.llm().used(PROVIDER), 1);
                drop(held.take());
                continue;
            }
            event = events.recv() => event.unwrap(),
        };
        if task.id == a {
            trace.observe(&task);
            if task.state == TaskState::SuspendedLlm {
                assert!(!task.leases.cpu && !task.leases.io);
                if task.leases.llm_streams == [PROVIDER] {
                    stream_seen = true;
                } else if stream_seen {
                    released = true;
                }
            }
            if task.state == TaskState::Running && stream_seen {
                assert!(released && task.leases.cpu && task.leases.io);
                resumed = true;
            }
            if task.state.is_terminal() {
                assert_eq!(task.leases, LeaseSummary::default());
                if task.state == TaskState::Completed {
                    assert!(resumed);
                    probe
                        .answer
                        .set(task.output_dir.clone().unwrap().join("llm.txt"))
                        .unwrap();
                    h.submit(&[A2], 0);
                }
                a_done = Some(task);
            }
        } else if task.state.is_terminal() {
            assert_eq!(task.state, TaskState::Completed);
            if task.spec.commands[0] == B {
                trace.record("B_completed");
                b_done = true;
                if case == Case::Loopback {
                    release.notify_one();
                }
            } else {
                a2_done = true;
            }
        }
        if a_done
            .as_ref()
            .is_some_and(|a| a.state != TaskState::Completed || a2_done)
            && (!b_submitted || b_done)
        {
            break;
        }
    }
    h.shutdown().await;
    trace.record("drained");
    trace.print(case);
    assert_eq!(
        (
            ledger.cpu_used(),
            ledger.io_used(),
            ledger.llm().totals(),
            ledger.llm().total_waiters()
        ),
        (0, 0, (0, 1), 0)
    );
    let a = a_done.unwrap();
    if success {
        assert_eq!(
            a.state,
            TaskState::Completed,
            "provider outcome: {:?}",
            a.error
        );
        assert!(b_done && a2_done);
        trace.verify(case);
    } else {
        let reason = match case {
            Case::Timeout => "llm call timed out",
            Case::RateLimited => "provider HTTP 429",
            Case::Invalid => "invalid model answer",
            Case::Oversized => "response too long",
            _ => "",
        };
        if reason.is_empty() {
            assert_eq!(a.state, TaskState::Cancelled);
        } else {
            assert_eq!(a.state, TaskState::Failed);
            assert!(a.error.unwrap().contains(reason));
        }
        let calls = trace
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.label == "body_poll")
            .count();
        assert_eq!(calls, usize::from(case != Case::Saturated));
        assert!(!resumed && !a2_done);
        assert_eq!(scheduler.store().len(), 1);
        assert!(!a.output_dir.unwrap().join("llm.txt").exists());
    }
}

#[tokio::test]
async fn loopback_workflow() {
    tokio::time::timeout(WAIT, run(Case::Loopback))
        .await
        .unwrap();
}

#[tokio::test]
async fn provider_failures_do_not_continue() {
    for case in [
        Case::Timeout,
        Case::Cancel,
        Case::Saturated,
        Case::RateLimited,
        Case::Invalid,
        Case::Oversized,
    ] {
        tokio::time::timeout(WAIT, run(case)).await.unwrap();
    }
}

#[test]
fn reject_untrusted_answers() {
    for text in [
        r#"{"sum":14,"extra":1}"#,
        r#"{"sum":14,"sum":14}"#,
        r#"{"sum":"14"}"#,
        r#"{"sum":15}"#,
        "echo 14",
        &format!(r#"{{"sum":14}}{}"#, " ".repeat(65)),
    ] {
        assert!(checked_sum(text, &INPUT).is_err());
    }
}

#[cfg(feature = "deepseek-live")]
#[tokio::test]
#[ignore = "one paid HTTPS call with a host-provided DEEPSEEK_API_KEY"]
async fn live_deepseek() {
    assert!(std::env::var_os("CI").is_none(), "local execution only");
    tokio::time::timeout(WAIT, run(Case::Live)).await.unwrap();
}
