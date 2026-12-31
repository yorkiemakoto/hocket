use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::error::Result;
use crate::llm::{LlmProviderSnapshot, LlmQuotaManager};
use crate::lock;
use crate::metrics::Metrics;

/// Which pool a lease belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseKind {
    /// A CPU slot.
    Cpu,
    /// An I/O slot.
    Io,
    /// An LLM stream of one provider.
    Llm,
}

/// One queued acquirer.
#[derive(Default)]
struct Waiter {
    granted: AtomicBool,
    notify: Notify,
}

#[derive(Default)]
struct SemState {
    used: usize,
    waiters: VecDeque<Arc<Waiter>>,
}

struct SemInner {
    total: usize,
    state: Mutex<SemState>,
    released: Option<Arc<Notify>>,
}

/// A counting semaphore that hands a released slot directly to the oldest
/// waiter, so acquisition is FIFO and cancellation safe.
///
/// A released slot is never returned to the pool while a waiter is queued: the
/// releaser grants it to the front waiter instead. If that waiter disappears
/// before it turns the grant into a Slot, the grant is handed on.
#[derive(Clone)]
pub struct FifoSemaphore {
    inner: Arc<SemInner>,
}

impl std::fmt::Debug for FifoSemaphore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.lock();
        f.debug_struct("FifoSemaphore")
            .field("total", &self.inner.total)
            .field("used", &state.used)
            .field("waiters", &state.waiters.len())
            .finish()
    }
}

impl FifoSemaphore {
    /// Create a semaphore with the given number of slots and no notifier.
    pub fn new(total: usize) -> Self {
        Self::with_notifier(total, None)
    }

    /// Create a semaphore that notifies the given channel whenever a slot is freed.
    pub fn with_notifier(total: usize, released: Option<Arc<Notify>>) -> Self {
        Self {
            inner: Arc::new(SemInner {
                total,
                state: Mutex::new(SemState::default()),
                released,
            }),
        }
    }

    /// Configured slot count.
    pub fn total(&self) -> usize {
        self.inner.total
    }

    /// Slots currently held.
    pub fn used(&self) -> usize {
        self.lock().used
    }

    /// Acquirers currently queued.
    pub fn waiters(&self) -> usize {
        self.lock().waiters.len()
    }

    /// Take a slot without waiting. Fails while other acquirers are queued so
    /// the FIFO order is preserved.
    pub fn try_acquire(&self) -> Option<Slot> {
        let mut state = self.lock();
        if state.used < self.inner.total && state.waiters.is_empty() {
            state.used += 1;
            Some(Slot { sem: self.clone() })
        } else {
            None
        }
    }

    /// Take one slot from each semaphore without changing either semaphore
    /// unless both slots are available.
    ///
    /// The state locks are held together while checking and reserving the
    /// slots. Callers must use the same lock order for every pair; the ledger
    /// always passes CPU followed by I/O.
    fn try_acquire_pair(&self, other: &Self) -> Option<(Slot, Slot)> {
        let mut state = self.lock();
        let mut other_state = other.lock();
        if state.used < self.inner.total
            && state.waiters.is_empty()
            && other_state.used < other.inner.total
            && other_state.waiters.is_empty()
        {
            state.used += 1;
            other_state.used += 1;
            Some((Slot { sem: self.clone() }, Slot { sem: other.clone() }))
        } else {
            None
        }
    }

    /// Take a slot, queueing FIFO behind other acquirers if needed.
    pub async fn acquire(&self) -> Slot {
        if let Some(slot) = self.try_acquire() {
            return slot;
        }

        let waiter = Arc::new(Waiter::default());
        {
            let mut state = self.lock();
            if state.used < self.inner.total && state.waiters.is_empty() {
                state.used += 1;
                return Slot { sem: self.clone() };
            }
            state.waiters.push_back(waiter.clone());
        }

        // The guard returns the grant if this future is cancelled after it was
        // handed a slot but before the slot exists.
        let guard = WaitGuard {
            sem: self.clone(),
            waiter: waiter.clone(),
            done: false,
        };
        loop {
            if waiter.granted.load(Ordering::SeqCst) {
                break;
            }
            waiter.notify.notified().await;
        }
        guard.into_slot()
    }

