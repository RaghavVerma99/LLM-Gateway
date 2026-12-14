/// Prices are expressed in **micro-USD per 1M tokens** (`1 µ$ = 1e-6 USD`),
/// which keeps all budget arithmetic in integers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPrice {
    pub input_micro_per_million: i64,
    pub output_micro_per_million: i64,
}

/// Known models and prices. Unknown models are rejected before reservation so
/// that a request can never be routed without a price.
pub fn price_for(model: &str) -> Option<ModelPrice> {
    match model {
        // $0.15 / 1M input, $0.60 / 1M output
        "gpt-4o-mini" => Some(ModelPrice {
            input_micro_per_million: 150_000,
            output_micro_per_million: 600_000,
        }),
        // $2.50 / 1M input, $10.00 / 1M output
        "gpt-4o" => Some(ModelPrice {
            input_micro_per_million: 2_500_000,
            output_micro_per_million: 10_000_000,
        }),
        // $0.40 / 1M input, $1.60 / 1M output
        "gpt-4.1-mini" => Some(ModelPrice {
            input_micro_per_million: 400_000,
            output_micro_per_million: 1_600_000,
        }),
        // Deterministic model used by the fake provider in tests/demo.
        "fake-model" => Some(ModelPrice {
            input_micro_per_million: 1_000_000,
            output_micro_per_million: 2_000_000,
        }),
        _ => None,
    }
}

/// Conservative prompt-token estimate.
/// Uses ~3 bytes/token plus framing overhead and a minimum floor.
/// Over-estimating is intentional so reservations are less likely to come up short.
pub fn estimate_prompt_tokens(payload_bytes: usize) -> i64 {
    let by_bytes = (payload_bytes / 3).max(1) as i64;
    by_bytes + 64
}

fn ceil_div(a: i64, b: i64) -> i64 {
    (a + b - 1) / b
}

/// Cost of `tokens` at `micro_per_million`, rounded up to the micro-USD.
fn cost_micro(tokens: i64, micro_per_million: i64) -> i64 {
    if tokens <= 0 {
        return 0;
    }
    ceil_div(tokens.saturating_mul(micro_per_million), 1_000_000)
}

/// Worst-case reservation before the call: the whole prompt plus the maximum
/// number of completion tokens the request allows.
pub fn estimate_reserve_micro(prompt_tokens: i64, max_tokens: i64, price: ModelPrice) -> i64 {
    cost_micro(prompt_tokens, price.input_micro_per_million)
        + cost_micro(max_tokens, price.output_micro_per_million)
}

/// Actual cost after the provider reports usage.
pub fn actual_cost_micro(prompt_tokens: i64, completion_tokens: i64, price: ModelPrice) -> i64 {
    cost_micro(prompt_tokens, price.input_micro_per_million)
        + cost_micro(completion_tokens, price.output_micro_per_million)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_known_models_only() {
        assert!(price_for("gpt-4o-mini").is_some());
        assert!(price_for("fake-model").is_some());
        assert!(price_for("totally-unknown").is_none());
    }

    #[test]
    fn estimate_is_at_least_actual_for_same_token_counts() {
        let price = price_for("gpt-4o-mini").unwrap();
        let reserve = estimate_reserve_micro(1_000, 1_000, price);
        let actual = actual_cost_micro(1_000, 1_000, price);
        assert!(reserve >= actual);
        // 1000 * 0.15µ$ + 1000 * 0.6µ$ = 750µ$, rounded up per component.
        assert_eq!(actual, 750);
    }

    #[test]
    fn rounding_is_up_not_down() {
        let price = ModelPrice {
            input_micro_per_million: 1,
            output_micro_per_million: 1,
        };
        assert_eq!(actual_cost_micro(1, 1, price), 2);
    }

    #[test]
    fn zero_tokens_cost_nothing() {
        let price = price_for("gpt-4o-mini").unwrap();
        assert_eq!(actual_cost_micro(0, 0, price), 0);
    }

    #[test]
    fn prompt_estimate_grows_with_payload() {
        assert!(estimate_prompt_tokens(4_000) > estimate_prompt_tokens(400));
    }
}
