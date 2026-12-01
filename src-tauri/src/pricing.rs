//! Conservative API-equivalent model pricing.
//!
//! Rates are USD per million tokens at each model's standard list price (introductory or
//! promotional prices are not used). Claude and Codex rates were last checked against the
//! Anthropic and OpenAI API pricing pages on 2026-12-01, and the Gemini rates against the Gemini
//! API pricing page on 2026-11-26. Unknown or ambiguous model IDs intentionally return `None`.

use crate::models::{Agent, CostParts, NormalizedUsage};
use chrono::NaiveDate;

#[derive(Clone, Copy)]
struct Rate {
    model: &'static str,
    input: f64,
    cached_input: f64,
    /// 5-minute cache write rate (Claude: 1.25x input).
    cache_write: f64,
    /// 1-hour cache write rate (Claude: 2x input). Codex never records cache writes.
    cache_write_1h: f64,
    output: f64,
    long_context: Option<LongContext>,
}

/// Higher rates once a single request's prompt passes a threshold.
#[derive(Clone, Copy)]
struct LongContext {
    threshold: u64,
    input_multiplier: f64,
    output_multiplier: f64,
    /// Whether cache writes count towards the prompt length (Claude), or only uncached input
    /// and cache reads (OpenAI).
    counts_cache_writes: bool,
}

/// OpenAI: over 272K input tokens, input and cached input cost 2x and output 1.5x.
const OPENAI_LONG_CONTEXT: LongContext = LongContext {
    threshold: 272_000,
    input_multiplier: 2.0,
    output_multiplier: 1.5,
    counts_cache_writes: false,
};

/// Claude Haiku 5.5: prompts over 100K tokens (cache reads and writes included) cost 5x.
const HAIKU_5_5_LONG_CONTEXT: LongContext = LongContext {
    threshold: 100_000,
    input_multiplier: 5.0,
    output_multiplier: 5.0,
    counts_cache_writes: true,
};

const CLAUDE_RATES: &[Rate] = &[
    // Cache hits on Fable 5.2 and 5.1 are 0.025x input.
    rate("claude-fable-5-2", 8.0, 0.2, 10.0, 40.0),
    rate("claude-fable-5-1", 10.0, 0.25, 12.5, 50.0),
    rate("claude-fable-5", 10.0, 1.0, 12.5, 50.0),
    // Cache hits on Opus 5.5 and Sonnet 5.5 are 0.05x input.
    rate("claude-opus-5-5", 4.0, 0.2, 5.0, 20.0),
    rate("claude-sonnet-5-5", 2.0, 0.1, 2.5, 10.0),
    Rate {
        long_context: Some(HAIKU_5_5_LONG_CONTEXT),
        ..rate("claude-haiku-5-5", 0.1, 0.01, 0.125, 0.5)
    },
    rate("claude-opus-5", 5.0, 0.5, 6.25, 25.0),
    rate("claude-opus-4-8", 5.0, 0.5, 6.25, 25.0),
    rate("claude-opus-4-7", 5.0, 0.5, 6.25, 25.0),
    rate("claude-opus-4-6", 5.0, 0.5, 6.25, 25.0),
    rate("claude-opus-4-5", 5.0, 0.5, 6.25, 25.0),
    rate("claude-opus-4-1", 15.0, 1.5, 18.75, 75.0),
    rate("claude-opus-4-0", 15.0, 1.5, 18.75, 75.0),
    // Date snapshots such as claude-opus-4-20250514 represent Opus 4.0.
    rate("claude-opus-4-20", 15.0, 1.5, 18.75, 75.0),
    rate("claude-sonnet-5", 2.0, 0.2, 2.5, 10.0),
    rate("claude-sonnet-4-6", 3.0, 0.3, 3.75, 15.0),
    rate("claude-sonnet-4-5", 3.0, 0.3, 3.75, 15.0),
    rate("claude-sonnet-4-0", 3.0, 0.3, 3.75, 15.0),
    rate("claude-sonnet-4-20", 3.0, 0.3, 3.75, 15.0),
    rate("claude-3-7-sonnet", 3.0, 0.3, 3.75, 15.0),
    rate("claude-3-5-sonnet", 3.0, 0.3, 3.75, 15.0),
    rate("claude-haiku-4-5", 1.0, 0.1, 1.25, 5.0),
    rate("claude-3-5-haiku", 0.8, 0.08, 1.0, 4.0),
    rate("claude-3-haiku", 0.25, 0.025, 0.3125, 1.25),
];