    fn release(&self) {
        {
            let mut state = self.lock();
            if let Some(waiter) = state.waiters.pop_front() {
                waiter.granted.store(true, Ordering::SeqCst);
                waiter.notify.notify_one();
            } else {
                state.used = state.used.saturating_sub(1);
            }
        }
        if let Some(notify) = &self.inner.released {
            notify.notify_one();
        }
    }

    /// A queued acquirer went away: unqueue it, or pass on a grant it never used.
    fn abandon(&self, waiter: &Arc<Waiter>) {
        let granted = {
            let mut state = self.lock();
            if waiter.granted.load(Ordering::SeqCst) {
                true
            } else {
                state.waiters.retain(|queued| !Arc::ptr_eq(queued, waiter));
                false
            }
        };
        if granted {
            self.release();
        }
    }

    fn lock(&self) -> MutexGuard<'_, SemState> {
        lock(&self.inner.state)
    }
}

struct WaitGuard {
    sem: FifoSemaphore,
    waiter: Arc<Waiter>,
    done: bool,
}

impl WaitGuard {
    fn into_slot(mut self) -> Slot {
        self.done = true;
        Slot {
            sem: self.sem.clone(),
        }
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if !self.done {
            self.sem.abandon(&self.waiter);
        }
    }
}

/// One held slot. Dropping it releases the slot back to its semaphore.
#[derive(Debug)]
pub struct Slot {
    sem: FifoSemaphore,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.sem.release();
    }
}

/// An RAII lease over one ledger resource.
pub struct Lease {
    slot: Slot,
    kind: LeaseKind,
    provider: Option<String>,
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease")
            .field("kind", &self.kind)
            .field("provider", &self.provider)
            .field("slot", &self.slot)
            .finish()
    }
}

impl Lease {
    pub(crate) fn new(slot: Slot, kind: LeaseKind, provider: Option<String>) -> Self {
        Self {
            slot,
            kind,
            provider,
        }
    }

    /// Which pool this lease belongs to.
    pub fn kind(&self) -> LeaseKind {
        self.kind
    }

    /// Provider of an LLM stream lease.
    pub fn provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }
}

/// Ledger sizing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LedgerConfig {
    /// CPU slots shared by all tasks.
    pub cpu_slots_total: usize,
    /// I/O slots shared by all tasks.
    pub io_slots_total: usize,
    /// Maximum concurrent LLM streams per provider.
    pub llm_streams: HashMap<String, usize>,
}

/// Point-in-time ledger usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerSnapshot {
    /// CPU slots in use.
    pub cpu_slots_used: usize,
    /// CPU slots configured.
    pub cpu_slots_total: usize,
    /// I/O slots in use.
    pub io_slots_used: usize,
    /// I/O slots configured.
    pub io_slots_total: usize,
    /// LLM streams in use across providers.
    pub llm_streams_used: usize,
    /// LLM streams configured across providers.
    pub llm_streams_total: usize,
    /// Acquirers queued for an LLM stream.
    pub llm_queue_waiters: usize,
    /// Per provider detail.
    pub llm_providers: BTreeMap<String, LlmProviderSnapshot>,
}

struct LedgerInner {
    cpu: FifoSemaphore,
    io: FifoSemaphore,
    llm: LlmQuotaManager,
    capacity: Arc<Notify>,
}

/// The single source of truth for CPU, I/O and LLM stream accounting.
///
/// Every acquire returns an RAII lease; dropping it releases the resource and
/// wakes the next waiter.
#[derive(Clone)]
pub struct ResourceLedger {
    inner: Arc<LedgerInner>,
}

impl ResourceLedger {
    /// Build a ledger from its sizing.
    pub fn new(config: LedgerConfig, metrics: Metrics) -> Self {
        let capacity = Arc::new(Notify::new());
        let cpu = FifoSemaphore::with_notifier(config.cpu_slots_total, Some(capacity.clone()));
        let io = FifoSemaphore::with_notifier(config.io_slots_total, Some(capacity.clone()));
        let llm = LlmQuotaManager::new(config.llm_streams, metrics);
        Self {
            inner: Arc::new(LedgerInner {
                cpu,
                io,
                llm,
                capacity,
            }),
        }
    }

