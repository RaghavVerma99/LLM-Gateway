use sqlx::PgPool;
use uuid::Uuid;

use crate::error::AppError;

/// A successful budget reservation. The row in `usage_ledger` is the audit
/// trail; the `budgets` row holds the running reserved/spent totals.
#[derive(Clone, Debug)]
pub struct Reservation {
    pub ledger_id: Uuid,
    pub user_id: Uuid,
    pub reserved_micro: i64,
}

#[derive(Clone)]
pub struct Ledger {
    pool: PgPool,
}

impl Ledger {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Atomically reserve budget for one request.
    ///
    /// The single UPDATE — with the affordability check in its WHERE clause —
    /// is what makes parallel requests unable to overspend: Postgres serializes
    /// concurrent updates to the same budget row.
    #[allow(clippy::too_many_arguments)]
    pub async fn reserve(
        &self,
        user_id: Uuid,
        api_key_id: Option<Uuid>,
        request_id: &str,
        model: &str,
        provider: &str,
        prompt_tokens: i64,
        reserved_micro: i64,
    ) -> Result<Reservation, AppError> {
        let ledger_id = Uuid::new_v4();
        let mut tx = self.pool.begin().await?;

        sqlx::query(
            r#"
            INSERT INTO usage_ledger
                (id, request_id, user_id, api_key_id, model, provider,
                 prompt_tokens, reserved_micro, status)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'reserved')
            "#,
        )
        .bind(ledger_id)
        .bind(request_id)
        .bind(user_id)
        .bind(api_key_id)
        .bind(model)
        .bind(provider)
        .bind(prompt_tokens)
        .bind(reserved_micro)
        .execute(&mut *tx)
        .await?;

