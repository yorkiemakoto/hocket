//! Optional HTTP measurements in the scale test. No task IDs leave this module.
use super::deepseek::provider::{Edge, Provider, Usage};
use super::{peak, Runtime};
use hocket_core::{Task, TaskState};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Default, Serialize)]
struct Call {
    // Local to this arm's call list, including slots that never sent a request.
    index: usize,
    // Observed task events for release, direct lease calls for hold.
    stream_wait_us: Option<u64>,
    stream_acquired_us: Option<u64>,
    stream_released_us: Option<u64>,
    entered_us: Option<u64>,
    first_write_us: Option<u64>,
    flushed_us: Option<u64>,
    headers_us: Option<u64>,
    status: Option<u16>,
    eof_us: Option<u64>,
    end_us: Option<u64>,
    error: Option<&'static str>,
    model: Option<&'static str>,
    usage: Option<Usage>,
}

impl Call {
    fn response_seen(&self) -> bool {
        self.headers_us.is_some() || self.eof_us.is_some() || self.usage.is_some()
    }

    // A partial write is enough to make the charge uncertain. Never infer a
    // flush timestamp from it or from a response.
    fn possibly_sent(&self) -> bool {
        self.first_write_us.is_some() || self.flushed_us.is_some() || self.response_seen()
    }

    fn complete(&self) -> bool {
        let times = [
            self.entered_us,
            self.first_write_us,
            self.flushed_us,
            self.headers_us,
            self.eof_us,
            self.end_us,
        ];
        times.iter().all(Option::is_some) && times.is_sorted() && self.usage.is_some()
    }
}

pub struct Calls {
    pub client: Provider,
    indices: OnceLock<HashMap<String, usize>>,
    rows: Mutex<Vec<Call>>,
}

impl Calls {
    pub fn new(client: Provider) -> Self {
        Self {
            client,
            indices: OnceLock::new(),
            rows: Mutex::default(),
        }
    }

    pub fn prepare(&self, ids: &[String]) {
        self.indices
            .set(
                ids.iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, id)| (id, i))
                    .collect(),
            )
            .unwrap();
        *self.rows.lock().unwrap() = (0..ids.len())
            .map(|index| Call {
                index,
                ..Call::default()
            })
            .collect();
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Call)) {
        if let Some(&i) = self.indices.get().unwrap().get(id) {
            f(&mut self.rows.lock().unwrap()[i]);
        }
    }

    pub fn lease(&self, id: &str, us: u64, held: bool) {
        self.update(id, |row| {
            if held {
                row.stream_acquired_us.get_or_insert(us);
            } else if row.stream_acquired_us.is_some() {
                row.stream_released_us.get_or_insert(us);
            } else {
                row.stream_wait_us.get_or_insert(us);
            }
        });
    }

    pub fn observe(&self, task: &Task, us: u64) {
        if task.state == TaskState::SuspendedLlm {
            self.lease(&task.id, us, !task.leases.llm_streams.is_empty());
        } else if task.state.is_terminal() {
            // A failed or interrupted call may go straight to terminal.
            // Never invent a queue entry for a cancelled, undispatched task.
            self.update(&task.id, |row| {
                if row.stream_acquired_us.is_some() {
                    row.stream_released_us.get_or_insert(us);
                }
            });
        }
    }

    pub fn waiting(&self) -> usize {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.entered_us.is_some() && r.end_us.is_none())
            .count()
    }

    pub fn report(&self) -> Value {
        let rows = self.rows.lock().unwrap();
        let mut windows = Vec::new();
        let mut eof_windows = Vec::new();
        let mut totals = [0u64; 4];
        let mut estimate = 0;
        let mut accounted = 0;
        let mut unknown = 0;
        let mut unsent = 0;
        let mut missing_flush = 0;
        let mut missing_eof = 0;
        let mut response_without_flush = 0;
        let plan = self.client.plan();
        for r in rows.iter() {
            if !r.possibly_sent() {
                unsent += 1;
                continue;
            }
            if r.flushed_us.is_none() {
                missing_flush += 1;
                response_without_flush += usize::from(r.response_seen());
            }
            missing_eof += usize::from(r.eof_us.is_none());
            if let (Some(start), Some(end)) = (r.flushed_us, r.eof_us.or(r.end_us)) {
                if start <= end && r.headers_us.is_none_or(|h| start <= h && h <= end) {
                    windows.push((start, end));
                    if r.eof_us.is_some() {
                        eof_windows.push((start, end));
                    }
                }
            }
            if let Some(u) = &r.usage {
                accounted += 1;
                totals[0] += u.prompt_tokens as u64;
                totals[1] += u.completion_tokens as u64;
                totals[2] += u.prompt_cache_hit_tokens as u64;
                totals[3] += u.prompt_cache_miss_tokens as u64;
                if let Some(plan) = plan {
                    estimate += plan.estimate(u);
                }
            } else {
                unknown += 1;
            }
        }
        let (inflight, duration) = peak(&windows);
        let (eof_peak, eof_duration) = peak(&eof_windows);
        let known = |i: usize| (accounted > 0).then_some(totals[i]);
        let known_cost = plan.filter(|_| accounted > 0).map(|_| estimate);
        let complete = rows.iter().all(Call::complete);
        json!({
            "source": if plan.is_some() { "deepseek" } else { "loopback" },
            "complete":complete, "unsent":unsent,
            "flushed":rows.iter().filter(|r|r.flushed_us.is_some()).count(),
            "eof":rows.iter().filter(|r|r.eof_us.is_some()).count(),
            "missing_flush":missing_flush, "response_without_flush":response_without_flush,
            "missing_eof":missing_eof, "eof_windows":eof_windows.len(),
            "http_peak": inflight, "http_peak_us": duration,
            "eof_peak": eof_peak, "eof_peak_us": eof_duration,
            "http_429":rows.iter().filter(|r| r.status == Some(429)).count(), "retries":0,
            "usage_count":accounted, "input":known(0), "output":known(1), "cache_hit":known(2), "cache_miss":known(3),
            "known_estimate_ncny":known_cost,
            "unknown_usage":unknown, "cost_unknown":unknown > 0,
            "total_estimate_ncny":known_cost.filter(|_|complete),
            "calls":*rows,
        })
    }

    pub async fn request(
        &self,
        rt: &Runtime,
        id: &str,
        input: [u8; 5],
    ) -> hocket_core::Result<String> {
        let start = rt.us();
        self.update(id, |r| r.entered_us = Some(start));
        // A scheduler cancellation drops the future. Close the interval even
        // when the client never returned a status or a body.
        struct Pending<'a> {
            rt: &'a Runtime,
            calls: &'a Calls,
            id: &'a str,
            start: u64,
            error: Option<&'static str>,
        }
        impl Drop for Pending<'_> {
            fn drop(&mut self) {
                let end = self.rt.us();
                self.rt.active.lock().unwrap().remove(self.id);
                self.rt.intervals.lock().unwrap().push((self.start, end));
                self.calls.update(self.id, |r| {
                    r.end_us = Some(end);
                    r.error = self.error;
                });
                if let Some(error) = self.error {
                    self.rt.stop(error);
                }
            }
        }
        let mut pending = Pending {
            rt,
            calls: self,
            id,
            start,
            error: Some("interrupted"),
        };
        let result = self
            .client
            .call(input, |edge| {
                let us = rt.us();
                self.update(id, |r| match edge {
                    Edge::WriteStarted => r.first_write_us = Some(us),
                    Edge::Flushed => {
                        r.flushed_us = Some(us);
                        rt.enter(id);
                    }
                    Edge::Headers(status) => {
                        r.status = Some(status);
                        r.headers_us = Some(us);
                    }
                    Edge::Eof => {
                        r.eof_us = Some(us);
                        rt.active.lock().unwrap().remove(id);
                    }
                    Edge::Usage(model, u) => {
                        r.model = Some(model);
                        r.usage = Some(u);
                    }
                });
            })
            .await;
        pending.error = result.as_ref().err().copied();
        result.map_err(|reason| hocket_core::HocketError::Llm(reason.into()))
    }
}