/// `gpt-5.6-sol` stays unpriced: on 2026-12-01 the OpenAI pricing page still showed its rate next
/// to a promotion that ended 2026-11-30, without saying whether that is the standard price.
/// OpenAI also lists cache write rates, but Codex rollouts record no cache writes.
const CODEX_RATES: &[Rate] = &[
    openai_long("gpt-6.2-astra", 8.0, 0.4, 40.0),
    openai_long("gpt-6.2-sol", 2.0, 0.1, 10.0),
    openai_long("gpt-6.1-sol", 2.0, 0.1, 10.0),
    openai_long("gpt-6.1-terra", 1.0, 0.05, 5.0),
    openai_long("gpt-6-astra", 10.0, 1.0, 50.0),
    openai_long("gpt-6-sol", 2.0, 0.2, 10.0),
    openai_long("gpt-6-luna", 0.1, 0.01, 0.5),
    openai_long("gpt-5.6-terra", 2.0, 0.2, 12.0),
    openai_long("gpt-5.6-luna", 0.2, 0.02, 1.2),
    // Pro models have no cached-input rate.
    openai_long("gpt-5.5-pro", 30.0, 30.0, 180.0),
    openai_long("gpt-5.4-pro", 30.0, 30.0, 180.0),
    openai_long("gpt-5.5", 5.0, 0.5, 30.0),
    openai("gpt-5.4-mini", 0.75, 0.075, 4.5),
    openai("gpt-5.4-nano", 0.2, 0.02, 1.25),
    openai_long("gpt-5.4", 2.5, 0.25, 15.0),
    openai("gpt-5.3-codex", 1.75, 0.175, 14.0),
    openai("gpt-5.2-codex", 1.75, 0.175, 14.0),
    openai("gpt-5.2", 1.75, 0.175, 14.0),
    openai("gpt-5.1-codex-max", 1.25, 0.125, 10.0),
    openai("gpt-5.1-codex", 1.25, 0.125, 10.0),
    openai("gpt-5.1", 1.25, 0.125, 10.0),
    openai("gpt-5-codex", 1.25, 0.125, 10.0),
    openai("gpt-5", 1.25, 0.125, 10.0),
    openai("gpt-5-mini", 0.25, 0.025, 2.0),
    openai("o4-mini", 1.1, 0.275, 4.4),
    openai("gpt-4.1", 2.0, 0.5, 8.0),
];

/// Gemini API Standard paid-tier list prices for the Gemini models Antigravity CLI offers, from
/// <https://aistudio.google.com/docs/pricing> (2026-11-26). Gemini 4 Carbon / Argon and Gemini
/// 3.8 Flash are listed at an introductory price for a limited time; the standard price after
/// it ends is used. Explicit-cache storage (per hour) cannot be derived from transcripts.
const GEMINI_RATES: &[Rate] = &[
    gemini("gemini-4-neon", 3.0, 0.15, 15.0),
    gemini("gemini-4-carbon", 4.0, 0.2, 20.0),
    gemini("gemini-4-argon", 4.0, 0.2, 20.0),
    gemini("gemini-4-hydrogen", 1.5, 0.075, 7.5),
    gemini("gemini-3.8-flash", 1.5, 0.15, 7.5),
];

/// Antigravity CLI appends the reasoning effort to the model name (`gemini-4-neon-xhigh`,
/// `claude-opus-5-5-high`); the API model ID is the name without it.
const EFFORT_SUFFIXES: &[&str] = &["-minimal", "-low", "-medium", "-high", "-xhigh", "-max"];

fn without_effort_suffix(model: &str) -> &str {
    EFFORT_SUFFIXES
        .iter()
        .find_map(|suffix| model.strip_suffix(suffix))
        .unwrap_or(model)
}

const fn rate(
    model: &'static str,
    input: f64,
    cached_input: f64,
    cache_write: f64,
    output: f64,
) -> Rate {
    Rate {
        model,
        input,
        cached_input,
        cache_write,
        cache_write_1h: input * 2.0,
        output,
        long_context: None,
    }
}

const fn openai(model: &'static str, input: f64, cached_input: f64, output: f64) -> Rate {
    rate(model, input, cached_input, input * 1.25, output)
}

const fn openai_long(model: &'static str, input: f64, cached_input: f64, output: f64) -> Rate {
    Rate {
        long_context: Some(OPENAI_LONG_CONTEXT),
        ..openai(model, input, cached_input, output)
    }
}

