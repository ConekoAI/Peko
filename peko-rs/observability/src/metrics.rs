//! Metrics - Performance counters

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// Metrics collector
pub struct MetricsCollector {
    /// Counters
    counters: HashMap<String, AtomicU64>,
    /// Gauges (current values). Read by `snapshot` to keep the output
    /// schema stable; currently no production path writes gauges.
    gauges: HashMap<String, AtomicU64>,
}

impl MetricsCollector {
    /// Create new collector
    #[must_use]
    pub fn new() -> Self {
        Self {
            counters: HashMap::new(),
            gauges: HashMap::new(),
        }
    }

    /// Increment counter
    pub fn counter(&mut self, name: &str, value: u64) {
        self.counters
            .entry(name.to_string())
            .or_insert_with(|| AtomicU64::new(0))
            .fetch_add(value, Ordering::Relaxed);
    }

    /// Get all metrics snapshot
    pub async fn snapshot(&self) -> serde_json::Value {
        let counters: HashMap<String, u64> = self
            .counters
            .iter()
            .map(|(k, v)| (k.clone(), v.load(Ordering::Relaxed)))
            .collect();

        let gauges: HashMap<String, u64> = self
            .gauges
            .iter()
            .map(|(k, v)| (k.clone(), v.load(Ordering::Relaxed)))
            .collect();

        serde_json::json!({
            "counters": counters,
            "gauges": gauges,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        })
    }
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}
