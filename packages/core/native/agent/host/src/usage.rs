//! What a model call consumed. Behaves as `packages/core/src/session/usage.ts` does.
use super::generate::Endpoint;
use arccode_server::usage::Usage;
use opencode_ai::schema::events::UsageCostSource;
use serde_json::Value;

/// As a provider reported it. What it says it charged beats the catalog's prices.
pub fn remote(endpoint: &Endpoint, reported: Option<opencode_ai::Usage>) -> Usage {
    let Some(reported) = reported else {
        return Usage::default();
    };
    let billed = Usage {
        cost: 0.0,
        input: reported.non_cached_input_tokens.unwrap_or_default(),
        output: reported.visible_output_tokens(),
        reasoning: reported.reasoning_tokens.unwrap_or_default(),
        read: reported.cache_read_input_tokens.unwrap_or_default(),
        write: reported.cache_write_input_tokens.unwrap_or_default(),
    };
    let charged = reported
        .cost
        .filter(|cost| cost.source == UsageCostSource::Provider);
    let prompt = billed.input + billed.read + billed.write;
    let context = reported.context_tokens.unwrap_or(prompt);
    let cost = charged.map_or_else(|| price(endpoint, &billed, context), |cost| cost.usd);
    let mut counted = Usage { cost, ..billed };
    // The prompt can be billed for more or less than its size. Clients show the size.
    if context > prompt {
        counted.input += context - prompt;
    } else if context < prompt {
        let part = |tokens: u64| (tokens as f64 * context as f64 / prompt as f64).round() as u64;
        counted.read = part(billed.read).min(context);
        counted.write = part(billed.write).min(context - counted.read);
        counted.input = context - counted.read - counted.write;
    }
    counted
}

/// As a server on this computer reported it, in the chat completions form.
pub fn local(endpoint: &Endpoint, reported: &Value) -> Usage {
    let count = |value: &Value| value.as_u64().unwrap_or_default();
    let prompt = count(&reported["prompt_tokens"]);
    let written = count(&reported["completion_tokens"]);
    let read = count(&reported["prompt_tokens_details"]["cached_tokens"]).min(prompt);
    let thought = count(&reported["completion_tokens_details"]["reasoning_tokens"]).min(written);
    let mut usage = Usage {
        cost: 0.0,
        input: prompt - read,
        output: written - thought,
        reasoning: thought,
        read,
        write: 0,
    };
    usage.cost = price(endpoint, &usage, prompt);
    usage
}

/// Already told apart, without a price.
pub fn counted(endpoint: &Endpoint, usage: Usage) -> Usage {
    let context = usage.input + usage.read + usage.write;
    Usage {
        cost: price(endpoint, &usage, context),
        ..usage
    }
}

fn price(endpoint: &Endpoint, usage: &Usage, context: u64) -> f64 {
    let costs = endpoint.catalog.as_ref().map_or(&[][..], |own| &own.cost);
    // Long prompts can have their own prices. The highest limit passed applies.
    let size = |cost: &Value| cost["tier"]["size"].as_u64();
    let tier = costs
        .iter()
        .filter(|cost| size(cost).is_some_and(|size| context > size))
        .max_by_key(|cost| size(cost));
    let Some(cost) = tier.or_else(|| costs.iter().find(|cost| size(cost).is_none())) else {
        return 0.0;
    };
    let fee = |tokens: u64, price: &Value| tokens as f64 * price.as_f64().unwrap_or_default();
    let total = fee(usage.input, &cost["input"])
        + fee(usage.output + usage.reasoning, &cost["output"])
        + fee(usage.read, &cost["cache"]["read"])
        + fee(usage.write, &cost["cache"]["write"]);
    total / 1_000_000.0
}