    /// Configured CPU slots.
    pub fn cpu_slots_total(&self) -> usize {
        self.inner.cpu.total()
    }

    /// Configured I/O slots.
    pub fn io_slots_total(&self) -> usize {
        self.inner.io.total()
    }

    /// CPU slots in use.
    pub fn cpu_used(&self) -> usize {
        self.inner.cpu.used()
    }

    /// I/O slots in use.
    pub fn io_used(&self) -> usize {
        self.inner.io.used()
    }

    /// The per provider LLM quota manager.
    pub fn llm(&self) -> &LlmQuotaManager {
        &self.inner.llm
    }

    /// Take a CPU slot if one is free and nobody is queued.
    pub fn try_acquire_cpu(&self) -> Option<Lease> {
        self.inner
            .cpu
            .try_acquire()
            .map(|slot| Lease::new(slot, LeaseKind::Cpu, None))
    }

    /// Take a CPU slot, queueing FIFO if needed.
    pub async fn acquire_cpu(&self) -> Lease {
        Lease::new(self.inner.cpu.acquire().await, LeaseKind::Cpu, None)
    }

    /// Take an I/O slot if one is free and nobody is queued.
    pub fn try_acquire_io(&self) -> Option<Lease> {
        self.inner
            .io
            .try_acquire()
            .map(|slot| Lease::new(slot, LeaseKind::Io, None))
    }

    /// Take an I/O slot, queueing FIFO if needed.
    pub async fn acquire_io(&self) -> Lease {
        Lease::new(self.inner.io.acquire().await, LeaseKind::Io, None)
    }

    /// Take a CPU and an I/O slot together without waiting. Neither slot is
    /// reserved unless both pools have capacity, so a failed pair attempt does
    /// not release a transient lease or wake the admission loop.
    pub fn try_acquire_compute(&self) -> Option<(Lease, Lease)> {
        let (cpu, io) = self.inner.cpu.try_acquire_pair(&self.inner.io)?;
        Some((
            Lease::new(cpu, LeaseKind::Cpu, None),
            Lease::new(io, LeaseKind::Io, None),
        ))
    }

    /// Take a CPU and an I/O slot, queueing FIFO if needed.
    pub async fn acquire_compute(&self) -> (Lease, Lease) {
        loop {
            if let Some(pair) = self.try_acquire_compute() {
                return pair;
            }
            self.wait_for_capacity().await;
        }
    }

    /// Take an LLM stream of the given provider, queueing FIFO if the quota is full.
    pub async fn acquire_llm(&self, provider: &str) -> Result<Lease> {
        self.inner.llm.acquire(provider).await
    }

    /// Resolve once any CPU or I/O slot has been released.
    pub async fn wait_for_capacity(&self) {
        self.inner.capacity.notified().await;
    }

