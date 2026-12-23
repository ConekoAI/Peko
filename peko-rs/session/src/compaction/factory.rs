//! `BackgroundCompactorFactory` — how the agentic loop gets its compactor.
//!
//! The loop builds a fresh compactor for every run and swaps in that run's
//! quota meter, so it takes a factory rather than a ready
//! `Box<dyn CompactorBackend>`. [`BackgroundCompactorFactoryAdapter`]
//! builds the real [`BackgroundCompactor`]; tests may supply a fake.

use super::background::BackgroundCompactor;
use crate::compaction::CompactorBackend;
use peko_providers::ProviderView;
use peko_quota::QuotaMeter;
use std::sync::Arc;

/// Builds the loop's compactor, once per run.
///
/// `meter` is the principal's quota meter: the compactor's summarization
/// calls are charged to it.
pub trait BackgroundCompactorFactory: Send + Sync + 'static {
    /// Build a fresh `CompactorBackend` configured with the supplied
    /// meter.
    fn build(&self, meter: Arc<QuotaMeter>) -> Box<dyn CompactorBackend>;
}

/// Builds a [`BackgroundCompactor`] over one provider on every `build`.
pub struct BackgroundCompactorFactoryAdapter {
    provider: Arc<dyn ProviderView>,
}

impl BackgroundCompactorFactoryAdapter {
    /// Capture the provider the compactors will call.
    #[must_use]
    pub fn new(provider: Arc<dyn ProviderView>) -> Self {
        Self { provider }
    }
}

impl BackgroundCompactorFactory for BackgroundCompactorFactoryAdapter {
    fn build(&self, meter: Arc<QuotaMeter>) -> Box<dyn CompactorBackend> {
        Box::new(BackgroundCompactor::new(Arc::clone(&self.provider), meter))
    }
}
