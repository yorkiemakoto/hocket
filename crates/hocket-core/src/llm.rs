use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::{HocketError, Result};
use crate::ledger::{FifoSemaphore, Lease, LeaseKind};
use crate::lock;
use crate::metrics::Metrics;

/// A model client. Hocket never proxies model traffic: it only owns the quota
/// and the suspend/resume window around the call.
#[async_trait]
pub trait LlmClient: Send + Sync {
    /// Complete the prompt using the given provider.
    async fn complete(&self, provider: &str, prompt: &str) -> Result<String>;

    /// Return a view of this client that simulates the given model latency.
    ///
    /// The default returns None, in which case the scheduler applies the wait
    /// itself while it holds the LLM stream lease.
    fn with_simulated_wait(&self, _wait_ms: u64) -> Option<Arc<dyn LlmClient>> {
        None
    }
}

#[derive(Debug, Default)]
struct MockCounters {
    calls: AtomicU64,
    per_provider: Mutex<HashMap<String, u64>>,
}

/// A deterministic client that sleeps for its configured latency and returns a
/// canned completion. Used by the daemon and by tests.
#[derive(Debug, Clone, Default)]
pub struct MockLlmClient {
    latency_ms: u64,
    counters: Arc<MockCounters>,
}

impl MockLlmClient {
    /// A client that answers immediately.
    pub fn new() -> Self {
        Self::default()
    }

    /// A client that sleeps for the given number of milliseconds before answering.
    pub fn with_latency(latency_ms: u64) -> Self {
        Self {
            latency_ms,
            counters: Arc::new(MockCounters::default()),
        }
    }

    /// Total number of complete calls.
    pub fn calls(&self) -> u64 {
        self.counters.calls.load(Ordering::Relaxed)
    }

    /// Number of complete calls for one provider.
    pub fn calls_for(&self, provider: &str) -> u64 {
        lock(&self.counters.per_provider)
            .get(provider)
            .copied()
            .unwrap_or(0)
    }
}

#[async_trait]
impl LlmClient for MockLlmClient {
    async fn complete(&self, provider: &str, prompt: &str) -> Result<String> {
        self.counters.calls.fetch_add(1, Ordering::Relaxed);
        *lock(&self.counters.per_provider)
            .entry(provider.to_string())
            .or_insert(0) += 1;
        if self.latency_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.latency_ms)).await;
        }
        Ok(format!(
            "mock completion for provider={provider} prompt_bytes={}",
            prompt.len()
        ))
    }

    fn with_simulated_wait(&self, wait_ms: u64) -> Option<Arc<dyn LlmClient>> {
        Some(Arc::new(MockLlmClient {
            latency_ms: wait_ms,
            counters: self.counters.clone(),
        }))
    }
}

/// Per provider quota detail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProviderSnapshot {
    /// Streams in use.
    pub used: usize,
    /// Streams configured.
    pub max: usize,
    /// Acquirers queued.
    pub waiters: usize,
}

struct QuotaInner {
    sems: HashMap<String, FifoSemaphore>,
    metrics: Metrics,
}

/// Per provider LLM stream quota with FIFO queueing.
#[derive(Clone)]
pub struct LlmQuotaManager {
    inner: Arc<QuotaInner>,
}

impl LlmQuotaManager {
    /// Build a manager from a provider to max-streams map.
    pub fn new(max_streams: HashMap<String, usize>, metrics: Metrics) -> Self {
        let sems = max_streams
            .into_iter()
            .map(|(provider, max)| (provider, FifoSemaphore::new(max)))
            .collect();
        Self {
            inner: Arc::new(QuotaInner { sems, metrics }),
        }
    }

    /// Configured streams for a provider, if the provider is known.
    pub fn max_streams(&self, provider: &str) -> Option<usize> {
        self.inner.sems.get(provider).map(FifoSemaphore::total)
    }

    /// Streams in use for a provider.
    pub fn used(&self, provider: &str) -> usize {
        self.inner
            .sems
            .get(provider)
            .map(FifoSemaphore::used)
            .unwrap_or(0)
    }

    /// Acquirers queued for a provider.
    pub fn waiters(&self, provider: &str) -> usize {
        self.inner
            .sems
            .get(provider)
            .map(FifoSemaphore::waiters)
            .unwrap_or(0)
    }

    /// Whether a provider has a usable quota.
    pub fn is_configured(&self, provider: &str) -> bool {
        matches!(self.max_streams(provider), Some(max) if max > 0)
    }

