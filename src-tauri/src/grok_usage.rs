//! Token usage of Grok Build sessions that record none (the desktop app, the old Cursor CLI,
//! transcript-only sessions), estimated from the conversation.
//!
//! Every stretch of assistant output that ends in tool calls or a reply is one model call. Its
//! prompt is the context when the turn started (the recorded `tokensUsed` when there is one,
//! else the fixed overhead plus the estimated history) plus whatever the turn added before it.
//! Output is the reply, the visible thinking and the tool-call arguments. Prompt caching is
//! inferred as a prefix cache: the previous call's prompt is read from cache unless more than
//! five minutes passed; the rest is a cache write when the model has a write price, plain input
//! otherwise. Text is converted at about one token per CJK character and four other characters
//! per token, unless the session's own breakdown gives a better ratio.

use crate::models::NormalizedUsage;

/// A prefix cache older than this is a miss.
const CACHE_TTL_MS: i64 = 5 * 60 * 1000;
/// Non-CJK characters per token when a session has nothing to calibrate against.
const DEFAULT_CHARS_PER_TOKEN: f64 = 4.0;

/// One event of a conversation, as far as the estimate is concerned.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// A user message that starts a turn. `context` is the recorded context size when it was
    /// created, which includes the fixed overhead and the history before it.
    User { tokens: u64, context: Option<u64> },
    /// Content added to the prompt without a model call: tool results, injected context.
    Input { tokens: u64 },
    /// Model output. `group` ties the parallel tool calls of one model call together;
    /// `message` is the index of the message it belongs to.
    Output {
        tokens: u64,
        reasoning: u64,
        model: String,
        effort: Option<String>,
        timestamp: i64,
        group: Option<String>,
        message: usize,
    },
}

/// One estimated model call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Call {
    pub usage: NormalizedUsage,
    pub model: String,
    pub effort: Option<String>,
    pub timestamp: i64,
    /// The message of the call's first output.
    pub message: usize,
    /// The prompt does not include the fixed overhead yet (nothing recorded it); the index adds
    /// the median overhead of the source's other sessions.
    pub overhead_missing: bool,
    /// Nothing of the prompt was read from cache: the first call, or one after a long pause.
    pub cache_miss: bool,
}

/// Characters-to-tokens conversion for one session.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TokenScale {
    chars_per_token: f64,
}

impl Default for TokenScale {
    fn default() -> Self {
        Self {
            chars_per_token: DEFAULT_CHARS_PER_TOKEN,
        }
    }
}

impl TokenScale {
    /// Calibrate from a recorded breakdown's character and token counts; ratios outside a
    /// plausible range are ignored.
    pub(crate) fn calibrated(characters: u64, tokens: u64) -> Self {
        if characters == 0 || tokens == 0 {
            return Self::default();
        }
        let ratio = characters as f64 / tokens as f64;
        if (2.0..=6.0).contains(&ratio) {
            Self {
                chars_per_token: ratio,
            }
        } else {
            Self::default()
        }
    }

    pub(crate) fn tokens(self, text: &str) -> u64 {
        let mut wide = 0u64;
        let mut other = 0u64;
        for character in text.chars() {
            if is_wide(character) {
                wide += 1;
            } else {
                other += 1;
            }
        }
        wide + (other as f64 / self.chars_per_token).ceil() as u64
    }
}

/// CJK ideographs, kana, hangul and full-width forms: roughly a token each.
fn is_wide(character: char) -> bool {
    matches!(character as u32,
        0x3000..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af
        | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x2fa1f)
}

struct Open {
    prompt: u64,
    output: u64,
    reasoning: u64,
    model: String,
    effort: Option<String>,
    started: i64,
    last: i64,
    group: Option<String>,
    message: usize,
    /// Input arrived after the last output: the next output starts another call, unless it
    /// belongs to the same group.
    closed: bool,
    overhead_missing: bool,
}

/// Estimate every model call of a conversation. `overhead` is the fixed prompt overhead when
/// the session records it; `has_cache_write` says whether a model bills cache writes.
pub(crate) fn estimate(
    steps: &[Step],
    overhead: Option<u64>,
    has_cache_write: &dyn Fn(&str) -> bool,
) -> Vec<Call> {
    let mut calls = Vec::new();
    let mut overhead_known = overhead.is_some();
    let mut context = overhead.unwrap_or(0);
    let mut previous: Option<(u64, i64)> = None;
    let mut open: Option<Open> = None;

    let mut finish = |open: &mut Option<Open>, previous: &mut Option<(u64, i64)>| {
        let Some(call) = open.take() else {
            return;
        };
        let warm = previous.is_some_and(|(_, time)| {
            time == 0 || call.started == 0 || call.started - time <= CACHE_TTL_MS
        });
        let cached = match *previous {
            Some((prompt, _)) if warm => prompt.min(call.prompt),
            _ => 0,
        };
        let fresh = call.prompt - cached;
        let write = has_cache_write(&call.model);
        calls.push(Call {
            usage: NormalizedUsage {
                uncached_input: if write { 0 } else { fresh },
                cache_read: cached,
                cache_creation: if write { fresh } else { 0 },
                cache_creation_1h: 0,
                output: call.output,
                reasoning_output: call.reasoning.min(call.output),
            },
            model: call.model,
            effort: call.effort,
            timestamp: call.started,
            message: call.message,
            overhead_missing: call.overhead_missing,
            cache_miss: cached == 0,
        });
        *previous = Some((call.prompt, call.last));
    };

    for step in steps {
        match step {
            Step::User {
                tokens,
                context: recorded,
            } => {
                finish(&mut open, &mut previous);
                if let Some(recorded) = recorded.filter(|recorded| *recorded > 0) {
                    // A recorded context smaller than the last prompt means the history was
                    // summarized: the cached prefix is gone.
                    if previous.is_some_and(|(prompt, _)| recorded < prompt) {
                        previous = None;
                    }
                    context = recorded;
                    overhead_known = true;
                }
                context += tokens;
            }
            Step::Input { tokens } => {
                if let Some(call) = open.as_mut() {
                    call.closed = true;
                }
                context += tokens;
            }
            Step::Output {
                tokens,
                reasoning,
                model,
                effort,
                timestamp,
                group,
                message,
            } => {
                let continues = open
                    .as_ref()
                    .is_some_and(|call| !call.closed || (group.is_some() && call.group == *group));
                if !continues {
                    finish(&mut open, &mut previous);
                    open = Some(Open {
                        prompt: context,
                        output: 0,
                        reasoning: 0,
                        model: String::new(),
                        effort: None,
                        started: *timestamp,
                        last: *timestamp,
                        group: group.clone(),
                        message: *message,
                        closed: false,
                        overhead_missing: !overhead_known,
                    });
                }
                if let Some(call) = open.as_mut() {
                    call.output += tokens;
                    call.reasoning += reasoning;
                    call.last = call.last.max(*timestamp);
                    if !model.is_empty() {
                        call.model = model.clone();
                    }
                    if effort.is_some() {
                        call.effort = effort.clone();
                    }
                }
                context += tokens;
            }
        }
    }
    finish(&mut open, &mut previous);
    calls
}