#[tokio::test]
async fn missing_boundaries_cannot_offset_unknown_usage() {
    use crate::deepseek::provider::{Fixture, Reply};
    let fixture = Fixture::start(Reply::Immediate, || {}).await;
    let calls = Calls::new(fixture.client.clone());
    fixture.close().await;
    // Completion order and submission order are independent. One response has
    // usage but no flush. An interrupted peer has a flush but no usage.
    calls.prepare(&["interrupted".into(), "early".into()]);
    calls.update("early", |r| {
        r.entered_us = Some(1);
        r.first_write_us = Some(5);
        r.headers_us = Some(30);
        r.status = Some(200);
        r.eof_us = Some(31);
        r.end_us = Some(32);
        r.usage = Some(Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            prompt_cache_hit_tokens: 4,
            prompt_cache_miss_tokens: 6,
        });
    });
    calls.update("interrupted", |r| {
        r.entered_us = Some(2);
        r.first_write_us = Some(9);
        r.flushed_us = Some(10);
        r.end_us = Some(49);
        r.error = Some("interrupted");
    });
    let report = calls.report();
    for key in [
        "flushed",
        "missing_flush",
        "response_without_flush",
        "eof",
        "missing_eof",
        "unknown_usage",
        "usage_count",
    ] {
        assert_eq!(report[key], 1, "{key}");
    }
    assert_eq!(report["complete"], false);
    assert_eq!(report["cost_unknown"], true);
    assert!(report["total_estimate_ncny"].is_null());
    assert_eq!(report["input"], 10);
    assert_eq!(report["output"], 5);
    assert_eq!(report["eof_windows"], 0);
    assert_eq!(report["http_peak_us"], 39);

    // A late flush cannot turn an earlier response into a timed success.
    calls.update("early", |r| r.flushed_us = Some(31));
    let late = calls.report();
    assert_eq!(late["eof_windows"], 0);
    assert_eq!(late["unknown_usage"], 1);
    assert_eq!(late["complete"], false);

    // A connection failure before any writes is different from a partial write.
    calls.update("interrupted", |r| r.flushed_us = None);
    assert_eq!(calls.report()["unknown_usage"], 1);
    calls.update("interrupted", |r| r.first_write_us = None);
    let unsent = calls.report();
    assert_eq!(unsent["unknown_usage"], 0);
    assert_eq!(unsent["unsent"], 1);
    let mut indices: Vec<_> = unsent["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["index"].as_u64().unwrap())
        .collect();
    indices.sort_unstable();
    assert_eq!(indices, [0, 1]);
}
