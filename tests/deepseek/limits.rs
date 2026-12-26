//! Pure preflight. No defaults for approval, account headroom, rates or spend.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::provider::{Outcome, Usage};
pub const TIERS: [usize; 5] = [32, 128, 256, 512, 1024];
pub const MAX_OUTPUT: u32 = 32;
pub const MAX_INPUT: u32 = 512;
pub const STANDARD_STREAMS: usize = 16;
pub const MAX_STREAMS: usize = 1024;

#[derive(Clone, Copy)]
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
        if get("CI").is_some() {
            return Err("local opt-in required");
        }
        let expanded = match (pair, get("HOCKET_DEEPSEEK_OPT_IN").as_deref()) {
            (true, Some("high-stream-pair")) => true,
            (true, Some("pair")) | (false, Some("single")) => false,
            _ => return Err("local opt-in required"),
        };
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
            if !TIERS.contains(&n) || !(2..=n).contains(&streams) {
                return Err("invalid tier or stream cap");
            }
            if expanded {
                let approved = number("HOCKET_APPROVED_STREAMS")? as usize;
                if streams <= STANDARD_STREAMS || streams > approved || approved > MAX_STREAMS {
                    return Err("invalid high stream approval");
                }
            } else if streams > STANDARD_STREAMS {
                return Err("high stream opt-in required");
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
        if expanded {
            // Each invocation is independent. Never assume zero previous spend.
            let total = number("HOCKET_PROJECT_MICRO_CNY")? as u64 * 1000;
            let prior = get("HOCKET_PRIOR_MICRO_CNY")
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or("missing or invalid prior spend")? as u64
                * 1000;
            if prior + budget > total {
                return Err("budget exceeds remaining project allowance");
            }
        }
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
    remaining: AtomicUsize,
    stopped: AtomicBool,
}

impl Allowance {
    pub fn new(requests: usize) -> Self {
        Self {
            remaining: AtomicUsize::new(requests),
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
