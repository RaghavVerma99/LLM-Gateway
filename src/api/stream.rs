use axum::body::Bytes;
use futures::{stream, Stream, StreamExt};
use serde_json::Value;
use std::io;
use std::pin::Pin;

use crate::budget::pricing::{self, ModelPrice};
use crate::budget::SettlementGuard;

const MAX_TAIL_BYTES: usize = 256 * 1024;

/// Accumulates the tail of an SSE stream so the final `usage` chunk can be
/// parsed even when it is split across network chunks.
#[derive(Debug, Default)]
pub struct UsageScanner {
    tail: Vec<u8>,
}

impl UsageScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.tail.extend_from_slice(chunk);
        if self.tail.len() > MAX_TAIL_BYTES {
            let excess = self.tail.len() - MAX_TAIL_BYTES;
            self.tail.drain(..excess);
        }
    }

    /// Find the last `data: {...}` line that carries a `usage` object.
    pub fn usage(&self) -> Option<(i64, i64)> {
        // Lossy conversion avoids dropping usage when the tail boundary splits a UTF-8 codepoint.
        let text = String::from_utf8_lossy(&self.tail);
        let mut found = None;

        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            let data = line
                .strip_prefix("data: ")
                .or_else(|| line.strip_prefix("data:"))
                .map(str::trim_start);
            let Some(data) = data else {
                continue;
            };
            if data == "[DONE]" || !data.contains("\"usage\"") {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let Some(usage) = value.get("usage").filter(|u| u.is_object()) else {
                continue;
            };
            let prompt = usage.get("prompt_tokens").and_then(Value::as_i64);
            let completion = usage.get("completion_tokens").and_then(Value::as_i64);
            if let (Some(prompt), Some(completion)) = (prompt, completion) {
                found = Some((prompt, completion));
            }
        }

        found
    }
}

pub fn usage_from_json(bytes: &[u8]) -> Option<(i64, i64)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let usage = value.get("usage")?;
    Some((
        usage.get("prompt_tokens")?.as_i64()?,
        usage.get("completion_tokens")?.as_i64()?,
    ))
}

/// Forward upstream bytes unchanged, while scanning for final usage so the
/// reservation can be settled (or marked unconfirmed if the stream is dropped).
pub fn proxy_stream<S>(
    inner: S,
    guard: SettlementGuard,
    price: ModelPrice,
    reserved_micro: i64,
    metrics: Option<std::sync::Arc<crate::metrics::Metrics>>,
) -> impl Stream<Item = Result<Bytes, io::Error>>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    struct StreamState2<S> {
        inner: Pin<Box<S>>,
        scanner: UsageScanner,
        guard: SettlementGuard,
        price: ModelPrice,
        reserved_micro: i64,
        metrics: Option<std::sync::Arc<crate::metrics::Metrics>>,
    }
    stream::unfold(
        StreamState2 {
            inner: Box::pin(inner),
            scanner: UsageScanner::new(),
            guard,
            price,
            reserved_micro,
            metrics,
        },
        |mut state| async move {
            match state.inner.next().await {
                Some(Ok(bytes)) => {
                    state.scanner.push(&bytes);
                    Some((Ok(bytes), state))
                }
                Some(Err(err)) => {
                    // Surface the failure; the guard will mark the reservation
                    // unconfirmed when the stream is dropped.
                    let err = io::Error::other(err.to_string());
                    Some((Err(err), state))
                }
                None => {
                    let StreamState2 {
                        scanner,
                        guard,
                        price,
                        reserved_micro,
                        metrics,
                        ..
                    } = state;

                    match scanner.usage() {
                        Some((prompt, completion)) => {
                            let actual = pricing::actual_cost_micro(prompt, completion, price);
                            if actual > reserved_micro {
                                if let Some(m) = &metrics {
                                    crate::metrics::Metrics::inc(&m.budget_overages);
                                }
                                tracing::warn!(
                                    actual_micro = actual,
                                    reserved_micro = reserved_micro,
                                    "streamed actual cost exceeded reserved estimate"
                                );
                            }
                            if let Err(err) = guard.settle(actual, prompt, completion).await {
                                tracing::error!(error = %err, "failed to settle streamed request");
                            }
                        }
                        None => {
                            if let Err(err) = guard.unconfirmed("missing_usage").await {
                                tracing::error!(error = %err, "failed to mark streamed request unconfirmed");
                            }
                        }
                    }

                    None
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanner_finds_usage_split_across_chunks() {
        let mut scanner = UsageScanner::new();
        scanner.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n");
        scanner.push(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1");
        scanner.push(b"2,\"completion_tokens\":7}}\n\ndata: [DONE]\n\n");
        assert_eq!(scanner.usage(), Some((12, 7)));
    }

    #[test]
    fn scanner_returns_none_without_usage() {
        let mut scanner = UsageScanner::new();
        scanner.push(b"data: {\"choices\":[]}\n\ndata: [DONE]\n\n");
        assert_eq!(scanner.usage(), None);
    }

    #[test]
    fn parses_non_stream_usage() {
        let body = br#"{"id":"x","usage":{"prompt_tokens":3,"completion_tokens":4}}"#;
        assert_eq!(usage_from_json(body), Some((3, 4)));
    }

    #[test]
    fn missing_usage_returns_none() {
        assert_eq!(usage_from_json(b"{}"), None);
    }
}
