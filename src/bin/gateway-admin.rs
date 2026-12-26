use clap::{Parser, Subcommand};
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;
use uuid::Uuid;

use llm_gateway::auth::keys;

#[derive(Parser)]
#[command(name = "gateway-admin", about = "Admin CLI for the LLM Gateway")]
struct Cli {
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a user and print its id.
    CreateUser { email: String },
    /// Create an API key for a user; the raw key is printed once.
    CreateKey {
        user_id: Uuid,
        #[arg(long)]
        name: Option<String>,
        /// Requests per minute allowed for this key.
        #[arg(long, default_value_t = 60)]
        rpm: i64,
    },
    /// Set a user's hard budget cap in micro-USD (1 USD = 1,000,000).
    SetBudget { user_id: Uuid, micro: i64 },
    /// List a user's API key prefixes.
    ListKeys { user_id: Uuid },
    /// Revoke an API key.
    RevokeKey { key_id: Uuid },
    /// List unconfirmed ledger rows that may need operator review.
    ListUnconfirmed {
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// Mark an unconfirmed ledger row as reconciled after manual review.
    /// If --actual-micro is provided, adjusts the user's spent budget by (actual - reserved).
    ResolveUnconfirmed {
        ledger_id: Uuid,
        #[arg(long)]
        note: Option<String>,
        /// Actual cost in micro-USD if known. Adjusts budget delta against the reserved charge.
        #[arg(long)]
        actual_micro: Option<i64>,
    },
    /// List stale reserved rows (possibly orphaned by a crash).
    ListReserved {
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// Reap stale reserved rows as unconfirmed (charges reservation). Use after crash/restart.
    ReapReserved {
        /// Only reap rows older than this many seconds.
        #[arg(long, default_value_t = 300)]
        older_than_secs: i64,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&cli.database_url)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;

    match cli.command {
        Command::CreateUser { email } => {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
                .bind(id)
                .bind(&email)
                .execute(&pool)
                .await?;
            println!("user_id={id}");
        }

        Command::CreateKey { user_id, name, rpm } => {
            let raw = keys::generate_key();
            let hash = keys::hash_key(&raw);
            let prefix = keys::display_prefix(&raw);
            let id = Uuid::new_v4();

            sqlx::query(
                r#"
                INSERT INTO api_keys (id, user_id, key_prefix, key_hash, name, rpm_limit)
                VALUES ($1, $2, $3, $4, $5, $6)
                "#,
            )
            .bind(id)
            .bind(user_id)
            .bind(&prefix)
            .bind(&hash)
            .bind(name.as_deref())
            .bind(rpm)
            .execute(&pool)
            .await?;

            println!("key_id={id}");
            println!("api_key={raw}");
            println!();
            println!("Store this key now. Only its hash is stored and it cannot be recovered.");
        }

        Command::SetBudget { user_id, micro } => {
            sqlx::query(
                r#"
                INSERT INTO budgets (user_id, limit_micro)
                VALUES ($1, $2)
                ON CONFLICT (user_id)
                DO UPDATE SET limit_micro = EXCLUDED.limit_micro, updated_at = now()
                "#,
            )
            .bind(user_id)
            .bind(micro)
            .execute(&pool)
            .await?;
            println!("budget set: user_id={user_id} limit_micro={micro}");
        }

        Command::ListKeys { user_id } => {
            let rows = sqlx::query(
                r#"
                SELECT id, key_prefix, name, revoked_at
                FROM api_keys
                WHERE user_id = $1
                ORDER BY created_at DESC
                "#,
            )
            .bind(user_id)
            .fetch_all(&pool)
            .await?;

            for row in rows {
                let id: Uuid = row.get("id");
                let prefix: String = row.get("key_prefix");
                let name: Option<String> = row.get("name");
                let revoked: Option<chrono::DateTime<chrono::Utc>> = row.get("revoked_at");
                let state = if revoked.is_some() {
                    "revoked"
                } else {
                    "active"
                };
                println!(
                    "key_id={id} prefix={prefix} name={} state={state}",
                    name.as_deref().unwrap_or("-")
                );
            }
        }

        Command::RevokeKey { key_id } => {
            let result = sqlx::query(
                "UPDATE api_keys SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
            )
            .bind(key_id)
            .execute(&pool)
            .await?;
            println!("revoked={} key_id={key_id}", result.rows_affected());
        }

        Command::ListUnconfirmed { limit } => {
            let rows = sqlx::query(
                r#"
                SELECT id, request_id, user_id, model, provider, reserved_micro, actual_micro, error, reconciled_note, created_at
                FROM usage_ledger
                WHERE status = 'unconfirmed'
                ORDER BY created_at DESC
                LIMIT $1
                "#,
            )
            .bind(limit)
            .fetch_all(&pool)
            .await?;

            for row in rows {
                let id: Uuid = row.get("id");
                let request_id: String = row.get("request_id");
                let user_id: Uuid = row.get("user_id");
                let model: String = row.get("model");
                let provider: String = row.get("provider");
                let reserved_micro: i64 = row.get("reserved_micro");
                let actual_micro: Option<i64> = row.get("actual_micro");
                let error: Option<String> = row.try_get("error").ok();
                let reconciled_note: Option<String> = row.try_get("reconciled_note").ok();
                let created_at: chrono::DateTime<chrono::Utc> = row.get("created_at");
                println!(
                    "ledger_id={id} request_id={request_id} user_id={user_id} model={model} provider={provider} reserved_micro={reserved_micro} actual_micro={} error={} reconciled_note={} created_at={}",
                    actual_micro
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "-".into()),
                    error.unwrap_or_else(|| "-".into()),
                    reconciled_note.unwrap_or_else(|| "-".into()),
                    created_at.to_rfc3339()
                );
            }
        }

        Command::ResolveUnconfirmed {
            ledger_id,
            note,
            actual_micro,
        } => {
            let note = note.unwrap_or_else(|| "manually reconciled".to_string());
            let mut tx = pool.begin().await?;
            let row = sqlx::query(
                r#"
                SELECT user_id, reserved_micro, actual_micro
                FROM usage_ledger
                WHERE id = $1 AND status = 'unconfirmed'
                FOR UPDATE
                "#,
            )
            .bind(ledger_id)
            .fetch_optional(&mut *tx)
            .await?;

            let Some(row) = row else {
                println!("reconciled=0 ledger_id={ledger_id} (not found or not unconfirmed)");
                return Ok(());
            };

            let user_id: Uuid = row.get("user_id");
            let reserved_micro: i64 = row.get("reserved_micro");
            let current_actual: Option<i64> = row.get("actual_micro");
            let charged_micro = current_actual.unwrap_or(reserved_micro);
            let final_actual = actual_micro.unwrap_or(charged_micro);
            let delta = final_actual - charged_micro;

            sqlx::query(
                r#"
                UPDATE usage_ledger
                SET status = 'reconciled',
                    actual_micro = $2,
                    reconciled_note = $3,
                    reconciled_at = now(),
                    settled_at = COALESCE(settled_at, now())
                WHERE id = $1 AND status = 'unconfirmed'
                "#,
            )
            .bind(ledger_id)
            .bind(final_actual)
            .bind(&note)
            .execute(&mut *tx)
            .await?;

            if delta != 0 {
                sqlx::query(
                    r#"
                    UPDATE budgets
                    SET spent_micro = GREATEST(spent_micro + $2, 0),
                        updated_at = now()
                    WHERE user_id = $1
                    "#,
                )
                .bind(user_id)
                .bind(delta)
                .execute(&mut *tx)
                .await?;
            }

            tx.commit().await?;
            println!(
                "reconciled=1 ledger_id={ledger_id} actual_micro={final_actual} budget_delta_micro={delta}"
            );
        }

        Command::ListReserved { limit } => {
            let rows = sqlx::query(
                r#"
                SELECT id, request_id, user_id, model, provider, reserved_micro, created_at
                FROM usage_ledger
                WHERE status = 'reserved'
                ORDER BY created_at DESC
                LIMIT $1
                "#,
            )
            .bind(limit)
            .fetch_all(&pool)
            .await?;

            for row in rows {
                let id: Uuid = row.get("id");
                let request_id: String = row.get("request_id");
                let user_id: Uuid = row.get("user_id");
                let model: String = row.get("model");
                let provider: String = row.get("provider");
                let reserved_micro: i64 = row.get("reserved_micro");
                let created_at: chrono::DateTime<chrono::Utc> = row.get("created_at");
                println!(
                    "ledger_id={id} request_id={request_id} user_id={user_id} model={model} provider={provider} reserved_micro={reserved_micro} created_at={}",
                    created_at.to_rfc3339()
                );
            }
        }

        Command::ReapReserved { older_than_secs } => {
            let rows = sqlx::query(
                r#"
                SELECT id, user_id, reserved_micro
                FROM usage_ledger
                WHERE status = 'reserved'
                  AND created_at < now() - make_interval(secs => $1)
                ORDER BY created_at ASC
                LIMIT 500
                "#,
            )
            .bind(older_than_secs)
            .fetch_all(&pool)
            .await?;

            let mut reaped = 0_u64;
            for row in rows {
                let ledger_id: Uuid = row.get("id");
                let user_id: Uuid = row.get("user_id");
                let reserved_micro: i64 = row.get("reserved_micro");
                let mut tx = pool.begin().await?;
                let updated = sqlx::query(
                    r#"
                    UPDATE usage_ledger
                    SET status = 'unconfirmed',
                        actual_micro = reserved_micro,
                        error = COALESCE(error, 'reaped_stale_reservation'),
                        settled_at = now()
                    WHERE id = $1 AND status = 'reserved'
                    "#,
                )
                .bind(ledger_id)
                .execute(&mut *tx)
                .await?;
                if updated.rows_affected() == 0 {
                    tx.rollback().await?;
                    continue;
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
                .bind(user_id)
                .bind(reserved_micro)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                reaped += 1;
                println!("reaped ledger_id={ledger_id} user_id={user_id} reserved_micro={reserved_micro}");
            }
            println!("reaped_total={reaped}");
        }
    }

    Ok(())
}
