use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

// This is admission/backpressure for Research source work, not a replacement
// for the venue's per-endpoint OKX RateBudget.
const MAX_WAITING_SOURCE_READS: usize = 32;
const MAX_SOURCE_ADMISSION_WAIT: Duration = Duration::from_secs(15);
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceKey {
    pub source: String,
    pub instrument: String,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub closed_only: bool,
    pub schema: u32,
}
struct Entry {
    value: Arc<Vec<okx_research::strategy_registry::Bar>>,
    bytes: usize,
}
#[derive(Clone)]
pub struct SourceCache {
    entries: Arc<Mutex<BTreeMap<SourceKey, Entry>>>,
    locks: Arc<Mutex<BTreeMap<SourceKey, Weak<AsyncMutex<()>>>>>,
    global: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
    max_admission_wait: Duration,
}
impl Default for SourceCache {
    fn default() -> Self {
        Self {
            entries: Default::default(),
            locks: Default::default(),
            global: Arc::new(Semaphore::new(8)),
            waiting: Arc::new(Semaphore::new(MAX_WAITING_SOURCE_READS)),
            max_admission_wait: MAX_SOURCE_ADMISSION_WAIT,
        }
    }
}
impl SourceCache {
    pub async fn load<F, Fut>(
        &self,
        key: SourceKey,
        fetch: F,
    ) -> Result<Arc<Vec<okx_research::strategy_registry::Bar>>, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<okx_research::strategy_registry::Bar>, String>>,
    {
        // Do not make a cache hit wait behind an unrelated slow fetch.
        if let Some(entry) = self.entries.lock().unwrap().get(&key) {
            crate::source_io::candle_cache_hit();
            return Ok(entry.value.clone());
        }
        // A source future waiting for a per-key single-flight or a global
        // read permit must have a bounded queue footprint and a deadline.
        // Both permits are RAII: dropping a cancelled job frees its place.
        let _waiting = self
            .waiting
            .clone()
            .try_acquire_owned()
            .map_err(|_| "SOURCE_ADMISSION_QUEUE_FULL".to_owned())?;
        let deadline = tokio::time::Instant::now() + self.max_admission_wait;
        let lock = {
            let mut locks = self.locks.lock().unwrap();
            locks.retain(|_, v| v.strong_count() > 0);
            if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                locks.insert(key.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        let _guard = tokio::time::timeout_at(deadline, lock.lock())
            .await
            .map_err(|_| "SOURCE_ADMISSION_TIMEOUT")?;
        if let Some(e) = self.entries.lock().unwrap().get(&key) {
            crate::source_io::candle_cache_hit();
            return Ok(e.value.clone());
        }
        let _permit = tokio::time::timeout_at(deadline, self.global.acquire())
            .await
            .map_err(|_| "SOURCE_ADMISSION_TIMEOUT")?
            .map_err(|_| "SOURCE_ADMISSION_CLOSED")?;
        let value = Arc::new(fetch().await?);
        let bytes = value.capacity() * std::mem::size_of::<okx_research::strategy_registry::Bar>();
        if bytes > 256 * 1024 * 1024 {
            return Err("CACHE_MEMORY_LIMIT".into());
        }
        let mut entries = self.entries.lock().unwrap();
        while entries.values().map(|e| e.bytes).sum::<usize>() + bytes > 256 * 1024 * 1024 {
            let k = entries.keys().next().cloned().unwrap();
            entries.remove(&k);
        }
        entries.insert(
            key,
            Entry {
                value: value.clone(),
                bytes,
            },
        );
        Ok(value)
    }
}

impl SourceCache {
    pub async fn permit(&self) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
        let _waiting = self
            .waiting
            .clone()
            .try_acquire_owned()
            .map_err(|_| "SOURCE_ADMISSION_QUEUE_FULL".to_owned())?;
        tokio::time::timeout(self.max_admission_wait, self.global.clone().acquire_owned())
            .await
            .map_err(|_| "SOURCE_ADMISSION_TIMEOUT".to_owned())?
            .map_err(|_| "SOURCE_ADMISSION_CLOSED".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candle_key() -> SourceKey {
        SourceKey {
            source: "candles".into(),
            instrument: "BTC-USDT".into(),
            timeframe_ms: 60_000,
            start_ms: 1_700_000_000_000,
            end_ms: 1_700_000_060_000,
            closed_only: true,
            schema: 1,
        }
    }

    #[tokio::test]
    async fn source_queue_is_bounded_before_dispatch() {
        let cache = SourceCache {
            waiting: Arc::new(Semaphore::new(0)),
            ..Default::default()
        };
        let err = cache
            .load(candle_key(), || async { panic!("must not dispatch") })
            .await
            .err();
        assert_eq!(err.as_deref(), Some("SOURCE_ADMISSION_QUEUE_FULL"));
    }

    #[tokio::test]
    async fn source_admission_timeout_does_not_dispatch() {
        let cache = SourceCache {
            global: Arc::new(Semaphore::new(0)),
            max_admission_wait: Duration::from_millis(10),
            ..Default::default()
        };
        let err = cache
            .load(candle_key(), || async { panic!("must not dispatch") })
            .await
            .err();
        assert_eq!(err.as_deref(), Some("SOURCE_ADMISSION_TIMEOUT"));
        let permit_err = cache.permit().await.err().map(|s| s.to_owned());
        assert_eq!(permit_err.as_deref(), Some("SOURCE_ADMISSION_TIMEOUT"));
    }

    #[tokio::test]
    async fn single_flight_wait_has_same_bounded_deadline() {
        let cache = SourceCache {
            max_admission_wait: Duration::from_millis(20),
            ..Default::default()
        };
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let first_cache = cache.clone();
        let key = candle_key();
        let first_key = key.clone();
        let first = tokio::spawn(async move {
            first_cache
                .load(first_key, || async move {
                    started_tx.send(()).unwrap();
                    release_rx.await.unwrap();
                    Ok(Vec::new())
                })
                .await
        });
        started_rx.await.unwrap();
        let err = cache
            .load(key, || async {
                panic!("single-flight must not fetch twice")
            })
            .await
            .err();
        assert_eq!(err.as_deref(), Some("SOURCE_ADMISSION_TIMEOUT"));
        release_tx.send(()).unwrap();
        first.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn cancellation_returns_source_permits_without_retry() {
        let cache = SourceCache {
            global: Arc::new(Semaphore::new(1)),
            waiting: Arc::new(Semaphore::new(1)),
            ..Default::default()
        };
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let first_cache = cache.clone();
        let first = tokio::spawn(async move {
            first_cache
                .load(candle_key(), || async move {
                    started_tx.send(()).unwrap();
                    std::future::pending::<Result<Vec<okx_research::strategy_registry::Bar>, String>>()
                        .await
                })
                .await
        });
        started_rx.await.unwrap();
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert_eq!(cache.global.available_permits(), 1);
        assert_eq!(cache.waiting.available_permits(), 1);
        cache
            .load(candle_key(), || async { Ok(Vec::new()) })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn combined_fields_share_source_fetch() {
        let c = SourceCache::default();
        let key = SourceKey {
            source: "candles".into(),
            instrument: "BTC".into(),
            timeframe_ms: 1,
            start_ms: 0,
            end_ms: 1,
            closed_only: true,
            schema: 1,
        };
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let f = || {
            let n = n.clone();
            async move {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Vec::new())
            }
        };
        let meter = Arc::new(crate::source_io::SourceIoMeter::default());
        let (a, b) = crate::source_io::observe(meter.clone(), async {
            tokio::join!(c.load(key.clone(), f), c.load(key, f))
        })
        .await;
        a.unwrap();
        b.unwrap();
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(meter.snapshot()["candle_cache_hits"], 1);
    }
    #[test]
    fn cache_key_includes_range_and_version() {
        let a = SourceKey {
            source: "candles".into(),
            instrument: "BTC".into(),
            timeframe_ms: 1,
            start_ms: 0,
            end_ms: 1,
            closed_only: true,
            schema: 1,
        };
        let mut b = a.clone();
        b.schema = 2;
        assert_ne!(a, b);
        b = a.clone();
        b.end_ms = 2;
        assert_ne!(a, b);
    }
}