/// Gemini bills implicit cache hits at `cached_input` and records no cache writes; should one
/// appear it is billed as plain input.
const fn gemini(model: &'static str, input: f64, cached_input: f64, output: f64) -> Rate {
    rate(model, input, cached_input, input, output)
}

fn is_snapshot_or_exact(model: &str, base: &str) -> bool {
    if model == base {
        return true;
    }
    model
        .strip_prefix(base)
        .and_then(|suffix| suffix.strip_prefix('-'))
        .is_some_and(|suffix| {
            let (shape_matches, format) = match suffix.as_bytes() {
                bytes if bytes.len() == 8 && bytes.iter().all(u8::is_ascii_digit) => {
                    (true, "%Y%m%d")
                }
                bytes
                    if bytes.len() == 10
                        && bytes[4] == b'-'
                        && bytes[7] == b'-'
                        && bytes.iter().enumerate().all(|(index, byte)| {
                            [4, 7].contains(&index) || byte.is_ascii_digit()
                        }) =>
                {
                    (true, "%Y-%m-%d")
                }
                _ => (false, ""),
            };
            shape_matches && NaiveDate::parse_from_str(suffix, format).is_ok()
        })
}

fn lookup(agent: Agent, model: &str) -> Option<Rate> {
    if agent == Agent::Antigravity {
        return lookup_antigravity(model);
    }
    let rates = match agent {
        Agent::Claude => CLAUDE_RATES,
        _ => CODEX_RATES,
    };
    rates
        .iter()
        .copied()
        .filter(|rate| {
            if agent == Agent::Claude {
                model.starts_with(rate.model)
            } else {
                is_snapshot_or_exact(model, rate.model)
            }
        })
        .max_by_key(|rate| rate.model.len())
}

/// Antigravity runs Gemini and Claude models (and others, such as GPT-OSS, that stay unpriced):
/// Gemini models match their API ID exactly, Claude models use the Claude table.
fn lookup_antigravity(model: &str) -> Option<Rate> {
    let model = without_effort_suffix(model);
    if model.starts_with("claude-") {
        return lookup(Agent::Claude, model);
    }
    GEMINI_RATES
        .iter()
        .copied()
        .find(|rate| rate.model == model)
}

/// Estimate standard API-equivalent cost. It is not a subscription charge.
pub fn estimate_cost(agent: Agent, model: &str, usage: NormalizedUsage) -> Option<f64> {
    estimate_cost_parts(agent, model, usage).map(CostParts::total)
}

/// [`estimate_cost`] split by billing category; the parts add up to the estimate.
pub fn estimate_cost_parts(agent: Agent, model: &str, usage: NormalizedUsage) -> Option<CostParts> {
    let rate = lookup(agent, model)?;
    let (input_multiplier, output_multiplier) = multipliers(rate, usage);
    Some(CostParts {
        uncached_input: usage.uncached_input as f64 * rate.input * input_multiplier / 1_000_000.0,
        cache_read: usage.cache_read as f64 * rate.cached_input * input_multiplier / 1_000_000.0,
        cache_creation: (usage.cache_creation_5m() as f64 * rate.cache_write
            + usage.cache_creation_1h as f64 * rate.cache_write_1h)
            * input_multiplier
            / 1_000_000.0,
        output: usage.output as f64 * rate.output * output_multiplier / 1_000_000.0,
    })
}

/// What the same call would cost with every input token billed at the uncached rate, i.e.
/// without prompt caching. `estimate_cost_without_cache - estimate_cost` is the cache saving,
/// which is negative when cache writes cost more than the reads they enabled.
pub fn estimate_cost_without_cache(
    agent: Agent,
    model: &str,
    usage: NormalizedUsage,
) -> Option<f64> {
    let rate = lookup(agent, model)?;
    let (input_multiplier, output_multiplier) = multipliers(rate, usage);
    Some(
        (usage.context_tokens() as f64 * rate.input * input_multiplier
            + usage.output as f64 * rate.output * output_multiplier)
            / 1_000_000.0,
    )
}