/// Add the fixed overhead a session did not record to its estimated calls: into the fresh part
/// of a cache miss, else into the cache read.
pub(crate) fn add_overhead(usage: &mut NormalizedUsage, overhead: u64, cache_miss: bool) {
    if !cache_miss {
        usage.cache_read = usage.cache_read.saturating_add(overhead);
    } else if usage.cache_creation > 0 {
        usage.cache_creation = usage.cache_creation.saturating_add(overhead);
    } else {
        usage.uncached_input = usage.uncached_input.saturating_add(overhead);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(tokens: u64, timestamp: i64, group: Option<&str>, message: usize) -> Step {
        Step::Output {
            tokens,
            reasoning: 0,
            model: "claude-4.6-sonnet-medium".to_string(),
            effort: None,
            timestamp,
            group: group.map(str::to_string),
            message,
        }
    }

    #[test]
    fn tokens_count_cjk_per_character() {
        let scale = TokenScale::default();
        assert_eq!(scale.tokens("abcdefgh"), 2);
        assert_eq!(scale.tokens("你好"), 2);
        assert_eq!(scale.tokens(""), 0);
        let calibrated = TokenScale::calibrated(3_000, 1_000);
        assert_eq!(calibrated.tokens("abcdef"), 2);
        assert_eq!(TokenScale::calibrated(100, 1).tokens("abcdefgh"), 2);
    }

    #[test]
    fn prefix_cache_reads_the_previous_prompt() {
        let steps = vec![
            Step::User {
                tokens: 100,
                context: None,
            },
            output(10, 1_000, None, 1),
            Step::Input { tokens: 50 },
            output(20, 2_000, None, 2),
        ];
        let calls = estimate(&steps, Some(1_000), &|_| true);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].usage.cache_creation, 1_100);
        assert_eq!(calls[0].usage.cache_read, 0);
        assert!(calls[0].cache_miss);
        // Second prompt: 1_100 + 10 output + 50 result; the first prompt is cached.
        assert_eq!(calls[1].usage.cache_read, 1_100);
        assert_eq!(calls[1].usage.cache_creation, 60);
        assert_eq!(calls[1].usage.output, 20);
        assert!(!calls[1].overhead_missing);
    }

    #[test]
    fn long_pauses_miss_the_cache_and_models_without_write_price_pay_input() {
        let steps = vec![
            Step::User {
                tokens: 100,
                context: None,
            },
            output(10, 1_000, None, 1),
            Step::User {
                tokens: 5,
                context: None,
            },
            output(10, 1_000_000, None, 3),
        ];
        let calls = estimate(&steps, None, &|_| false);
        assert_eq!(calls[1].usage.cache_read, 0);
        assert_eq!(calls[1].usage.uncached_input, 115);
        assert!(calls[1].cache_miss);
        assert!(calls[1].overhead_missing);
    }

    #[test]
    fn grouped_tool_calls_are_one_call_and_recorded_context_wins() {
        let steps = vec![
            Step::User {
                tokens: 10,
                context: Some(20_000),
            },
            output(5, 1, Some("call-1"), 1),
            Step::Input { tokens: 100 },
            output(5, 2, Some("call-1"), 2),
            Step::Input { tokens: 100 },
            output(30, 3, Some("call-2"), 3),
        ];
        let calls = estimate(&steps, None, &|_| false);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].usage.context_tokens(), 20_010);
        assert_eq!(calls[0].usage.output, 10);
        assert!(!calls[0].overhead_missing);
        assert_eq!(calls[1].usage.cache_read, 20_010);
        assert_eq!(calls[1].usage.uncached_input, 210);
    }

    #[test]
    fn overhead_goes_to_the_fresh_part_only_on_a_miss() {
        let mut usage = NormalizedUsage {
            uncached_input: 10,
            ..NormalizedUsage::default()
        };
        add_overhead(&mut usage, 100, true);
        assert_eq!(usage.uncached_input, 110);
        add_overhead(&mut usage, 100, false);
        assert_eq!(usage.cache_read, 100);
    }
}
