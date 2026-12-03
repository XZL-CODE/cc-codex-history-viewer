//! Detail-view usage: price each call the transcript carries, flag the calls another session
//! owns (fork/resume copies), and split the session's attributed calls by call, by model and
//! by sub-agent.

use crate::indexer::{event_cost, event_price_is_approximate};
use crate::models::{
    ConversationDetail, CostParts, NormalizedUsage, SessionModelUsage, SpawnCall, SpawnCard,
    SubagentUsage, UsageBreakdown, UsageCall,
};
use crate::parser::{SubagentInfo, UsageEntry};
use crate::pricing;
use std::collections::{BTreeMap, HashMap};

/// Known efforts from lowest to highest across Claude Code and Codex. Values outside this list
/// sort after them, alphabetically; calls with no recorded effort sort last.
const EFFORT_ORDER: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_rank(effort: Option<&str>) -> (usize, &str) {
    match effort {
        Some(value) => (
            EFFORT_ORDER
                .iter()
                .position(|known| *known == value)
                .unwrap_or(EFFORT_ORDER.len()),
            value,
        ),
        None => (EFFORT_ORDER.len() + 1, ""),
    }
}

#[derive(Default)]
struct ModelAggregate {
    calls: usize,
    usage: NormalizedUsage,
    cost: f64,
    no_cache_cost: f64,
    unpriced: bool,
    estimated: bool,
    approx_price: bool,
}

/// A call's cost by category and without cache. A recorded cost (Grok CLI 1.x) scales the
/// price-list split to it; when the price list does not know the model, the recorded cost has
/// no category split and counts as its own no-cache cost.
fn call_costs(entry: &UsageEntry) -> Option<(Option<CostParts>, f64)> {
    let parts = pricing::estimate_cost_parts(entry.agent, &entry.model, entry.usage);
    let no_cache = pricing::estimate_cost_without_cache(entry.agent, &entry.model, entry.usage);
    match (entry.recorded_cost_usd, parts, no_cache) {
        (Some(recorded), Some(parts), Some(no_cache)) if parts.total() > 0.0 => {
            let scale = recorded / parts.total();
            Some((
                Some(CostParts {
                    uncached_input: parts.uncached_input * scale,
                    cache_read: parts.cache_read * scale,
                    cache_creation: parts.cache_creation * scale,
                    output: parts.output * scale,
                }),
                no_cache * scale,
            ))
        }
        (Some(recorded), _, _) => Some((None, recorded)),
        (None, Some(parts), Some(no_cache)) => Some((Some(parts), no_cache)),
        _ => None,
    }
}

