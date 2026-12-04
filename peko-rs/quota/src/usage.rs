//! The usage record's seam (ADR-141 D1).
//!
//! Every model call a peko makes is charged to its [`QuotaMeter`]; a
//! meter that has a [`UsageSink`] also hands that call to it, and the
//! sink (the runtime's, in `peko_core::usage`) writes one line. This
//! crate only carries the call: it knows nothing of files or of whom a
//! run acts for.
//!
//! The acting-for record travels as opaque JSON ([`UsageAttribution`]):
//! `peko-quota` depends only on `peko-message`, and the record is
//! written as JSON anyway. It is set where the run's record is known
//! (the agentic loop, the compactor it builds) and read where the call
//! is charged.

use std::future::Future;
use std::sync::Arc;

use peko_message::TokenUsage;

use super::meter::QuotaMeter;

/// One charged model call, as the charge point has it.
#[derive(Debug, Clone, Copy)]
pub struct UsageCall<'a> {
    /// The configured model (catalog entry id), else the wire model id.
    pub model: &'a str,
    pub usage: &'a TokenUsage,
    /// What the model's price gave for this call; `None` when the model
    /// has no price (ADR-141 D2), which is not the same as free.
    pub cost_usd: Option<f64>,
    /// The acting-for record of the run the call was made for, as JSON;
    /// `None` when the call serves no run (the memory tidy-up, MCP
    /// sampling).
    pub acting_for: Option<&'a serde_json::Value>,
}

/// Where a meter hands its calls. Implementations must not block for
/// long and must never fail the call: a write that fails is theirs to
/// log.
pub trait UsageSink: Send + Sync {
    fn record(&self, call: UsageCall<'_>);
}

tokio::task_local! {
    /// The acting-for record (as JSON) of the run this task works for.
    static ACTING_FOR: Option<Arc<serde_json::Value>>;
}

/// Carries the acting-for record of the run a task works for, so the
/// charge point deep in the call tree can write it (ADR-141 D1). Like
/// [`QuotaScope`](crate::QuotaScope), it does not cross `tokio::spawn`:
/// a worker the run starts re-opens it with [`Self::current`].
pub struct UsageAttribution;

impl UsageAttribution {
    /// Run `fut` with `acting_for` as the record calls inside it carry.
    /// `None` makes calls inside it carry none, whatever an outer scope
    /// set.
    pub async fn with<F, T>(acting_for: Option<Arc<serde_json::Value>>, fut: F) -> T
    where
        F: Future<Output = T>,
    {
        ACTING_FOR.scope(acting_for, fut).await
    }

    /// The record of the innermost scope, if any.
    #[must_use]
    pub fn current() -> Option<Arc<serde_json::Value>> {
        ACTING_FOR.try_with(Clone::clone).ok().flatten()
    }
}

/// Hand `call` to each distinct meter's sink once: a meter that sits in
/// a stack twice still writes one line.
pub fn record_once(meters: &[Arc<QuotaMeter>], call: UsageCall<'_>) {
    let mut seen: Vec<*const QuotaMeter> = Vec::new();
    for meter in meters {
        let ptr = Arc::as_ptr(meter);
        if seen.contains(&ptr) {
            continue;
        }
        seen.push(ptr);
        meter.record_call(call);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QuotaConfig;
    use std::sync::Mutex;

    type Line = (String, Option<f64>, Option<serde_json::Value>);

    #[derive(Default)]
    struct Lines(Mutex<Vec<Line>>);
    impl UsageSink for Lines {
        fn record(&self, call: UsageCall<'_>) {
            self.0.lock().unwrap().push((
                call.model.to_string(),
                call.cost_usd,
                call.acting_for.cloned(),
            ));
        }
    }

    fn usage() -> TokenUsage {
        TokenUsage {
            input: 10,
            output: 2,
            total: 12,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn attribution_is_scoped_and_none_overrides() {
        assert!(UsageAttribution::current().is_none());
        let record = Arc::new(serde_json::json!({ "actor": "user:hub:x" }));
        UsageAttribution::with(Some(Arc::clone(&record)), async {
            assert_eq!(UsageAttribution::current().as_deref(), Some(&*record));
            UsageAttribution::with(None, async {
                assert!(UsageAttribution::current().is_none());
            })
            .await;
        })
        .await;
    }

    #[test]
    fn a_meter_without_a_sink_records_nothing_and_a_repeated_one_records_once() {
        let lines = Arc::new(Lines::default());
        let with_sink = Arc::new(QuotaMeter::new(
            QuotaConfig::default(),
            None,
            chrono::Utc::now(),
        ));
        with_sink.set_usage_sink(Arc::clone(&lines) as Arc<dyn UsageSink>);
        let without = Arc::new(QuotaMeter::unlimited());
        let usage = usage();
        let record = serde_json::json!({ "actor": "user:hub:x" });
        record_once(
            &[Arc::clone(&with_sink), without, Arc::clone(&with_sink)],
            UsageCall {
                model: "haiku",
                usage: &usage,
                cost_usd: None,
                acting_for: Some(&record),
            },
        );
        let lines = lines.0.lock().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], ("haiku".into(), None, Some(record)));
    }
}
