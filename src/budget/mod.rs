pub mod ledger;
pub mod pricing;

use std::sync::Arc;

use crate::budget::ledger::{Ledger, Reservation};

/// Ensures a reservation is always finalized exactly once.
///
/// - On the happy path the caller awaits [`SettlementGuard::settle`].
/// - If the response stream is dropped (e.g. the client disconnects mid-stream),
///   [`Drop`] spawns an `unconfirmed` settlement so spend is never silently freed.
#[derive(Default)]
pub struct SettlementGuard {
    ledger: Option<Arc<Ledger>>,
    reservation: Option<Reservation>,
}

impl SettlementGuard {
    pub fn new(ledger: Option<Arc<Ledger>>, reservation: Option<Reservation>) -> Self {
        Self {
            ledger,
            reservation,
        }
    }

    pub async fn settle(mut self, actual_micro: i64, prompt_tokens: i64, completion_tokens: i64) {
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            if let Err(err) = ledger
                .settle(&reservation, actual_micro, prompt_tokens, completion_tokens)
                .await
            {
                tracing::error!(error = %err, "failed to settle ledger");
            }
        }
    }

    pub async fn unconfirmed(mut self) {
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            if let Err(err) = ledger.unconfirmed(&reservation).await {
                tracing::error!(error = %err, "failed to mark ledger unconfirmed");
            }
        }
    }

    pub async fn release(mut self, reason: &str) {
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            if let Err(err) = ledger.release(&reservation, reason).await {
                tracing::error!(error = %err, "failed to release ledger reservation");
            }
        }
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

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::error!("dropped reservation outside a tokio runtime; budget stays reserved");
            return;
        };

        handle.spawn(async move {
            if let Err(err) = ledger.unconfirmed(&reservation).await {
                tracing::error!(error = %err, "failed to mark dropped ledger reservation unconfirmed");
            }
        });
    }
}
