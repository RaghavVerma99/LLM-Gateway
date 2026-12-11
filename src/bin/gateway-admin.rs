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
    ResolveUnconfirmed {
        ledger_id: Uuid,
        #[arg(long)]
        note: Option<String>,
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
                SELECT id, request_id, user_id, model, provider, reserved_micro, actual_micro, created_at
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
                let created_at: chrono::DateTime<chrono::Utc> = row.get("created_at");
                println!(
                    "ledger_id={id} request_id={request_id} user_id={user_id} model={model} provider={provider} reserved_micro={reserved_micro} actual_micro={} created_at={}",
                    actual_micro.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                    created_at.to_rfc3339()
                );
            }
        }

        Command::ResolveUnconfirmed { ledger_id, note } => {
            let note = note.unwrap_or_else(|| "manually reconciled".to_string());
            let result = sqlx::query(
                r#"
                UPDATE usage_ledger
                SET status = 'reconciled', error = COALESCE(error, $2), settled_at = COALESCE(settled_at, now())
                WHERE id = $1 AND status = 'unconfirmed'
                "#,
            )
            .bind(ledger_id)
            .bind(note)
            .execute(&pool)
            .await?;
            println!(
                "reconciled={} ledger_id={ledger_id}",
                result.rows_affected()
            );
        }
    }

    Ok(())
}
