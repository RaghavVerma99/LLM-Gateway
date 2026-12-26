use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Html,
    Json,
};
use serde::Serialize;
use sqlx::Row;

use crate::error::AppError;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct StatsSnapshot {
    pub totals: Totals,
    pub by_status: Vec<StatusCount>,
    pub by_provider: Vec<ProviderCount>,
}

#[derive(Debug, Serialize)]
pub struct Totals {
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub reserved_micro: i64,
    pub actual_micro: i64,
    pub spent_micro: i64,
    pub unconfirmed_count: i64,
}

#[derive(Debug, Serialize)]
pub struct StatusCount {
    pub status: String,
    pub count: i64,
}

#[derive(Debug, Serialize)]
pub struct ProviderCount {
    pub provider: String,
    pub requests: i64,
    pub actual_micro: i64,
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let max_len = a.len().max(b.len());
    let mut diff: u8 = (a.len() ^ b.len()) as u8;
    for i in 0..max_len {
        let av = *a.get(i).unwrap_or(&0);
        let bv = *b.get(i).unwrap_or(&0);
        diff |= av ^ bv;
    }
    diff == 0
}

pub fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    let Some(expected) = &state.config.admin_token else {
        if state.config.allow_insecure_admin {
            return Ok(()); // explicit local-dev opt-in
        }
        tracing::warn!("admin endpoint denied: ADMIN_TOKEN is not configured");
        return Err(AppError::Unauthorized);
    };

    let provided = headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| {
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(str::to_string)
        });

    if provided
        .as_deref()
        .is_some_and(|p| constant_time_eq(p, expected.as_str()))
    {
        Ok(())
    } else {
        Err(AppError::Unauthorized)
    }
}

pub async fn stats_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<StatsSnapshot>, AppError> {
    require_admin(&state, &headers)?;

    let Some(stores) = &state.stores else {
        return Err(AppError::ServiceUnavailable(
            "stats require DATABASE_URL/REDIS_URL storage to be configured".to_string(),
        ));
    };

    let totals_row = sqlx::query(
        r#"
        SELECT
            COUNT(*)::bigint AS requests,
            COALESCE(SUM(prompt_tokens), 0)::bigint AS prompt_tokens,
            COALESCE(SUM(completion_tokens), 0)::bigint AS completion_tokens,
            COALESCE(SUM(reserved_micro), 0)::bigint AS reserved_micro,
            COALESCE(SUM(actual_micro), 0)::bigint AS actual_micro,
            COALESCE(SUM(CASE WHEN status IN ('settled','unconfirmed','reconciled') THEN COALESCE(actual_micro, reserved_micro) ELSE 0 END), 0)::bigint AS spent_micro,
            COALESCE(SUM(CASE WHEN status = 'unconfirmed' THEN 1 ELSE 0 END), 0)::bigint AS unconfirmed_count
        FROM usage_ledger
        "#,
    )
    .fetch_one(&stores.pg)
    .await?;

    let totals = Totals {
        requests: totals_row.get("requests"),
        prompt_tokens: totals_row.get("prompt_tokens"),
        completion_tokens: totals_row.get("completion_tokens"),
        reserved_micro: totals_row.get("reserved_micro"),
        actual_micro: totals_row.get("actual_micro"),
        spent_micro: totals_row.get("spent_micro"),
        unconfirmed_count: totals_row.get("unconfirmed_count"),
    };

    let status_rows = sqlx::query(
        "SELECT status, COUNT(*)::bigint AS count FROM usage_ledger GROUP BY status ORDER BY status",
    )
    .fetch_all(&stores.pg)
    .await?;
    let by_status = status_rows
        .into_iter()
        .map(|r| StatusCount {
            status: r.get("status"),
            count: r.get("count"),
        })
        .collect();

    let provider_rows = sqlx::query(
        r#"
        SELECT provider, COUNT(*)::bigint AS requests, COALESCE(SUM(actual_micro),0)::bigint AS actual_micro
        FROM usage_ledger
        GROUP BY provider
        ORDER BY requests DESC, provider ASC
        "#,
    )
    .fetch_all(&stores.pg)
    .await?;
    let by_provider = provider_rows
        .into_iter()
        .map(|r| ProviderCount {
            provider: r.get("provider"),
            requests: r.get("requests"),
            actual_micro: r.get("actual_micro"),
        })
        .collect();

    Ok(Json(StatsSnapshot {
        totals,
        by_status,
        by_provider,
    }))
}