        let updated = sqlx::query(
            r#"
            UPDATE budgets
            SET reserved_micro = reserved_micro + $2,
                updated_at = now()
            WHERE user_id = $1
              AND reserved_micro + spent_micro + $2 <= limit_micro
            "#,
        )
        .bind(user_id)
        .bind(reserved_micro)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Err(AppError::InsufficientBudget);
        }

        tx.commit().await?;

        Ok(Reservation {
            ledger_id,
            user_id,
            reserved_micro,
        })
    }

    /// Convert a reservation into actual spend once usage is known.
    /// Idempotent: if the ledger row is no longer `reserved`, no budget changes are applied.
    pub async fn settle(
        &self,
        reservation: &Reservation,
        actual_micro: i64,
        prompt_tokens: i64,
        completion_tokens: i64,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await?;

        let updated = sqlx::query(
            r#"
            UPDATE usage_ledger
            SET status = 'settled',
                actual_micro = $2,
                prompt_tokens = $3,
                completion_tokens = $4,
                settled_at = now()
            WHERE id = $1 AND status = 'reserved'
            "#,
        )
        .bind(reservation.ledger_id)
        .bind(actual_micro)
        .bind(prompt_tokens)
        .bind(completion_tokens)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }

        sqlx::query(
            r#"
            UPDATE budgets
            SET reserved_micro = GREATEST(reserved_micro - $2, 0),
                spent_micro = spent_micro + GREATEST($3, 0),
                updated_at = now()
            WHERE user_id = $1
            "#,
        )
        .bind(reservation.user_id)
        .bind(reservation.reserved_micro)
        .bind(actual_micro)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    /// The provider never reported usage (client disconnect, timeout, crash).
    /// Charge the reserved amount and flag it — never silently free it.
    /// Idempotent: only applies when the row is still `reserved`.
    pub async fn unconfirmed(
        &self,
        reservation: &Reservation,
        reason: &str,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await?;

        let updated = sqlx::query(
            r#"
            UPDATE usage_ledger
            SET status = 'unconfirmed',
                actual_micro = reserved_micro,
                error = COALESCE(error, $2),
                settled_at = now()
            WHERE id = $1 AND status = 'reserved'
            "#,
        )
        .bind(reservation.ledger_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }

        sqlx::query(
            r#"
            UPDATE budgets
            SET reserved_micro = GREATEST(reserved_micro - $2, 0),
                spent_micro = spent_micro + $2,
                updated_at = now()
            WHERE user_id = $1
            "#,
        )
        .bind(reservation.user_id)
        .bind(reservation.reserved_micro)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    /// Request failed before the provider consumed anything; give it back.
    /// Idempotent: only applies when the row is still `reserved`.
    pub async fn release(&self, reservation: &Reservation, reason: &str) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await?;

        let updated = sqlx::query(
            r#"
            UPDATE usage_ledger
            SET status = 'released',
                error = $2,
                settled_at = now()
            WHERE id = $1 AND status = 'reserved'
            "#,
        )
        .bind(reservation.ledger_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }

        sqlx::query(
            r#"
            UPDATE budgets
            SET reserved_micro = GREATEST(reserved_micro - $2, 0),
                updated_at = now()
            WHERE user_id = $1
            "#,
        )
        .bind(reservation.user_id)
        .bind(reservation.reserved_micro)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    /// Record which provider actually handled the request.
    pub async fn set_provider(
        &self,
        reservation: &Reservation,
        provider: &str,
    ) -> Result<(), AppError> {
        sqlx::query("UPDATE usage_ledger SET provider = $2 WHERE id = $1 AND status = 'reserved'")
            .bind(reservation.ledger_id)
            .bind(provider)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Refresh heartbeat for an in-flight reservation so other replicas do not reap it.
    pub async fn touch_heartbeat(&self, reservation: &Reservation) -> Result<bool, AppError> {
        let updated = sqlx::query(
            "UPDATE usage_ledger SET last_heartbeat_at = now() WHERE id = $1 AND status = 'reserved'",
        )
        .bind(reservation.ledger_id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() > 0)
    }

    /// Record a cache hit with no budget reservation/spend.
    pub async fn record_cache_hit(
        &self,
        user_id: Uuid,
        api_key_id: Option<Uuid>,
        request_id: &str,
        model: &str,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"
            INSERT INTO usage_ledger
                (id, request_id, user_id, api_key_id, model, provider,
                 prompt_tokens, completion_tokens, reserved_micro, actual_micro, status, settled_at)
            VALUES ($1, $2, $3, $4, $5, 'cache', NULL, NULL, 0, 0, 'cache_hit', now())
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(request_id)
        .bind(user_id)
        .bind(api_key_id)
        .bind(model)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Reap stale reserved rows (e.g. process crash before finalization).
    /// Marks them unconfirmed and charges the reservation. Only rows older than `older_than_secs`
    /// are affected to avoid racing active in-flight requests. Active in-process reservations
    /// should be passed in `exclude` so long-running streams are not finalized mid-flight.
    /// Heartbeat is used as a cross-instance safety signal: rows with a fresh heartbeat are skipped.
    pub async fn reap_stale_reserved(
        &self,
        older_than_secs: i64,
        exclude: &std::collections::HashSet<uuid::Uuid>,
    ) -> Result<u64, AppError> {
        let rows = sqlx::query(
            r#"
            SELECT id, user_id, reserved_micro
            FROM usage_ledger
            WHERE status = 'reserved'
              AND created_at < now() - make_interval(secs => $1)
              AND last_heartbeat_at < now() - make_interval(secs => $1)
            ORDER BY created_at ASC
            LIMIT 500
            "#,
        )
        .bind(older_than_secs)
        .fetch_all(&self.pool)
        .await?;

        let mut count = 0_u64;
        for row in rows {
            use sqlx::Row;
            let reservation = Reservation {
                ledger_id: row.get("id"),
                user_id: row.get("user_id"),
                reserved_micro: row.get("reserved_micro"),
            };
            if exclude.contains(&reservation.ledger_id) {
                tracing::debug!(ledger_id = %reservation.ledger_id, "skipping active reservation during reap");
                continue;
            }
            match self
                .unconfirmed(&reservation, "reaped_stale_reservation")
                .await
            {
                Ok(true) => {
                    count += 1;
                    tracing::warn!(
                        ledger_id = %reservation.ledger_id,
                        user_id = %reservation.user_id,
                        reserved_micro = reservation.reserved_micro,
                        "reaped stale reserved ledger row as unconfirmed"
                    );
                }
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(error = %err, ledger_id = %reservation.ledger_id, "failed to reap stale reservation");
                }
            }
        }
        Ok(count)
    }
}