    /// Usage snapshot.
    pub fn snapshot(&self) -> LedgerSnapshot {
        let (llm_used, llm_total) = self.inner.llm.totals();
        LedgerSnapshot {
            cpu_slots_used: self.cpu_used(),
            cpu_slots_total: self.cpu_slots_total(),
            io_slots_used: self.io_used(),
            io_slots_total: self.io_slots_total(),
            llm_streams_used: llm_used,
            llm_streams_total: llm_total,
            llm_queue_waiters: self.inner.llm.total_waiters(),
            llm_providers: self.inner.llm.snapshot(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::Poll;
    use std::time::Duration;

    fn ledger(cpu: usize, io: usize) -> ResourceLedger {
        ResourceLedger::new(
            LedgerConfig {
                cpu_slots_total: cpu,
                io_slots_total: io,
                llm_streams: HashMap::from([("mock".to_string(), 1usize)]),
            },
            Metrics::new(),
        )
    }

    #[test]
    fn lease_releases_on_drop() {
        let ledger = ledger(2, 1);
        assert_eq!(ledger.cpu_used(), 0);

        let cpu = ledger.try_acquire_cpu().expect("free cpu slot");
        let cpu2 = ledger.try_acquire_cpu().expect("second cpu slot");
        assert_eq!(ledger.cpu_used(), 2);
        assert!(ledger.try_acquire_cpu().is_none(), "pool is exhausted");

        drop(cpu);
        assert_eq!(ledger.cpu_used(), 1);
        drop(cpu2);
        assert_eq!(ledger.cpu_used(), 0);
        assert_eq!(ledger.snapshot().cpu_slots_total, 2);
    }

    #[tokio::test]
    async fn direct_cpu_io_acquisition_and_debug_format_are_available() {
        let ledger = ledger(1, 1);
        assert_eq!(ledger.cpu_slots_total(), 1);
        assert_eq!(ledger.io_slots_total(), 1);
        let cpu = ledger.acquire_cpu().await;
        assert_eq!(cpu.kind(), LeaseKind::Cpu);
        let io = ledger.acquire_io().await;
        assert_eq!(io.kind(), LeaseKind::Io);
        assert!(format!("{cpu:?}").contains("Cpu"));
        assert!(format!("{:?}", ledger.inner.cpu).contains("FifoSemaphore"));
        drop((cpu, io));
    }

    #[test]
    fn zero_capacity_pools_reject_nonblocking_acquires() {
        let ledger = ledger(0, 0);
        assert!(ledger.try_acquire_cpu().is_none());
        assert!(ledger.try_acquire_io().is_none());
        assert!(ledger.try_acquire_compute().is_none());
        assert_eq!(ledger.cpu_used(), 0);
        assert_eq!(ledger.io_used(), 0);
    }

    #[test]
    fn compute_pair_is_all_or_nothing() {
        let ledger = ledger(1, 1);
        let io = ledger.try_acquire_io().expect("free io slot");
        assert!(ledger.try_acquire_compute().is_none());
        assert_eq!(ledger.cpu_used(), 0, "cpu must be handed back");
        drop(io);
        let (cpu, io) = ledger.try_acquire_compute().expect("both free");
        assert_eq!(ledger.cpu_used(), 1);
        assert_eq!(ledger.io_used(), 1);
        drop((cpu, io));
        assert_eq!(ledger.io_used(), 0);
    }

    #[tokio::test]
    async fn failed_compute_probe_does_not_notify_capacity() {
        let ledger = ledger(2, 1);
        let io = ledger.try_acquire_io().expect("free io slot");
        let capacity = ledger.inner.capacity.clone();
        let registered = Arc::new(Notify::new());
        let registered_signal = registered.clone();
        let waiter = tokio::spawn(async move {
            let mut notified = Box::pin(capacity.notified());
            std::future::poll_fn(move |cx| {
                if notified.as_mut().poll(cx).is_ready() {
                    Poll::Ready(())
                } else {
                    registered_signal.notify_one();
                    Poll::Pending
                }
            })
            .await;
        });
        registered.notified().await;

        for _ in 0..16 {
            assert!(ledger.try_acquire_compute().is_none());
        }
        tokio::task::yield_now().await;
        assert!(
            !waiter.is_finished(),
            "a failed pair probe must not wake capacity waiters"
        );

        drop(io);
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("capacity waiter should wake after I/O is released")
            .expect("capacity waiter task");
    }

    #[tokio::test]
    async fn acquire_compute_waits_for_the_pair_without_holding_cpu() {
        let ledger = ledger(2, 1);
        let io = ledger.try_acquire_io().expect("free io slot");
        let waiting_ledger = ledger.clone();
        let waiter = tokio::spawn(async move { waiting_ledger.acquire_compute().await });

        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            ledger.cpu_used(),
            0,
            "compute wait must not hold a CPU slot"
        );
        assert_eq!(ledger.io_used(), 1, "the I/O slot remains saturated");
        assert!(
            !waiter.is_finished(),
            "compute acquisition should still wait"
        );

        drop(io);
        let (cpu, io) = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("compute acquisition should wake after I/O is released")
            .expect("compute acquisition task");
        assert_eq!(ledger.cpu_used(), 1);
        assert_eq!(ledger.io_used(), 1);
        drop((cpu, io));
    }

    #[tokio::test]
    async fn fifo_order_is_preserved() {
        let sem = FifoSemaphore::new(1);
        let held = sem.acquire().await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();
        for i in 0..3usize {
            let acquirer = sem.clone();
            let order = order.clone();
            handles.push(tokio::spawn(async move {
                let _slot = acquirer.acquire().await;
                lock(&order).push(i);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }));
            // Queue the acquirers one at a time so the FIFO order is defined.
            while sem.waiters() < i + 1 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        drop(held);
        for handle in handles {
            handle.await.expect("acquirer task");
        }
        assert_eq!(*lock(&order), vec![0, 1, 2]);
    }

    #[tokio::test]
    async fn try_acquire_respects_queued_waiters() {
        let sem = FifoSemaphore::new(1);
        let held = sem.acquire().await;
        let queued = Arc::new(AtomicBool::new(false));
        let flag = queued.clone();
        let waiter_sem = sem.clone();
        let waiter = tokio::spawn(async move {
            let slot = waiter_sem.acquire().await;
            flag.store(true, Ordering::SeqCst);
            drop(slot);
        });
        while sem.waiters() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(sem.try_acquire().is_none(), "queued waiter goes first");
        drop(held);
        waiter.await.expect("waiter task");
        assert!(
            queued.load(Ordering::SeqCst),
            "the waiter received the slot"
        );
        assert_eq!(sem.used(), 0, "the waiter released it when it finished");
    }

    #[tokio::test]
    async fn cancelled_waiter_does_not_leak_a_slot() {
        let sem = FifoSemaphore::new(1);
        let held = sem.acquire().await;

        let waiter = {
            let sem = sem.clone();
            tokio::spawn(async move {
                let _slot = sem.acquire().await;
            })
        };
        while sem.waiters() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        waiter.abort();
        let _ = waiter.await;
        while sem.waiters() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        drop(held);
        assert_eq!(sem.used(), 0);
        assert!(sem.try_acquire().is_some(), "slot must be reusable");
    }

    #[test]
    fn cancelling_a_granted_waiter_hands_the_slot_to_its_successor() {
        use std::task::{Context, Waker};

        // Poll manually so cancellation is exactly between the grant and
        // the next poll, before the first future can construct its Slot.
        let sem = FifoSemaphore::new(1);
        let held = sem.try_acquire().unwrap();
        let mut next = std::pin::pin!(sem.acquire());
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut first = std::pin::pin!(sem.acquire());
            assert!(first.as_mut().poll(&mut cx).is_pending());
            assert!(next.as_mut().poll(&mut cx).is_pending());
            assert_eq!(sem.waiters(), 2);
            drop(held);
            assert_eq!(sem.waiters(), 1);
            assert!(sem.try_acquire().is_none());
        } // Dropping the first future cancels the unclaimed grant.
        assert_eq!(sem.waiters(), 0);
        assert_eq!(sem.used(), 1);
        assert!(sem.try_acquire().is_none());
        let Poll::Ready(slot) = next.as_mut().poll(&mut cx) else {
            panic!("the grant was lost");
        };
        drop(slot);
        assert_eq!(sem.used(), 0);
        assert!(sem.try_acquire().is_some());
    }

    #[tokio::test]
    async fn queued_waiter_receives_a_released_slot_and_notifier_fires() {
        let released = Arc::new(Notify::new());
        let sem = FifoSemaphore::with_notifier(1, Some(released.clone()));
        let held = sem.acquire().await;
        let waiter_sem = sem.clone();
        let waiter = tokio::spawn(async move { waiter_sem.acquire().await });
        while sem.waiters() == 0 {
            tokio::task::yield_now().await;
        }
        drop(held);
        tokio::time::timeout(Duration::from_secs(1), released.notified())
            .await
            .expect("release notifier");
        let slot = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter")
            .expect("waiter task");
        assert_eq!(sem.used(), 1);
        drop(slot);
        assert_eq!(sem.used(), 0);
    }

    #[tokio::test]
    async fn llm_lease_reports_provider() {
        let ledger = ledger(1, 1);
        let lease = ledger
            .acquire_llm("mock")
            .await
            .expect("configured provider");
        assert_eq!(lease.kind(), LeaseKind::Llm);
        assert_eq!(lease.provider(), Some("mock"));
        assert_eq!(ledger.llm().used("mock"), 1);
        drop(lease);
        assert_eq!(ledger.llm().used("mock"), 0);
        assert!(matches!(
            ledger.acquire_llm("nope").await,
            Err(crate::HocketError::UnknownProvider(_))
        ));
    }
}
