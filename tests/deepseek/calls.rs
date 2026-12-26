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
    // Observed task events for release, direct lease calls for hold.
    stream_wait_us: Option<u64>,
    stream_acquired_us: Option<u64>,
    stream_released_us: Option<u64>,
    entered_us: Option<u64>,
    flushed_us: Option<u64>,
    headers_us: Option<u64>,
    status: Option<u16>,
    eof_us: Option<u64>,
    end_us: Option<u64>,
    error: Option<&'static str>,
    model: Option<&'static str>,
    usage: Option<Usage>,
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
        self.rows
            .lock()
            .unwrap()
            .resize_with(ids.len(), Call::default);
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
        let plan = self.client.plan();
        for r in rows.iter() {
            if let (Some(start), Some(end)) = (r.flushed_us, r.eof_us.or(r.end_us)) {
                windows.push((start, end));
                if r.eof_us.is_some() {
                    eof_windows.push((start, end));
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
            }
        }
        let (inflight, duration) = peak(&windows);
        let (eof_peak, eof_duration) = peak(&eof_windows);
        json!({
            "source": if plan.is_some() { "deepseek" } else { "loopback" },
            "flushed": windows.len(), "eof": eof_windows.len(),
            "http_peak": inflight, "http_peak_us": duration,
            "eof_peak": eof_peak, "eof_peak_us": eof_duration,
            "http_429":rows.iter().filter(|r| r.status == Some(429)).count(), "retries":0,
            "usage_count":accounted, "input":totals[0], "output":totals[1], "cache_hit":totals[2], "cache_miss":totals[3],
            "known_estimate_ncny":plan.map(|_|estimate), "pair_reserved_ncny":plan.map(|p|p.reserved),
            "unknown_usage":windows.len().saturating_sub(accounted),
            "budget_ncny":plan.map(|p|p.budget), "calls":*rows,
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
