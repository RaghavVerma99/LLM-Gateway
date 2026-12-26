pub mod ledger;
pub mod pricing;

use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::Mutex;
use uuid::Uuid;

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
    active_reservations: Option<Arc<Mutex<HashSet<Uuid>>>>,
    heartbeat_abort: Option<tokio::task::AbortHandle>,
}

impl SettlementGuard {
    pub fn new(ledger: Option<Arc<Ledger>>, reservation: Option<Reservation>) -> Self {
        let mut guard = Self {
            ledger,
            reservation,
            metrics: None,
            active_reservations: None,
            heartbeat_abort: None,
        };
        guard.start_heartbeat();
        guard
    }

    pub fn with_metrics(mut self, metrics: Arc<Metrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub fn with_active_reservations(mut self, active: Arc<Mutex<HashSet<Uuid>>>) -> Self {
        self.active_reservations = Some(active);
        self
    }

    fn start_heartbeat(&mut self) {
        let (Some(ledger), Some(reservation)) = (&self.ledger, &self.reservation) else {
            return;
        };
        let ledger = ledger.clone();
        let reservation = reservation.clone();
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.tick().await; // consume immediate first tick
            loop {
                interval.tick().await;
                match ledger.touch_heartbeat(&reservation).await {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            ledger_id = %reservation.ledger_id,
                            "failed to refresh reservation heartbeat"
                        );
                    }
                }
            }
        });
        self.heartbeat_abort = Some(handle.abort_handle());
    }

    fn stop_heartbeat(&mut self) {
        if let Some(handle) = self.heartbeat_abort.take() {
            handle.abort();
        }
    }

    async fn clear_active(active: &Option<Arc<Mutex<HashSet<Uuid>>>>, reservation: &Reservation) {
        if let Some(active) = active {
            active.lock().await.remove(&reservation.ledger_id);
        }
    }

    pub async fn settle(
        mut self,
        actual_micro: i64,
        prompt_tokens: i64,
        completion_tokens: i64,
    ) -> Result<bool, AppError> {
        self.stop_heartbeat();
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            Self::clear_active(&self.active_reservations, &reservation).await;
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

    pub async fn unconfirmed(mut self, reason: &str) -> Result<bool, AppError> {
        self.stop_heartbeat();
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            Self::clear_active(&self.active_reservations, &reservation).await;
            let applied = ledger.unconfirmed(&reservation, reason).await?;
            if applied {
                if let Some(m) = &self.metrics {
                    Metrics::inc(&m.reservations_unconfirmed);
                }
                tracing::warn!(reason, "ledger marked unconfirmed");
            }
            return Ok(applied);
        }
        Ok(false)
    }

    pub async fn release(mut self, reason: &str) -> Result<bool, AppError> {
        self.stop_heartbeat();
        if let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take()) {
            Self::clear_active(&self.active_reservations, &reservation).await;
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
        self.stop_heartbeat();
        let (Some(ledger), Some(reservation)) = (self.ledger.take(), self.reservation.take())
        else {
            return;
        };

        let metrics = self.metrics.take();
        let active = self.active_reservations.take();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::error!("dropped reservation outside a tokio runtime; budget stays reserved");
            return;
        };

        handle.spawn(async move {
            if let Some(active) = active {
                active.lock().await.remove(&reservation.ledger_id);
            }
            match ledger.unconfirmed(&reservation, "dropped_guard").await {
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