/// Long-context surcharge for models with a threshold: (input, output) multipliers.
fn multipliers(rate: Rate, usage: NormalizedUsage) -> (f64, f64) {
    let Some(long) = rate.long_context else {
        return (1.0, 1.0);
    };
    let prompt = if long.counts_cache_writes {
        usage.context_tokens()
    } else {
        usage.uncached_input.saturating_add(usage.cache_read)
    };
    if prompt > long.threshold {
        (long.input_multiplier, long.output_multiplier)
    } else {
        (1.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, cached: u64, creation: u64, output: u64) -> NormalizedUsage {
        NormalizedUsage {
            uncached_input: input,
            cache_read: cached,
            cache_creation: creation,
            cache_creation_1h: 0,
            output,
            reasoning_output: output / 2,
        }
    }

    #[test]
    fn claude_cache_rates_are_accounted_separately() {
        let cost = estimate_cost(
            Agent::Claude,
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 1_000_000, 1_000_000, 1_000_000),
        )
        .unwrap();
        assert!((cost - 22.05).abs() < 1e-9);
    }

    #[test]
    fn one_hour_cache_writes_cost_twice_the_input_rate() {
        let mut split = usage(0, 0, 1_000_000, 0);
        split.cache_creation_1h = 400_000;
        let parts =
            estimate_cost_parts(Agent::Claude, "claude-sonnet-4-5-20250929", split).unwrap();
        // 600k at 3.75 + 400k at 6.00
        assert!((parts.cache_creation - (2.25 + 2.4)).abs() < 1e-9);
        assert_eq!(parts.uncached_input, 0.0);
        assert!(
            (parts.total() - estimate_cost(Agent::Claude, "claude-sonnet-4-5", split).unwrap())
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn cost_parts_add_up_and_no_cache_estimate_bills_all_input_uncached() {
        let call = usage(100_000, 900_000, 50_000, 10_000);
        let parts = estimate_cost_parts(Agent::Claude, "claude-sonnet-4-5", call).unwrap();
        let total = estimate_cost(Agent::Claude, "claude-sonnet-4-5", call).unwrap();
        assert!((parts.total() - total).abs() < 1e-12);
        let no_cache =
            estimate_cost_without_cache(Agent::Claude, "claude-sonnet-4-5", call).unwrap();
        // 1.05M input at 3.00 + 10k output at 15.00
        assert!((no_cache - (3.15 + 0.15)).abs() < 1e-9);
        assert!(no_cache > total, "reads at 0.3 beat writes at 3.75 here");

        // Codex: cached input is discounted, nothing is written, long-context rule applies to both.
        let codex = usage(300_000, 100_000, 0, 100_000);
        let priced = estimate_cost(Agent::Codex, "gpt-5.4", codex).unwrap();
        let unpriced = estimate_cost_without_cache(Agent::Codex, "gpt-5.4", codex).unwrap();
        assert!((priced - (1.5 + 0.05 + 2.25)).abs() < 1e-9);
        assert!((unpriced - (2.0 + 2.25)).abs() < 1e-9);
        assert!(estimate_cost_without_cache(Agent::Claude, "unknown-model", call).is_none());
    }

    #[test]
    fn codex_cached_input_is_not_charged_as_uncached_again() {
        let cost = estimate_cost(
            Agent::Codex,
            "gpt-5.3-codex",
            usage(600_000, 400_000, 0, 200_000),
        )
        .unwrap();
        assert!((cost - (1.05 + 0.07 + 2.8)).abs() < 1e-9);
    }

    #[test]
    fn codex_long_context_multiplier_is_applied_when_observable() {
        let cost = estimate_cost(Agent::Codex, "gpt-5.4", usage(300_000, 0, 0, 100_000)).unwrap();
        assert!((cost - 3.75).abs() < 1e-9);
    }

    #[test]
    fn mini_and_nano_do_not_get_a_long_context_surcharge() {
        let mini =
            estimate_cost(Agent::Codex, "gpt-5.4-mini", usage(300_000, 0, 0, 100_000)).unwrap();
        let nano =
            estimate_cost(Agent::Codex, "gpt-5.4-nano", usage(300_000, 0, 0, 100_000)).unwrap();
        assert!((mini - 0.675).abs() < 1e-9);
        assert!((nano - 0.185).abs() < 1e-9);
    }

    #[test]
    fn newly_supported_official_codex_rates_are_priced() {
        let gpt_55 = estimate_cost(Agent::Codex, "gpt-5.5", usage(300_000, 0, 0, 100_000)).unwrap();
        let codex_max = estimate_cost(
            Agent::Codex,
            "gpt-5.1-codex-max",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .unwrap();
        let o4_mini =
            estimate_cost(Agent::Codex, "o4-mini", usage(1_000_000, 0, 0, 1_000_000)).unwrap();
        let gpt_41 =
            estimate_cost(Agent::Codex, "gpt-4.1", usage(1_000_000, 0, 0, 1_000_000)).unwrap();
        assert!((gpt_55 - 7.5).abs() < 1e-9);
        assert!((codex_max - 11.25).abs() < 1e-9);
        assert!((o4_mini - 5.5).abs() < 1e-9);
        assert!((gpt_41 - 10.0).abs() < 1e-9);
    }

    #[test]
    fn codex_snapshots_require_an_exact_supported_date_suffix() {
        for model in [
            "gpt-5.1-codex-max",
            "gpt-5.1-codex-max-20260717",
            "gpt-5.1-codex-max-2026-07-17",
        ] {
            assert!(estimate_cost(Agent::Codex, model, usage(100, 0, 0, 100)).is_some());
        }

        for model in [
            "gpt-5.1-codex-max-preview",
            "gpt-5.1-codex-max-202607",
            "gpt-5.1-codex-max-2026717",
            "gpt-5.1-codex-max-2026-7-17",
            "gpt-5.1-codex-max-2026-02-30",
            "gpt-5.1-codex-max-20260717-preview",
        ] {
            assert!(estimate_cost(Agent::Codex, model, usage(100, 0, 0, 100)).is_none());
        }
    }

    #[test]
    fn ambiguous_or_unknown_models_are_not_priced() {
        assert!(estimate_cost(Agent::Codex, "gpt-5.6-sol", usage(100, 0, 0, 100)).is_none());
        assert!(estimate_cost(Agent::Claude, "unknown-model", usage(100, 0, 0, 100)).is_none());
    }

    #[test]
    fn gpt_6_and_5_6_models_use_list_prices_with_the_272k_surcharge() {
        let cost = |model: &str, call| estimate_cost(Agent::Codex, model, call).unwrap();
        // 200K prompt tokens: standard rates. 2M prompt tokens: over 272K, so input and cached
        // input cost 2x and output 1.5x.
        let short = usage(100_000, 100_000, 0, 100_000);
        let long = usage(1_000_000, 1_000_000, 0, 1_000_000);
        for (model, input, cached, output) in [
            ("gpt-6.2-astra", 8.0, 0.4, 40.0),
            ("gpt-6.2-sol", 2.0, 0.1, 10.0),
            ("gpt-6.1-sol", 2.0, 0.1, 10.0),
            ("gpt-6.1-terra", 1.0, 0.05, 5.0),
            ("gpt-6-astra", 10.0, 1.0, 50.0),
            ("gpt-6-sol", 2.0, 0.2, 10.0),
            ("gpt-6-luna", 0.1, 0.01, 0.5),
            ("gpt-5.6-terra", 2.0, 0.2, 12.0),
            ("gpt-5.6-luna", 0.2, 0.02, 1.2),
            ("gpt-5.5-pro", 30.0, 30.0, 180.0),
            ("gpt-5.4-pro", 30.0, 30.0, 180.0),
        ] {
            let standard = (input + cached + output) / 10.0;
            assert!((cost(model, short) - standard).abs() < 1e-9, "{model}");
            let surcharged = input * 2.0 + cached * 2.0 + output * 1.5;
            assert!((cost(model, long) - surcharged).abs() < 1e-9, "{model}");
        }
        // The pricing page lists gpt-6.2-astra over 272K at 16 / 0.80 / 60.
        assert!((cost("gpt-6.2-astra", long) - (16.0 + 0.8 + 60.0)).abs() < 1e-9);
    }

    #[test]
    fn claude_fable_5_2_and_5_1_do_not_fall_back_to_fable_5() {
        let call = usage(1_000_000, 1_000_000, 1_000_000, 1_000_000);
        let fable_52 = estimate_cost(Agent::Claude, "claude-fable-5-2", call).unwrap();
        assert!((fable_52 - (8.0 + 0.2 + 10.0 + 40.0)).abs() < 1e-9);
        let fable_51 = estimate_cost(Agent::Claude, "claude-fable-5-1", call).unwrap();
        assert!((fable_51 - (10.0 + 0.25 + 12.5 + 50.0)).abs() < 1e-9);
        let fable_5 = estimate_cost(Agent::Claude, "claude-fable-5", call).unwrap();
        assert!((fable_5 - (10.0 + 1.0 + 12.5 + 50.0)).abs() < 1e-9);
        let opus_5 = estimate_cost(Agent::Claude, "claude-opus-5", call).unwrap();
        assert!((opus_5 - (5.0 + 0.5 + 6.25 + 25.0)).abs() < 1e-9);
    }

    #[test]
    fn claude_haiku_5_5_prompts_over_100k_including_cache_cost_5x() {
        let short = usage(50_000, 30_000, 20_000, 10_000);
        let cost = estimate_cost(Agent::Claude, "claude-haiku-5-5", short).unwrap();
        let expected =
            (50_000.0 * 0.1 + 30_000.0 * 0.01 + 20_000.0 * 0.125 + 10_000.0 * 0.5) / 1_000_000.0;
        assert!((cost - expected).abs() < 1e-12);

        // 100,001 prompt tokens only because the cache write counts.
        let long = usage(50_000, 30_000, 20_001, 10_000);
        let cost = estimate_cost(Agent::Claude, "claude-haiku-5-5", long).unwrap();
        let expected =
            (50_000.0 * 0.5 + 30_000.0 * 0.05 + 20_001.0 * 0.625 + 10_000.0 * 2.5) / 1_000_000.0;
        assert!((cost - expected).abs() < 1e-12);
    }

    #[test]
    fn claude_5_5_models_have_their_own_rates() {
        let call = usage(1_000_000, 1_000_000, 1_000_000, 1_000_000);
        // input + cache read + 5-minute write + output
        let opus = estimate_cost(Agent::Claude, "claude-opus-5-5", call).unwrap();
        assert!((opus - (4.0 + 0.2 + 5.0 + 20.0)).abs() < 1e-9);
        // Sonnet 5.5 reads cache at 0.10, not Sonnet 5's 0.20.
        let sonnet = estimate_cost(Agent::Claude, "claude-sonnet-5-5", call).unwrap();
        assert!((sonnet - (2.0 + 0.1 + 2.5 + 10.0)).abs() < 1e-9);
        let sonnet_5 = estimate_cost(Agent::Claude, "claude-sonnet-5", call).unwrap();
        assert!((sonnet_5 - (2.0 + 0.2 + 2.5 + 10.0)).abs() < 1e-9);
    }

    #[test]
    fn antigravity_gemini_models_use_list_prices_without_effort_suffix() {
        let call = usage(1_000_000, 1_000_000, 0, 1_000_000);
        for (model, expected) in [
            ("gemini-4-neon", 3.0 + 0.15 + 15.0),
            ("gemini-4-neon-xhigh", 3.0 + 0.15 + 15.0),
            // Standard prices, not the introductory ones
            ("gemini-4-carbon-high", 4.0 + 0.2 + 20.0),
            ("gemini-4-argon", 4.0 + 0.2 + 20.0),
            ("gemini-4-hydrogen-low", 1.5 + 0.075 + 7.5),
            ("gemini-3.8-flash-medium", 1.5 + 0.15 + 7.5),
        ] {
            let cost = estimate_cost(Agent::Antigravity, model, call).unwrap();
            assert!((cost - expected).abs() < 1e-9, "{model}");
        }
    }

    #[test]
    fn antigravity_claude_models_use_the_claude_table() {
        let call = usage(1_000_000, 1_000_000, 0, 1_000_000);
        for model in ["claude-opus-5-5", "claude-opus-5-5-high"] {
            let cost = estimate_cost(Agent::Antigravity, model, call).unwrap();
            assert!((cost - (4.0 + 0.2 + 20.0)).abs() < 1e-9, "{model}");
        }
        let sonnet = estimate_cost(Agent::Antigravity, "claude-sonnet-5-5-low", call).unwrap();
        assert!((sonnet - (2.0 + 0.1 + 10.0)).abs() < 1e-9);
    }

    #[test]
    fn other_antigravity_models_stay_unpriced() {
        for model in [
            "gpt-oss-120b",
            "gpt-oss-120b-medium",
            "orchestrator",
            "gemini-2.5-pro",
            "gemini-3.1-pro-preview",
            "gemini-4-neon-preview",
            "claude-unknown-9",
        ] {
            assert!(
                estimate_cost(Agent::Antigravity, model, usage(100, 0, 0, 100)).is_none(),
                "{model}"
            );
        }
        // Gemini IDs are only priced for Antigravity calls.
        assert!(estimate_cost(Agent::Codex, "gemini-4-neon", usage(100, 0, 0, 100)).is_none());
    }
}