/// Fill `detail.usage_breakdown`, and each message's `usage.est_cost_usd` / `attributed`, from
/// the calls the index attributes to the session (`AppIndex::session_calls`). Token sums over
/// the breakdown equal `detail.usage`; costs cover known-price models only, as everywhere else.
pub fn attach_usage_breakdown(
    detail: &mut ConversationDetail,
    calls: &[(&UsageEntry, Option<&SubagentInfo>)],
) {
    let agent = detail.agent;
    let owned: HashMap<&str, &UsageEntry> = calls
        .iter()
        .map(|(entry, _)| (entry.dedup_key.as_str(), *entry))
        .collect();

    let mut unattributed_calls = 0usize;
    for message in &mut detail.messages {
        let Some(usage) = message.usage.as_mut() else {
            continue;
        };
        match owned.get(usage.call_key.as_str()) {
            // The index may have completed the call (Grok Build estimates get the fixed prompt
            // overhead there), so show its numbers.
            Some(entry) => {
                usage.usage = entry.usage;
                usage.est_cost_usd = event_cost(entry);
                usage.estimated = entry.estimated;
                usage.approx_price =
                    usage.est_cost_usd.is_some() && event_price_is_approximate(entry);
                usage.attributed = true;
            }
            None => {
                usage.est_cost_usd = pricing::estimate_cost(agent, &usage.model, usage.usage);
                usage.attributed = false;
                unattributed_calls += 1;
            }
        }
    }

    let mut by_model: BTreeMap<(&str, Option<&str>), ModelAggregate> = BTreeMap::new();
    let mut cost_parts = CostParts::default();
    let mut est_cost_no_cache_usd = 0.0;
    let mut timeline = Vec::with_capacity(calls.len());
    let mut by_subagent: BTreeMap<&str, (&SubagentInfo, ModelAggregate)> = BTreeMap::new();
    for (entry, subagent) in calls {
        let costs = call_costs(entry);
        let cost = event_cost(entry);
        let approx_price = cost.is_some() && event_price_is_approximate(entry);
        let aggregate = by_model
            .entry((entry.model.as_str(), entry.effort.as_deref()))
            .or_default();
        aggregate.calls += 1;
        aggregate.usage.add_assign(entry.usage);
        aggregate.estimated |= entry.estimated;
        aggregate.approx_price |= approx_price;
        match (costs, cost) {
            (Some((parts, no_cache)), Some(cost)) => {
                if let Some(parts) = parts {
                    cost_parts.add_assign(parts);
                }
                est_cost_no_cache_usd += no_cache;
                aggregate.cost += cost;
                aggregate.no_cache_cost += no_cache;
            }
            _ => aggregate.unpriced = true,
        }
        if let Some(info) = subagent {
            let (_, row) = by_subagent
                .entry(info.id.as_str())
                .or_insert_with(|| (info, ModelAggregate::default()));
            row.calls += 1;
            row.usage.add_assign(entry.usage);
            match cost {
                Some(cost) => row.cost += cost,
                None => row.unpriced = true,
            }
        }
        timeline.push(UsageCall {
            call_key: entry.dedup_key.clone(),
            timestamp: entry.timestamp,
            model: entry.model.clone(),
            usage: entry.usage,
            effort: entry.effort.clone(),
            est_cost_usd: cost,
            subagent: subagent.is_some(),
            estimated: entry.estimated,
            approx_price,
        });
    }

    let mut model_totals: HashMap<String, u64> = HashMap::new();
    for ((model, _), aggregate) in &by_model {
        *model_totals.entry((*model).to_string()).or_default() +=
            aggregate.usage.total_tokens_including_cache();
    }
    let mut by_model: Vec<SessionModelUsage> = by_model
        .into_iter()
        .map(|((model, effort), aggregate)| SessionModelUsage {
            model: model.to_string(),
            effort: effort.map(str::to_string),
            calls: aggregate.calls,
            usage: aggregate.usage,
            total_tokens_including_cache: aggregate.usage.total_tokens_including_cache(),
            est_cost_usd: (!aggregate.unpriced).then_some(aggregate.cost),
            est_cost_no_cache_usd: (!aggregate.unpriced).then_some(aggregate.no_cache_cost),
            estimated: aggregate.estimated,
            approx_price: aggregate.approx_price,
        })
        .collect();
    by_model.sort_by(|left, right| {
        model_totals[&right.model]
            .cmp(&model_totals[&left.model])
            .then_with(|| left.model.cmp(&right.model))
            .then_with(|| {
                effort_rank(left.effort.as_deref()).cmp(&effort_rank(right.effort.as_deref()))
            })
    });

    let mut by_subagent: Vec<SubagentUsage> = by_subagent
        .into_values()
        .map(|(info, row)| SubagentUsage {
            id: info.id.clone(),
            name: info.name.clone(),
            kind: info.kind.clone(),
            calls: row.calls,
            usage: row.usage,
            total_tokens_including_cache: row.usage.total_tokens_including_cache(),
            est_cost_usd: (!row.unpriced).then_some(row.cost),
            card: spawn_card(&detail.spawn_calls, info),
        })
        .collect();
    by_subagent.sort_by(|left, right| {
        right
            .total_tokens_including_cache
            .cmp(&left.total_tokens_including_cache)
            .then_with(|| left.id.cmp(&right.id))
    });

    detail.usage_breakdown = UsageBreakdown {
        calls: timeline,
        by_model,
        cost_parts,
        est_cost_no_cache_usd,
        unattributed_calls,
        by_subagent,
    };
}