pub async fn stats_page() -> (StatusCode, Html<&'static str>) {
    (StatusCode::OK, Html(DASHBOARD_HTML))
}

const DASHBOARD_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>LLM Gateway Dashboard</title>
  <style>
    body { font-family: system-ui, sans-serif; max-width: 1000px; margin: 2rem auto; padding: 0 1rem; }
    .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 1rem; }
    .card { border: 1px solid #ddd; border-radius: 8px; padding: 1rem; }
    .num { font-size: 1.6rem; font-weight: 700; }
    table { width: 100%; border-collapse: collapse; margin-top: .5rem; }
    th, td { border-bottom: 1px solid #eee; padding: .4rem; text-align: left; font-size: .95rem; }
    pre { background: #f6f6f6; padding: .75rem; overflow: auto; border-radius: 6px; }
    .muted { color:#555; }
    input, button { padding:.5rem; }
  </style>
</head>
<body>
  <h1>LLM Gateway Dashboard</h1>
  <p class="muted">Real usage data from the gateway. Set <code>ADMIN_TOKEN</code> on the server to protect stats.</p>
  <div class="card">
    <label>Admin token (optional) <input id="token" placeholder="x-admin-token / bearer" /></label>
    <button onclick="loadStats()">Refresh</button>
    <span id="status" class="muted"></span>
  </div>
  <div class="grid" id="cards"></div>
  <div class="card">
    <h3>By status</h3>
    <div id="statusTable"></div>
  </div>
  <div class="card">
    <h3>By provider</h3>
    <div id="providerTable"></div>
  </div>
  <div class="card">
    <h3>Raw</h3>
    <pre id="raw"></pre>
  </div>
<script>
function card(label, value) {
  return `<div class="card"><div class="muted">${label}</div><div class="num">${value}</div></div>`;
}
function table(rows, cols) {
  if (!rows || rows.length === 0) return '<p class="muted">No data</p>';
  const head = '<tr>' + cols.map(c=>`<th>${c}</th>`).join('') + '</tr>';
  const body = rows.map(r => '<tr>' + cols.map(c=>`<td>${r[c] ?? ''}</td>`).join('') + '</tr>').join('');
  return `<table><thead>${head}</thead><tbody>${body}</tbody></table>`;
}
async function loadStats() {
  const token = document.getElementById('token').value.trim();
  const headers = {};
  if (token) headers['x-admin-token'] = token;
  const status = document.getElementById('status');
  status.textContent = 'Loading...';
  try {
    const r = await fetch('/stats', {headers});
    const text = await r.text();
    document.getElementById('raw').textContent = text;
    if (!r.ok) { status.textContent = 'Error ' + r.status; return; }
    const data = JSON.parse(text);
    const t = data.totals || {};
    document.getElementById('cards').innerHTML = [
      card('Requests', t.requests ?? 0),
      card('Prompt tokens', t.prompt_tokens ?? 0),
      card('Completion tokens', t.completion_tokens ?? 0),
      card('Reserved (micro USD)', t.reserved_micro ?? 0),
      card('Actual (micro USD)', t.actual_micro ?? 0),
      card('Spent (micro USD)', t.spent_micro ?? 0),
      card('Unconfirmed', t.unconfirmed_count ?? 0),
    ].join('');
    document.getElementById('statusTable').innerHTML = table(data.by_status, ['status','count']);
    document.getElementById('providerTable').innerHTML = table(data.by_provider, ['provider','requests','actual_micro']);
    status.textContent = 'Updated ' + new Date().toLocaleTimeString();
  } catch (e) {
    status.textContent = String(e);
  }
}
loadStats();
</script>
</body>
</html>"#;
