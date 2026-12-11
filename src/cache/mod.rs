use redis::aio::ConnectionManager;
use redis::AsyncCommands;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::AppError;

const CACHE_PREFIX: &str = "cache:chat:v1:";

#[derive(Clone, Debug)]
pub struct CacheHit {
    pub body: Vec<u8>,
    pub content_type: String,
}

/// Build a deterministic cache key scoped to user + model + normalized payload.
/// Only non-streaming requests should be cached.
pub fn key_for(user_id: Uuid, model: &str, payload: &Value) -> String {
    let mut normalized = payload.clone();
    if let Some(obj) = normalized.as_object_mut() {
        obj.remove("stream");
        obj.remove("stream_options");
    }
    let canonical = canonical_json(&normalized);
    let mut hasher = Sha256::new();
    hasher.update(user_id.as_bytes());
    hasher.update(b"\n");
    hasher.update(model.as_bytes());
    hasher.update(b"\n");
    hasher.update(canonical.as_bytes());
    format!("{CACHE_PREFIX}{}", hex::encode(hasher.finalize()))
}

pub async fn get(conn: &mut ConnectionManager, key: &str) -> Result<Option<CacheHit>, AppError> {
    let raw: Option<String> = conn.get(key).await?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&raw)
        .map_err(|e| AppError::Internal(format!("invalid cache entry: {e}")))?;
    let body = value
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::Internal("invalid cache entry: missing body".into()))?
        .as_bytes()
        .to_vec();
    let content_type = value
        .get("content_type")
        .and_then(Value::as_str)
        .unwrap_or("application/json")
        .to_string();
    Ok(Some(CacheHit { body, content_type }))
}

pub async fn set(
    conn: &mut ConnectionManager,
    key: &str,
    body: &[u8],
    content_type: &str,
    ttl_secs: u64,
) -> Result<(), AppError> {
    let body_str = std::str::from_utf8(body)
        .map_err(|_| AppError::Internal("cache body was not utf-8 json".into()))?;
    // Store as JSON envelope to keep metadata explicit.
    let envelope = serde_json::json!({
        "content_type": content_type,
        "body": body_str,
    });
    let _: () = conn.set_ex(key, envelope.to_string(), ttl_secs).await?;
    Ok(())
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().cloned().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()));
                out.push(':');
                if let Some(v) = map.get(k) {
                    out.push_str(&canonical_json(v));
                } else {
                    out.push_str("null");
                }
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        _ => serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_is_stable_for_object_key_order() {
        let user = Uuid::nil();
        let a = key_for(
            user,
            "fake-model",
            &json!({"model":"fake-model","messages":[{"role":"user","content":"hi"}],"max_tokens":10}),
        );
        let b = key_for(
            user,
            "fake-model",
            &json!({"max_tokens":10,"messages":[{"role":"user","content":"hi"}],"model":"fake-model"}),
        );
        assert_eq!(a, b);
    }

    #[test]
    fn key_changes_when_payload_changes() {
        let user = Uuid::nil();
        let a = key_for(
            user,
            "fake-model",
            &json!({"messages":[{"role":"user","content":"hi"}]}),
        );
        let b = key_for(
            user,
            "fake-model",
            &json!({"messages":[{"role":"user","content":"bye"}]}),
        );
        assert_ne!(a, b);
    }
}