    /// Take a stream without waiting.
    pub fn try_acquire(&self, provider: &str) -> Result<Option<Lease>> {
        let sem = self.sem(provider)?;
        Ok(sem
            .try_acquire()
            .map(|slot| Lease::new(slot, LeaseKind::Llm, Some(provider.to_string()))))
    }

    /// Take a stream, queueing FIFO behind other waiters if the quota is full.
    pub async fn acquire(&self, provider: &str) -> Result<Lease> {
        let sem = self.sem(provider)?;
        let slot = match sem.try_acquire() {
            Some(slot) => slot,
            None => {
                self.inner.metrics.inc_llm_queue_wait();
                sem.acquire().await
            }
        };
        Ok(Lease::new(slot, LeaseKind::Llm, Some(provider.to_string())))
    }

    /// Per provider usage.
    pub fn snapshot(&self) -> BTreeMap<String, LlmProviderSnapshot> {
        self.inner
            .sems
            .iter()
            .map(|(provider, sem)| {
                (
                    provider.clone(),
                    LlmProviderSnapshot {
                        used: sem.used(),
                        max: sem.total(),
                        waiters: sem.waiters(),
                    },
                )
            })
            .collect()
    }

    /// Used and total streams summed over all providers.
    pub fn totals(&self) -> (usize, usize) {
        self.inner.sems.values().fold((0, 0), |(used, total), sem| {
            (used + sem.used(), total + sem.total())
        })
    }

    /// Acquirers queued across all providers.
    pub fn total_waiters(&self) -> usize {
        self.inner.sems.values().map(FifoSemaphore::waiters).sum()
    }

    fn sem(&self, provider: &str) -> Result<&FifoSemaphore> {
        self.inner
            .sems
            .get(provider)
            .ok_or_else(|| HocketError::UnknownProvider(provider.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn mock_client_sleeps_and_counts() {
        let client = MockLlmClient::new();
        let text = client.complete("mock", "hi").await.expect("completion");
        assert!(text.contains("provider=mock"));
        assert_eq!(client.calls(), 1);
        assert_eq!(client.calls_for("mock"), 1);

        let slow = client
            .with_simulated_wait(40)
            .expect("mock supports simulated waits");
        let started = std::time::Instant::now();
        slow.complete("mock", "hi").await.expect("completion");
        assert!(started.elapsed() >= Duration::from_millis(35));
        assert_eq!(client.calls(), 2, "counters are shared with the parent");
    }

    #[tokio::test]
    async fn quota_queues_and_releases_in_order() {
        let manager = LlmQuotaManager::new(
            HashMap::from([("mock".to_string(), 2usize)]),
            Metrics::new(),
        );
        let first = manager.acquire("mock").await.expect("first stream");
        let second = manager.acquire("mock").await.expect("second stream");
        assert_eq!(manager.used("mock"), 2);

        let entered = Arc::new(AtomicUsize::new(0));
        let third = {
            let manager = manager.clone();
            let entered = entered.clone();
            tokio::spawn(async move {
                let lease = manager.acquire("mock").await.expect("third stream");
                entered.fetch_add(1, Ordering::SeqCst);
                lease
            })
        };
        while manager.waiters("mock") == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(manager.waiters("mock"), 1);
        assert_eq!(entered.load(Ordering::SeqCst), 0, "third must still wait");

        drop(first);
        let third = third.await.expect("third task");
        assert_eq!(entered.load(Ordering::SeqCst), 1);
        assert_eq!(manager.used("mock"), 2);
        assert_eq!(manager.waiters("mock"), 0);

        drop(second);
        drop(third);
        assert_eq!(manager.used("mock"), 0);
        assert_eq!(manager.totals(), (0, 2));
    }

    #[tokio::test]
    async fn unknown_provider_is_an_error() {
        let manager = LlmQuotaManager::new(HashMap::new(), Metrics::new());
        assert!(matches!(
            manager.acquire("nope").await,
            Err(HocketError::UnknownProvider(_))
        ));
        assert!(!manager.is_configured("nope"));
        assert_eq!(manager.used("nope"), 0);
    }

    #[tokio::test]
    async fn zero_quota_is_not_usable() {
        let manager = LlmQuotaManager::new(
            HashMap::from([("mock".to_string(), 0usize)]),
            Metrics::new(),
        );
        assert!(!manager.is_configured("mock"));
        assert!(manager
            .try_acquire("mock")
            .expect("known provider")
            .is_none());
    }
}
