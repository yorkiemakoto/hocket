//! Pure preflight. No defaults for approval, account headroom, rates or spend.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::provider::{Outcome, Usage};
pub const TIERS: [usize; 5] = [32, 128, 256, 512, 1024];
pub const MAX_OUTPUT: u32 = 32;
pub const MAX_INPUT: u32 = 512;

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub n: usize,
    pub requests: usize,
    pub streams: usize,
    pub hold_first: bool,
    pub reserved: u64,
    pub budget: u64,
    // Operator-confirmed upper rates in nano-CNY per token, miss / hit / output.
    pub rates: [u64; 3],
}

impl Plan {
    pub fn read(pair: bool, get: impl Fn(&str) -> Option<String>) -> Outcome<Self> {
        let mode = if pair { "pair" } else { "single" };
        if get("CI").is_some() || get("HOCKET_DEEPSEEK_OPT_IN").as_deref() != Some(mode) {
            return Err("local opt-in required");
        }
        let number = |name| {
            get(name)
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|v| *v > 0)
                .ok_or("missing or invalid limit")
        };
        let (n, streams, hold_first) = if pair {
            let n = number("HOCKET_N")? as usize;
            let streams = number("HOCKET_STREAMS")? as usize;
            let first = match get("HOCKET_FIRST").as_deref() {
                Some("hold") => true,
                Some("release") => false,
                _ => return Err("select the first arm"),
            };
            if !TIERS.contains(&n) || !(2..=16).contains(&streams) {
                return Err("invalid tier or stream cap");
            }
            (n, streams, first)
        } else {
            (1, 1, false)
        };
        let requests = number("HOCKET_REQUESTS")? as usize;
        if requests != if pair { 2 * n } else { 1 }
            || streams >= number("HOCKET_FREE_STREAMS")? as usize
        {
            return Err("request allowance or shared headroom");
        }
        let rates = [
            number("HOCKET_MISS_NCNY")? as u64,
            number("HOCKET_HIT_NCNY")? as u64,
            number("HOCKET_OUTPUT_NCNY")? as u64,
        ];
        let budget = number("HOCKET_BUDGET_MICRO_CNY")? as u64 * 1000;
        let reserved = requests as u64
            * (rates[0].max(rates[1]) * MAX_INPUT as u64 + rates[2] * MAX_OUTPUT as u64);
        if reserved > budget {
            return Err("pair or sample exceeds budget");
        }
        Ok(Self {
            n,
            requests,
            streams,
            hold_first,
            rates,
            reserved,
            budget,
        })
    }

    pub fn estimate(&self, usage: &Usage) -> u64 {
        self.rates[0] * usage.prompt_cache_miss_tokens as u64
            + self.rates[1] * usage.prompt_cache_hit_tokens as u64
            + self.rates[2] * usage.completion_tokens as u64
    }
}

pub struct Allowance {
    pub plan: Plan,
    remaining: AtomicUsize,
    stopped: AtomicBool,
}

impl Allowance {
    pub fn new(plan: Plan) -> Self {
        Self {
            plan,
            remaining: AtomicUsize::new(plan.requests),
            stopped: AtomicBool::new(false),
        }
    }

    pub fn reserve(&self) -> Outcome<()> {
        self.check()?;
        self.remaining
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .map(|_| ())
            .map_err(|_| "request limit")
    }

    pub fn check(&self) -> Outcome<()> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err("stopped");
        }
        Ok(())
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}
