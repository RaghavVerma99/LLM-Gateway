pub mod ledger;
pub mod pricing;

use std::sync::Arc;

use crate::budget::ledger::{Ledger, Reservation};
use crate::error::AppError;
use crate::metrics::Metrics;

/// Ensures a reservation is always finalized exactly once.
///
/// - On the happy path the caller awaits [`SettlementGuard::settle`].
/// - If the response stream is dropped (e.g. the client disconnects mid-stream),
///   [`Drop`] spawns an `unconfirmed` settlement so spend is never silently freed.
#[derive(Default)]
pub struct SettlementGuard {
    ledger: Option<Arc<Ledger>>,
    reservation: Option<Reservation>,
    metrics: Option<Arc<Metrics>>,
}

impl SettlementGuard {
    pub fn new(ledger: Option<Arc<Ledger>>, reservation: Option<Reservation>) -> Self {
        Self {
            ledger,
            reservation,
            metrics: None,
        }
    }

    pub fn with_metrics(mut self, metrics: Arc<Metrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub async fn settle(
        mut self,
        actual_micro: i64,
        prompt_tokens: i64,
        completion_tokens: i64,
    ) -> Result<bool, AppError> {
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            let applied = ledger
                .settle(&reservation, actual_micro, prompt_tokens, completion_tokens)
                .await?;
            if applied {
                if let Some(m) = &self.metrics {
                    Metrics::inc(&m.reservations_settled);
                }
                tracing::info!(
                    actual_micro,
                    prompt_tokens,
                    completion_tokens,
                    "ledger settled"
                );
            }
            return Ok(applied);
        }
        Ok(false)
    }

    pub async fn unconfirmed(mut self) -> Result<bool, AppError> {
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            let applied = ledger.unconfirmed(&reservation).await?;
            if applied {
                if let Some(m) = &self.metrics {
                    Metrics::inc(&m.reservations_unconfirmed);
                }
                tracing::warn!("ledger marked unconfirmed");
            }
            return Ok(applied);
        }
        Ok(false)
    }

    pub async fn release(mut self, reason: &str) -> Result<bool, AppError> {
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            let applied = ledger.release(&reservation, reason).await?;
            if applied {
                if let Some(m) = &self.metrics {
                    Metrics::inc(&m.reservations_released);
                }
                tracing::info!(reason, "ledger reservation released");
            }
            return Ok(applied);
        }
        Ok(false)
    }

    pub async fn set_provider(&self, provider: &str) {
        if let (Some(ledger), Some(reservation)) = (&self.ledger, &self.reservation) {
            if let Err(err) = ledger.set_provider(reservation, provider).await {
                tracing::error!(error = %err, provider, "failed to record provider on ledger");
            }
        }
    }
}

impl Drop for SettlementGuard {
    fn drop(&mut self) {
        let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take())
        else {
            return;
        };

        let metrics = self.metrics.take();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::error!("dropped reservation outside a tokio runtime; budget stays reserved");
            return;
        };

        handle.spawn(async move {
            match ledger.unconfirmed(&reservation).await {
                Ok(true) => {
                    if let Some(m) = &metrics {
                        Metrics::inc(&m.reservations_unconfirmed);
                    }
                    tracing::warn!("dropped reservation marked unconfirmed");
                }
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(error = %err, "failed to mark dropped reservation unconfirmed");
                }
            }
        });
    }
}
