pub mod openai;

use serde_json::Value;

/// Add gateway-controlled defaults to the client payload:
/// - `max_tokens` default (bounds the reservation)
/// - `stream_options.include_usage = true` (required to settle streamed cost)
pub fn prepare_payload(input: &Value, default_max_tokens: i64, stream: bool) -> Value {
    let mut payload = input.clone();

    let has_max_tokens = payload
        .get("max_tokens")
        .map(|v| v.is_number())
        .unwrap_or(false);
    let has_max_completion_tokens = payload
        .get("max_completion_tokens")
        .map(|v| v.is_number())
        .unwrap_or(false);
    if !has_max_tokens && !has_max_completion_tokens {
        payload["max_tokens"] = Value::from(default_max_tokens);
    }

    if stream {
        match payload.get_mut("stream_options") {
            Some(Value::Object(options)) => {
                options.insert("include_usage".to_string(), Value::Bool(true));
            }
            _ => {
                payload["stream_options"] = serde_json::json!({ "include_usage": true });
            }
        }
    }

    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn injects_default_max_tokens() {
        let payload = prepare_payload(&json!({"model": "gpt-4o-mini"}), 1024, false);
        assert_eq!(payload["max_tokens"], json!(1024));
    }

    #[test]
    fn preserves_client_max_tokens() {
        let payload = prepare_payload(
            &json!({"model": "gpt-4o-mini", "max_tokens": 32}),
            1024,
            false,
        );
        assert_eq!(payload["max_tokens"], json!(32));
    }

    #[test]
    fn preserves_client_max_completion_tokens_without_injecting_max_tokens() {
        let payload = prepare_payload(
            &json!({"model": "gpt-4o-mini", "max_completion_tokens": 64}),
            1024,
            false,
        );
        assert_eq!(payload["max_completion_tokens"], json!(64));
        assert!(payload.get("max_tokens").is_none());
    }

    #[test]
    fn injects_stream_usage_option_without_clobbering_others() {
        let payload = prepare_payload(
            &json!({"model": "gpt-4o-mini", "stream": true, "stream_options": {"foo": 1}}),
            1024,
            true,
        );
        assert_eq!(payload["stream_options"]["foo"], json!(1));
        assert_eq!(payload["stream_options"]["include_usage"], json!(true));
    }
}