/// The tool card that started a sub-agent: the one spawn call whose recorded keys name it.
/// None when no call, or more than one, does.
fn spawn_card(spawn_calls: &[SpawnCall], info: &SubagentInfo) -> Option<SpawnCard> {
    let same = |left: &Option<String>, right: Option<&String>| {
        left.as_ref().is_some_and(|left| Some(left) == right)
    };
    let mut matches = spawn_calls.iter().filter(|call| {
        info.spawn_tool_use_id.as_ref() == Some(&call.tool_use_id)
            || same(&call.workflow_run_id, info.workflow_run_id.as_ref())
            || same(&call.agent_id, Some(&info.id))
            || same(&call.task_name, info.agent_path.as_ref())
    });
    let first = matches.next()?;
    if matches.any(|other| other.tool_use_id != first.tool_use_id) {
        return None;
    }
    Some(SpawnCard {
        message_uuid: first.message_uuid.clone(),
        block_index: first.block_index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Agent, ChatMessage, ContentBlock, MessageUsage, SessionUsage};

    fn usage(uncached: u64, cache_read: u64, output: u64) -> NormalizedUsage {
        NormalizedUsage {
            uncached_input: uncached,
            cache_read,
            cache_creation: 0,
            cache_creation_1h: 0,
            output,
            reasoning_output: 0,
        }
    }

    fn entry(key: &str, model: &str, timestamp: i64, usage: NormalizedUsage) -> UsageEntry {
        UsageEntry {
            agent: Agent::Claude,
            dedup_key: key.to_string(),
            model: model.to_string(),
            timestamp,
            project: "/synthetic".to_string(),
            usage,
            effort: None,
            estimated: false,
            overhead_missing: false,
            cache_miss: false,
            recorded_cost_usd: None,
        }
    }

    fn entry_at(
        key: &str,
        model: &str,
        effort: Option<&str>,
        usage: NormalizedUsage,
    ) -> UsageEntry {
        UsageEntry {
            effort: effort.map(str::to_string),
            estimated: false,
            overhead_missing: false,
            cache_miss: false,
            recorded_cost_usd: None,
            ..entry(key, model, 0, usage)
        }
    }

    fn message(role: &str, usage: Option<MessageUsage>) -> ChatMessage {
        ChatMessage {
            agent: Agent::Claude,
            uuid: String::new(),
            role: role.to_string(),
            timestamp: 0,
            is_sidechain: false,
            blocks: vec![ContentBlock {
                kind: "text".to_string(),
                text: Some("x".to_string()),
                tool_name: None,
                tool_input: None,
                truncated: false,
                persisted_output: None,
            }],
            usage,
        }
    }

    fn carried(key: &str, model: &str, usage: NormalizedUsage) -> Option<MessageUsage> {
        Some(MessageUsage {
            call_key: key.to_string(),
            model: model.to_string(),
            usage,
            effort: None,
            est_cost_usd: None,
            attributed: true,
            estimated: false,
            approx_price: false,
        })
    }

    fn detail(messages: Vec<ChatMessage>) -> ConversationDetail {
        ConversationDetail {
            agent: Agent::Claude,
            session_id: "s".to_string(),
            project: "/synthetic".to_string(),
            git_branch: None,
            started_at: 0,
            ended_at: 0,
            cli_version: None,
            source: None,
            models: Vec::new(),
            messages,
            usage: SessionUsage::default(),
            usage_breakdown: UsageBreakdown::default(),
            spawn_calls: Vec::new(),
        }
    }

    #[test]
    fn prices_messages_flags_copies_and_splits_owned_calls_by_model() {
        const SONNET: &str = "claude-sonnet-4-5-20250929";
        let a = usage(1_000, 9_000, 100);
        let b = usage(500, 0, 50);
        let c = usage(2_000, 0, 10);
        let d = usage(300, 700, 20);
        let mut detail = detail(vec![
            message("user", None),
            message("assistant", carried("a", SONNET, a)),
            message("assistant", carried("b", SONNET, b)),
            message("assistant", carried("c", "mystery-model", c)),
            message("assistant", None),
        ]);
        let index_calls = [
            entry("a", SONNET, 10, a),
            entry("c", "mystery-model", 20, c),
            entry("d", SONNET, 30, d),
        ];
        let helper = SubagentInfo {
            id: "helper".to_string(),
            ..SubagentInfo::default()
        };
        let calls: Vec<(&UsageEntry, Option<&SubagentInfo>)> = vec![
            (&index_calls[0], None),
            (&index_calls[1], None),
            (&index_calls[2], Some(&helper)),
        ];
        attach_usage_breakdown(&mut detail, &calls);

        let carried = |index: usize| detail.messages[index].usage.as_ref().unwrap();
        assert!(carried(1).attributed);
        assert!(carried(1).est_cost_usd.unwrap() > 0.0);
        assert!(!carried(2).attributed, "b belongs to another session");
        assert!(
            carried(2).est_cost_usd.is_some(),
            "copies are still priced for display"
        );
        assert!(carried(3).attributed);
        assert!(
            carried(3).est_cost_usd.is_none(),
            "unknown model stays unpriced"
        );
        assert!(detail.messages[4].usage.is_none());

        let breakdown = &detail.usage_breakdown;
        assert_eq!(breakdown.unattributed_calls, 1);
        assert_eq!(
            breakdown
                .calls
                .iter()
                .map(|call| (call.call_key.as_str(), call.subagent))
                .collect::<Vec<_>>(),
            vec![("a", false), ("c", false), ("d", true)]
        );
        assert_eq!(breakdown.by_model.len(), 2);
        let sonnet = &breakdown.by_model[0];
        assert_eq!(sonnet.model, SONNET, "largest model first");
        assert_eq!(sonnet.calls, 2);
        assert_eq!(sonnet.usage.uncached_input, 1_300);
        assert_eq!(sonnet.usage.cache_read, 9_700);
        assert_eq!(sonnet.total_tokens_including_cache, 11_120);
        let mystery = &breakdown.by_model[1];
        assert_eq!(mystery.calls, 1);
        assert!(mystery.est_cost_usd.is_none());
        assert!(mystery.est_cost_no_cache_usd.is_none());

        let token_sum: u64 = breakdown
            .calls
            .iter()
            .map(|call| call.usage.total_tokens_including_cache())
            .sum();
        let model_sum: u64 = breakdown
            .by_model
            .iter()
            .map(|row| row.total_tokens_including_cache)
            .sum();
        assert_eq!(token_sum, model_sum);
        assert_eq!(token_sum, 11_120 + 2_010);

        let priced: f64 = breakdown
            .calls
            .iter()
            .filter_map(|call| call.est_cost_usd)
            .sum();
        assert!((breakdown.cost_parts.total() - priced).abs() < 1e-12);
        assert!((sonnet.est_cost_usd.unwrap() - priced).abs() < 1e-12);
        assert!(
            breakdown.est_cost_no_cache_usd > priced,
            "9.7k cached reads at a tenth of the price save money"
        );
        assert!(
            (sonnet.est_cost_no_cache_usd.unwrap() - breakdown.est_cost_no_cache_usd).abs() < 1e-12
        );
    }

    #[test]
    fn sub_agent_rows_sum_their_calls_and_link_only_an_unambiguous_spawn_call() {
        const SONNET: &str = "claude-sonnet-4-5-20250929";
        let index_calls = [
            entry("1", SONNET, 10, usage(100, 0, 10)),
            entry("2", SONNET, 20, usage(200, 0, 10)),
            entry("3", "mystery-model", 30, usage(500, 0, 10)),
            entry("4", SONNET, 40, usage(10, 0, 10)),
        ];
        let solo = SubagentInfo {
            id: "solo".to_string(),
            agent_path: Some("/root/solo".to_string()),
            ..SubagentInfo::default()
        };
        let twin = SubagentInfo {
            id: "twin".to_string(),
            agent_path: Some("/root/twin".to_string()),
            ..SubagentInfo::default()
        };
        let calls: Vec<(&UsageEntry, Option<&SubagentInfo>)> = vec![
            (&index_calls[0], Some(&solo)),
            (&index_calls[1], Some(&solo)),
            (&index_calls[2], Some(&twin)),
            (&index_calls[3], None),
        ];
        let spawn = |id: &str, task_name: &str| SpawnCall {
            message_uuid: format!("message-{id}"),
            block_index: 2,
            tool_use_id: id.to_string(),
            task_name: Some(task_name.to_string()),
            ..SpawnCall::default()
        };
        let mut detail = detail(Vec::new());
        detail.spawn_calls = vec![
            spawn("a", "/root/solo"),
            spawn("b", "/root/twin"),
            spawn("c", "/root/twin"),
        ];
        attach_usage_breakdown(&mut detail, &calls);

        let rows = &detail.usage_breakdown.by_subagent;
        assert_eq!(rows.len(), 2, "the session's own call has no row");
        assert_eq!(rows[0].id, "twin", "most tokens first");
        assert_eq!(
            rows[0].est_cost_usd, None,
            "an unpriced call leaves the row unpriced"
        );
        assert_eq!(rows[0].card, None, "two spawn calls name it: no guess");
        assert_eq!(rows[1].id, "solo");
        assert_eq!(rows[1].calls, 2);
        assert_eq!(rows[1].total_tokens_including_cache, 320);
        assert!(rows[1].est_cost_usd.is_some());
        assert_eq!(
            rows[1].card,
            Some(SpawnCard {
                message_uuid: "message-a".to_string(),
                block_index: 2,
            })
        );
    }

    #[test]
    fn splits_each_model_by_effort_and_keeps_a_models_rows_together() {
        const OPUS: &str = "claude-opus-4-5-20251101";
        const SONNET: &str = "claude-sonnet-4-5-20250929";
        let index_calls = [
            entry_at("1", SONNET, Some("high"), usage(5_000, 0, 10)),
            entry_at("2", OPUS, Some("xhigh"), usage(1_000, 0, 10)),
            entry_at("3", OPUS, None, usage(100, 0, 10)),
            entry_at("4", OPUS, Some("high"), usage(2_000, 0, 10)),
            entry_at("5", OPUS, Some("custom"), usage(10, 0, 10)),
            entry_at("6", OPUS, Some("xhigh"), usage(3_000, 0, 10)),
        ];
        let calls: Vec<(&UsageEntry, Option<&SubagentInfo>)> =
            index_calls.iter().map(|entry| (entry, None)).collect();
        let mut detail = detail(Vec::new());
        attach_usage_breakdown(&mut detail, &calls);

        let breakdown = &detail.usage_breakdown;
        assert_eq!(
            breakdown
                .calls
                .iter()
                .map(|call| call.effort.as_deref())
                .collect::<Vec<_>>(),
            vec![
                Some("high"),
                Some("xhigh"),
                None,
                Some("high"),
                Some("custom"),
                Some("xhigh")
            ]
        );
        // Opus has more tokens in total (6.2k vs 5k) though no single Opus row beats Sonnet.
        assert_eq!(
            breakdown
                .by_model
                .iter()
                .map(|row| (row.model.as_str(), row.effort.as_deref(), row.calls))
                .collect::<Vec<_>>(),
            vec![
                (OPUS, Some("high"), 1),
                (OPUS, Some("xhigh"), 2),
                (OPUS, Some("custom"), 1),
                (OPUS, None, 1),
                (SONNET, Some("high"), 1),
            ]
        );
        assert_eq!(breakdown.by_model[1].usage.uncached_input, 4_000);
        let row_sum: u64 = breakdown
            .by_model
            .iter()
            .map(|row| row.total_tokens_including_cache)
            .sum();
        assert_eq!(row_sum, 5_010 + 6_110 + 50);
    }

    #[test]
    fn no_owned_calls_leaves_an_empty_breakdown_and_marks_every_call_foreign() {
        let mut detail = detail(vec![message(
            "assistant",
            carried("x", "claude-sonnet-4-5", usage(10, 0, 5)),
        )]);
        attach_usage_breakdown(&mut detail, &[]);
        assert!(!detail.messages[0].usage.as_ref().unwrap().attributed);
        assert_eq!(detail.usage_breakdown.unattributed_calls, 1);
        assert!(detail.usage_breakdown.calls.is_empty());
        assert!(detail.usage_breakdown.by_model.is_empty());
        assert_eq!(detail.usage_breakdown.est_cost_no_cache_usd, 0.0);
    }
}
