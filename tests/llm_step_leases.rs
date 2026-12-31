mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{wait_until, FailingLlm, GatedLlm, HangingLlm, HarnessBuilder, WAIT};
use hocket_core::{LeaseSummary, Task, TaskState};

/// A hung client must not hold a stream forever: the call times out, the task
/// fails and every lease goes back to the ledger.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hanging_llm_client_times_out_and_frees_the_stream() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = HangingLlm::new();
    let harness = HarnessBuilder::new()
        .llm_streams(HashMap::from([("mock".to_string(), 1usize)]))
        .llm(llm.clone())
        .llm_timeout(Duration::from_millis(200))
        .build();

    let id = harness.submit(&["echo before"], 1);
    let failed = harness.wait(&id, TaskState::Failed).await;
    assert!(
        failed
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("llm call timed out"),
        "error: {:?}",
        failed.error
    );
    assert_eq!(failed.leases, LeaseSummary::default(), "no lease survives");
    assert_eq!(llm.entered_count(), 1, "the call was made");

    let ledger = harness.scheduler.ledger();
    assert_eq!(ledger.llm().used("mock"), 0, "the stream is free again");
    assert_eq!(ledger.cpu_used(), 0);
    assert_eq!(ledger.io_used(), 0);
    let stream = ledger
        .llm()
        .try_acquire("mock")
        .expect("known provider")
        .expect("the freed stream can be taken again");
    drop(stream);

    let output_dir = failed.output_dir.expect("output dir");
    assert!(
        !output_dir.join("llm.txt").exists(),
        "a timed out call writes no response"
    );
    assert_eq!(harness.scheduler.metrics_snapshot().tasks_failed, 1);
    harness.shutdown().await;
}

/// A client error must free the stream and the compute slots as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn llm_client_error_frees_all_leases() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = FailingLlm::new("provider exploded");
    let harness = HarnessBuilder::new().llm(llm.clone()).build();

    let id = harness.submit(&["echo hi"], 1);
    let failed = harness.wait(&id, TaskState::Failed).await;
    assert!(
        failed
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("provider exploded"),
        "error: {:?}",
        failed.error
    );
    assert_eq!(failed.leases, LeaseSummary::default());
    assert_eq!(llm.entered_count(), 1);

    let ledger = harness.scheduler.ledger();
    assert_eq!(ledger.llm().used("mock"), 0, "the stream is free again");
    assert_eq!(ledger.cpu_used(), 0);
    assert_eq!(ledger.io_used(), 0);
    harness.shutdown().await;
}

/// File I/O must not hold a lease: llm.txt becomes a FIFO, so the write blocks
/// in open() and the ledger can be inspected while it is in progress.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_lease_is_held_while_writing_llm_txt() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = GatedLlm::new();
    let harness = HarnessBuilder::new().llm(llm.clone()).build();

    let id = harness.submit(&["echo before"], 1);
    harness.wait(&id, TaskState::SuspendedLlm).await;
    wait_until(
        || llm.entered_count() == 1,
        WAIT,
        "the task to enter the LLM client",
    )
    .await;

    // Opening a FIFO for writing blocks until a reader shows up.
    let output_dir = harness
        .scheduler
        .task(&id)
        .expect("task")
        .output_dir
        .expect("output dir");
    std::fs::create_dir_all(&output_dir).expect("output dir");
    let fifo = output_dir.join("llm.txt");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !made {
        eprintln!("SKIPPED: mkfifo is not available");
        return;
    }

    llm.release(1);

    // The stream is released before the write starts.
    wait_until(
        || {
            let task = harness.scheduler.task(&id).expect("task");
            task.state == TaskState::SuspendedLlm && task.leases.llm_streams.is_empty()
        },
        WAIT,
        "the stream lease to be released before the write",
    )
    .await;

    // The write is blocked, so the task cannot have moved on: nothing at all is
    // held while llm.txt is written.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let blocked = harness.scheduler.task(&id).expect("task");
    assert_eq!(
        blocked.state,
        TaskState::SuspendedLlm,
        "the task is still in the LLM step"
    );
    assert_eq!(
        blocked.leases,
        LeaseSummary::default(),
        "no lease while writing"
    );
    let ledger = harness.scheduler.ledger();
    assert_eq!(ledger.llm().used("mock"), 0, "no stream while writing");
    assert_eq!(ledger.cpu_used(), 0, "no cpu slot while writing");
    assert_eq!(ledger.io_used(), 0, "no io slot while writing");

    // Unblock the write by opening the read end.
    let reader_path = fifo.clone();
    let text = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut file = std::fs::File::open(&reader_path).expect("open llm.txt for reading");
        let mut buffer = String::new();
        file.read_to_string(&mut buffer).expect("read llm.txt");
        buffer
    })
    .await
    .expect("reader task");
    assert!(text.contains("gated completion"), "llm.txt: {text}");

    let completed = harness.wait(&id, TaskState::Completed).await;
    assert!(completed.error.is_none());
    harness.shutdown().await;
}

/// Every published snapshot has to agree with the leases it reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snapshots_never_disagree_with_the_lease_summary() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = GatedLlm::new();
    let harness = HarnessBuilder::new().llm(llm.clone()).build();

    let seen: Arc<Mutex<Vec<Task>>> = Arc::new(Mutex::new(Vec::new()));
    let mut events = harness.scheduler.store().subscribe();
    let sink = seen.clone();
    let collector = tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(task) => sink.lock().expect("lock").push(task),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });

    // One task completes after its LLM call, one is cancelled while it waits on
    // the client, so both terminal paths are covered.
    let first = harness.submit(&["echo one"], 1);
    let second = harness.submit(&["echo two"], 1);
    wait_until(
        || llm.entered_count() == 2,
        WAIT,
        "both tasks to enter the LLM client",
    )
    .await;

    let cancelled = harness
        .scheduler
        .cancel(&second)
        .await
        .expect("cancel the suspended task");
    assert_eq!(cancelled.state, TaskState::Cancelled);

    llm.release(1);
    let completed = harness.wait(&first, TaskState::Completed).await;
    assert!(completed.error.is_none());

    collector.abort();
    let snapshots = seen.lock().expect("lock").clone();
    let mut saw_suspended = false;
    let mut resumed = false;
    let mut teardown = false;
    for task in &snapshots {
        let leases = &task.leases;
        match task.state {
            TaskState::Admitted => assert_eq!(
                *leases,
                LeaseSummary::default(),
                "a queued task holds nothing: {task:?}"
            ),
            TaskState::Provisioning | TaskState::Running => {
                if task.id == first && resumed {
                    assert!(!teardown);
                    assert_eq!(*leases, LeaseSummary::default(), "teardown");
                    teardown = true;
                } else {
                    assert!(leases.cpu && leases.io, "compute required: {task:?}");
                    if task.id == first && task.state == TaskState::Running && saw_suspended {
                        resumed = true;
                    }
                }
            }
            TaskState::SuspendedLlm | TaskState::SuspendedTool => {
                assert!(
                    !leases.cpu && !leases.io,
                    "a suspended task must not hold compute: {task:?}"
                );
                saw_suspended |= task.id == first;
            }
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled => assert_eq!(
                *leases,
                LeaseSummary::default(),
                "a terminal task holds no lease: {task:?}"
            ),
        }
        if !leases.llm_streams.is_empty() {
            assert_eq!(
                task.state,
                TaskState::SuspendedLlm,
                "a stream lease outside the LLM step: {task:?}"
            );
        }
    }
    assert!(
        saw_suspended,
        "the collector saw the suspend window: {snapshots:?}"
    );
    harness.shutdown().await;
}
