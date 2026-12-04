//! Conservative API-equivalent model pricing.
//!
//! Rates are USD per million tokens at each model's standard list price (introductory or
//! promotional prices are not used). Claude and Codex rates were last checked against the
//! Anthropic and OpenAI API pricing pages on 2026-12-01, and the Gemini rates against the Gemini
//! API pricing page on 2026-11-26. Grok Build rates are the Grok Build model price page as of
//! 2026-12-03 (its API-pool prices; Auto priced as Composer 2.5 and marked approximate).
//! Unknown or ambiguous model IDs intentionally return `None`.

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

/// A Grok Build price row: (model, fast, input, cache write, cache read, output).
type GrokRow = (&'static str, bool, f64, Option<f64>, f64, f64);

/// Grok Build's own per-million-token prices, from the "Models & pricing" page of the Grok
/// Build docs (<https://docs.grok.com/build/agents-window/models-and-pricing>, read
/// 2026-12-03; the page carries no date). Each row is (model, fast, input, cache write, cache
/// read, output); the page's `(Fast)` rows are `fast = true`. A cache write of `None` means the
/// page lists none, and such writes are billed as input. Teams' Grok Build Token Rate, the
/// data-residency uplift and legacy Max Mode are not included.
const GROK_BUILD_RATES: &[GrokRow] = &[
    // Included models.
    ("composer-2.5", false, 0.5, None, 0.2, 2.5),
    ("composer-2.5", true, 3.0, None, 0.5, 15.0),
    ("grok-4.5", false, 2.0, None, 0.5, 6.0),
    ("grok-4.5", true, 4.0, None, 1.0, 18.0),
    ("grok-4.6", false, 2.0, None, 0.5, 6.0),
    ("grok-4.6", true, 4.0, None, 1.0, 12.0),
    ("grok-4.7", false, 2.0, None, 0.5, 6.0),
    ("grok-4.7", true, 4.0, None, 1.0, 12.0),
    ("grok-4.7-500k", false, 4.0, None, 1.0, 12.0),
    ("grok-4.7-500k", true, 6.0, None, 1.5, 18.0),
    // Third-party models, current list.
    ("claude-fable-5-2", false, 8.0, Some(10.0), 0.2, 40.0),
    ("claude-haiku-5-5", false, 0.1, Some(0.125), 0.01, 0.5),
    ("claude-opus-5-5", false, 4.0, Some(5.0), 0.2, 20.0),
    ("claude-sonnet-5-5", false, 2.0, Some(2.5), 0.1, 10.0),
    ("gemini-3.1-pro", false, 2.0, None, 0.2, 12.0),
    ("gemini-3.8-flash", false, 0.75, None, 0.075, 3.75),
    ("gemini-4-argon", false, 4.0, None, 0.2, 20.0),
    ("gemini-4-carbon", false, 4.0, None, 0.2, 20.0),
    ("gemini-4-hydrogen", false, 1.5, None, 0.075, 7.5),
    ("gemini-4-neon", false, 3.0, None, 0.15, 15.0),
    ("gpt-6-astra", false, 10.0, Some(12.5), 1.0, 50.0),
    ("gpt-6-luna", false, 0.1, Some(0.125), 0.01, 0.5),
    ("gpt-6-sol", false, 2.0, Some(2.5), 0.2, 10.0),
    ("gpt-6.1-sol", false, 2.0, Some(2.5), 0.1, 10.0),
    ("gpt-6.1-terra", false, 1.0, Some(1.25), 0.05, 5.0),
    ("gpt-6.2-astra", false, 8.0, Some(10.0), 0.4, 40.0),
    ("gpt-6.2-sol", false, 2.0, Some(2.5), 0.1, 10.0),
    ("muse-wonder", false, 4.0, None, 0.2, 20.0),
    // Older third-party models.
    ("claude-sonnet-4", false, 3.0, Some(3.75), 0.3, 15.0),
    ("claude-sonnet-4-1m", false, 6.0, Some(7.5), 0.6, 22.5),
    ("claude-haiku-4-5", false, 1.0, Some(1.25), 0.1, 5.0),
    ("claude-opus-4-5", false, 5.0, Some(6.25), 0.5, 25.0),
    ("claude-sonnet-4-5", false, 3.0, Some(3.75), 0.3, 15.0),
    ("claude-opus-4-6", false, 5.0, Some(6.25), 0.5, 25.0),
    ("claude-sonnet-4-6", false, 3.0, Some(3.75), 0.3, 15.0),
    ("claude-opus-4-7", false, 5.0, Some(6.25), 0.5, 25.0),
    ("claude-opus-4-7", true, 30.0, Some(37.5), 3.0, 150.0),
    ("claude-fable-5", false, 10.0, Some(12.5), 1.0, 50.0),
    ("claude-fable-5-1", false, 10.0, Some(12.5), 0.25, 50.0),
    ("claude-opus-4-8", false, 5.0, Some(6.25), 0.5, 25.0),
    ("claude-opus-5", false, 5.0, Some(6.25), 0.5, 25.0),
    ("claude-sonnet-5", false, 2.0, Some(2.5), 0.2, 10.0),
    ("deepseek-v4.1-flash", false, 0.3, None, 0.006, 1.2),
    ("gemini-2.5-flash", false, 0.3, None, 0.03, 2.5),
    ("gemini-3-flash", false, 0.5, None, 0.05, 3.0),
    ("gemini-3-pro", false, 2.0, None, 0.2, 12.0),
    ("gemini-3-pro-image-preview", false, 2.0, None, 0.2, 12.0),
    ("gemini-3.5-flash", false, 1.5, None, 0.15, 9.0),
    ("gemini-3.5-flash-lite", false, 0.3, None, 0.03, 2.5),
    ("gemini-3.6-flash", false, 1.5, None, 0.15, 7.5),
    ("gemini-3.7-flash", false, 0.75, None, 0.075, 3.75),
    ("glm-5.2", false, 1.4, None, 0.26, 4.4),
    ("glm-5.3", false, 1.4, None, 0.26, 4.4),
    ("glm-5.3-flash", false, 0.15, None, 0.029, 0.5),
    ("kimi-k2.7-code", false, 0.95, None, 0.19, 4.0),
    ("kimi-k3", false, 3.0, None, 0.3, 15.0),
    ("muse-spark-1.3", false, 1.25, None, 0.15, 4.25),
];

/// Grok Build's Auto (`default`) bills individual plans as an included-model request; when the
/// record does not say which model served it, Composer 2.5 stands in for it.
const GROK_BUILD_AUTO: &str = "composer-2.5";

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
    if agent == Agent::Grok {
        return lookup_grok(model).map(|(rate, _)| rate);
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

// ----------------------------- Grok Build -----------------------------

/// A model name as Grok Build records it, reduced to the price list's form: lowercase, the
/// `[context=…,fast=…]` parameters and the effort / thinking / `fast` tokens removed, and
/// Claude's `claude-4.6-opus` order turned into `claude-opus-4-6`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GrokModel {
    name: String,
    fast: bool,
}

const GROK_EFFORT_TOKENS: &[&str] = &[
    "thinking", "none", "minimal", "low", "medium", "high", "xhigh", "max", "extra", "default",
];

fn grok_model(raw: &str) -> GrokModel {
    let lower = raw.trim().to_ascii_lowercase();
    let (base, params) = match lower.split_once('[') {
        Some((base, rest)) => (base.to_string(), rest.trim_end_matches(']').to_string()),
        None => (lower.clone(), String::new()),
    };
    let mut fast = false;
    let mut long_context = false;
    for param in params.split(',') {
        let (key, value) = param.split_once('=').unwrap_or((param, ""));
        match key.trim() {
            "fast" => fast |= value.trim() == "true",
            "context" => {
                let value = value.trim().trim_end_matches('k');
                long_context |= value.parse::<u64>().is_ok_and(|size| size >= 500);
            }
            _ => {}
        }
    }
    let mut tokens: Vec<&str> = Vec::new();
    for token in base.split('-').filter(|token| !token.is_empty()) {
        if token == "fast" {
            fast = true;
        } else if GROK_EFFORT_TOKENS.contains(&token)
            || (token.len() == 8 && token.bytes().all(|byte| byte.is_ascii_digit()))
        {
            // Effort levels and date snapshots do not change the list price.
        } else {
            tokens.push(token);
        }
    }
    // `default` alone is Auto; keep it recognisable.
    if tokens.is_empty() && base.split('-').any(|token| token == "default") {
        tokens.push("default");
    }
    // claude-4.6-opus → claude-opus-4-6; claude-4-sonnet-1m → claude-sonnet-4-1m.
    if tokens.len() >= 3
        && tokens[0] == "claude"
        && tokens[1].starts_with(|c: char| c.is_ascii_digit())
        && ["opus", "sonnet", "haiku", "fable"].contains(&tokens[2])
    {
        let version = tokens[1].replace('.', "-");
        let mut name = format!("claude-{}-{version}", tokens[2]);
        for rest in &tokens[3..] {
            name.push('-');
            name.push_str(rest);
        }
        return GrokModel { name, fast };
    }
    let mut name = tokens.join("-");
    if name.starts_with("claude-") {
        name = name.replace('.', "-");
    }
    if long_context && name == "grok-4.7" {
        name.push_str("-500k");
    }
    GrokModel { name, fast }
}

fn grok_rate(row: &GrokRow) -> Rate {
    let (model, _, input, cache_write, cached_input, output) = *row;
    Rate {
        model,
        input,
        cached_input,
        cache_write: cache_write.unwrap_or(input),
        cache_write_1h: cache_write.unwrap_or(input),
        output,
        long_context: None,
    }
}

/// The page row for a name, preferring its `(Fast)` row when the call ran fast. A fast call on
/// a model without a fast row uses the normal row and counts as approximate.
fn grok_page_rate(name: &str, fast: bool) -> Option<(Rate, bool)> {
    let rows = || GROK_BUILD_RATES.iter().filter(move |row| row.0 == name);
    if fast {
        if let Some(row) = rows().find(|row| row.1) {
            return Some((grok_rate(row), false));
        }
        return rows().find(|row| !row.1).map(|row| (grok_rate(row), true));
    }
    rows().find(|row| !row.1).map(|row| (grok_rate(row), false))
}

/// Grok Build price for a recorded model name, and whether it is approximate. The page's own
/// rows are exact; Auto is priced as Composer 2.5, approximately. Models the page does not list
/// stay unpriced.
fn lookup_grok(model: &str) -> Option<(Rate, bool)> {
    let GrokModel { name, fast } = grok_model(model);
    if name == "default" || name == "auto" {
        return grok_page_rate(GROK_BUILD_AUTO, fast).map(|(rate, _)| (rate, true));
    }
    grok_page_rate(&name, fast)
}

/// Whether `model` of `agent` is priced at an approximate rate: Grok Build models the price
/// list does not name. Every other agent's prices are exact or absent.
pub fn is_approximate_price(agent: Agent, model: &str) -> bool {
    agent == Agent::Grok && lookup_grok(model).is_some_and(|(_, approximate)| approximate)
}

/// Whether the model bills cache writes at their own rate; estimates count a call's new prompt
/// tokens as cache writes only then, and as plain input otherwise.
pub fn has_cache_write_rate(agent: Agent, model: &str) -> bool {
    lookup(agent, model).is_some_and(|rate| (rate.cache_write - rate.input).abs() > f64::EPSILON)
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

    #[test]
    fn grok_build_names_reduce_to_the_price_list() {
        let reduce = |raw: &str| {
            let model = grok_model(raw);
            (model.name, model.fast)
        };
        assert_eq!(reduce("grok-4.7-xhigh-fast"), ("grok-4.7".into(), true));
        assert_eq!(
            reduce("claude-4.6-opus-high-thinking"),
            ("claude-opus-4-6".into(), false)
        );
        assert_eq!(
            reduce("claude-opus-4-8-thinking-max-fast"),
            ("claude-opus-4-8".into(), true)
        );
        assert_eq!(reduce("claude-4-sonnet"), ("claude-sonnet-4".into(), false));
        assert_eq!(reduce("gpt-5.5-extra-high-fast"), ("gpt-5.5".into(), true));
        assert_eq!(
            reduce("gpt-6.2-sol[context=272k,reasoning=xhigh,fast=false]"),
            ("gpt-6.2-sol".into(), false)
        );
        assert_eq!(
            reduce("grok-4.7[context=500k,fast=true]"),
            ("grok-4.7-500k".into(), true)
        );
        assert_eq!(reduce("default"), ("default".into(), false));
    }

    #[test]
    fn grok_build_prices_listed_models_and_auto() {
        let call = usage(1_000_000, 0, 0, 1_000_000);
        let cost = |model: &str| estimate_cost(Agent::Grok, model, call);
        assert!((cost("grok-4.7-xhigh").unwrap() - 8.0).abs() < 1e-9);
        assert!((cost("grok-4.7-xhigh-fast").unwrap() - 16.0).abs() < 1e-9);
        assert!((cost("composer-2.5-fast").unwrap() - 18.0).abs() < 1e-9);
        assert!((cost("claude-4.5-sonnet-thinking").unwrap() - 18.0).abs() < 1e-9);
        for exact in [
            "grok-4.7",
            "composer-2.5",
            "claude-opus-4-7-thinking-high",
            "gpt-6.2-sol",
        ] {
            assert!(!is_approximate_price(Agent::Grok, exact), "{exact}");
        }
        // Auto is billed as Composer 2.5.
        assert!((cost("default").unwrap() - 3.0).abs() < 1e-9);
        assert!(is_approximate_price(Agent::Grok, "default"));
        // A fast call on a model without a fast row uses the normal row.
        assert!((cost("gpt-6.2-sol-fast").unwrap() - 12.0).abs() < 1e-9);
        assert!(is_approximate_price(Agent::Grok, "gpt-6.2-sol-fast"));
        // Models the page does not list stay unpriced.
        for unlisted in ["composer-1", "gpt-5.2", "qwen3-max", "kimi-k2-instruct"] {
            assert!(cost(unlisted).is_none(), "{unlisted}");
            assert!(!is_approximate_price(Agent::Grok, unlisted));
        }
    }

    #[test]
    fn grok_build_cache_writes_follow_the_page() {
        assert!(has_cache_write_rate(
            Agent::Grok,
            "claude-4.6-sonnet-medium"
        ));
        assert!(!has_cache_write_rate(Agent::Grok, "grok-4.7"));
        // Without a listed write price, a recorded cache write is billed as input.
        let write = usage(0, 0, 1_000_000, 0);
        assert!((estimate_cost(Agent::Grok, "grok-4.7", write).unwrap() - 2.0).abs() < 1e-9);
        assert!(
            (estimate_cost(Agent::Grok, "claude-sonnet-4-6", write).unwrap() - 3.75).abs() < 1e-9
        );
    }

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
