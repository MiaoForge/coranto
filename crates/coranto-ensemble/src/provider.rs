use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::coordinator::EnsembleReviewRequest;
use crate::error::EnsembleProviderError;
use crate::normalize::RawEnsembleFinding;

/// Heap-allocated `Send` future enabling object-safe async traits without extra crates.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Abstraction over a single coding-agent review provider (`Codex`, `OMP`, `AGY`, or mock).
pub trait EnsembleProvider: Send + Sync {
    /// Stable provider display/attribution name (e.g., `"codex"`, `"omp"`, `"agy"`).
    fn name(&self) -> &str;

    /// Optional per-provider timeout override; falls back to coordinator default when `None`.
    fn timeout_override(&self) -> Option<Duration> {
        None
    }

    /// Executes an independent review pass over the target patch/PR revision.
    fn review<'a>(
        &'a self,
        request: &'a EnsembleReviewRequest,
    ) -> BoxFuture<'a, Result<Vec<RawEnsembleFinding>, EnsembleProviderError>>;
}
