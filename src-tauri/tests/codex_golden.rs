//! Integration coverage for the fully synthetic Codex fixture tree.

use cc_history_viewer_lib::codex_parser;
use cc_history_viewer_lib::indexer;
use cc_history_viewer_lib::models::{Agent, AgentFilter, PromptOrigin};
use cc_history_viewer_lib::state::{
    ClaudeDataPaths, CodexDataPaths, DataPaths, GeminiDataPaths, GrokDataPaths,
};
use cc_history_viewer_lib::usage_detail;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/codex")
        .join(relative)
}

fn codex_only_paths() -> DataPaths {
    let codex_root = fixture("");
    let missing_claude = PathBuf::from("/synthetic/nonexistent-claude");
    DataPaths {
        claude: ClaudeDataPaths {
            root: missing_claude.clone(),
            history: missing_claude.join("history.jsonl"),
            projects: missing_claude.join("projects"),
            sessions: missing_claude.join("sessions"),
        },
        codex: CodexDataPaths {
            history: codex_root.join("history.jsonl"),
            sessions: codex_root.join("sessions"),
            archived_sessions: codex_root.join("archived_sessions"),
            root: codex_root,
        },
        gemini: GeminiDataPaths::under(PathBuf::from("/synthetic/nonexistent-gemini")),
        grok: GrokDataPaths::under(
            PathBuf::from("/synthetic/nonexistent-grok"),
            vec![PathBuf::from("/synthetic/nonexistent-cursor")],
            PathBuf::from("/synthetic/nonexistent-cursor-app"),
        ),
    }
}

struct TemporaryCache {
    directory: PathBuf,
    path: PathBuf,
}

impl TemporaryCache {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory = std::env::temp_dir().join(format!(
            "coding-agent-history-codex-golden-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("create isolated cache directory");
        let path = directory.join("index-cache-v5.json");
        Self { directory, path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TemporaryCache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn current_history_rollout_and_tool_detail_golden() {
    let history = codex_parser::parse_history(&fixture("history.jsonl"));
    assert_eq!(
        history.len(),
        2,
        "damaged and incomplete history lines are skipped"
    );
    assert_eq!(history[0].agent, Agent::Codex);
    assert_eq!(history[0].session_id.as_deref(), Some("codex-current-0001"));
    assert_eq!(history[0].timestamp, 1_784_275_200_000);
    assert_eq!(history[1].timestamp, 1_784_275_500_000);
    assert!(history.iter().all(|prompt| prompt.project.is_empty()));

    let path = fixture("sessions/2026/07/17/rollout-current.jsonl");
    let rollout = codex_parser::parse_rollout_file(&path).expect("current rollout parses");
    assert_eq!(rollout.agent, Agent::Codex);
    assert_eq!(rollout.session_id, "codex-current-0001");
    assert_eq!(rollout.project.as_deref(), Some("/synthetic/project-alpha"));
    assert_eq!(rollout.version.as_deref(), Some("9.9.0-synthetic"));
    assert_eq!(rollout.source.as_deref(), Some("cli"));
    assert!(!rollout.is_subagent);
    assert_eq!(rollout.models, vec!["gpt-5.4", "gpt-5.4-mini"]);
    assert_eq!(
        rollout
            .user_prompts
            .iter()
            .map(|prompt| prompt.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Synthetic current request", "Synthetic follow-up request"]
    );
    assert_eq!(rollout.usage_entries.len(), 2);

    let first = &rollout.usage_entries[0];
    assert_eq!(first.model, "gpt-5.4");
    assert_eq!(first.project, "/synthetic/project-alpha");
    assert_eq!(first.usage.uncached_input, 600);
    assert_eq!(first.usage.cache_read, 400);
    assert_eq!(first.usage.cache_creation, 0);
    assert_eq!(first.usage.output, 200);
    assert_eq!(first.usage.reasoning_output, 50);
    assert_eq!(first.usage.total_tokens_including_cache(), 1_200);

    let second = &rollout.usage_entries[1];
    assert_eq!(second.model, "gpt-5.4-mini");
    assert_eq!(second.usage.uncached_input, 400);
    assert_eq!(second.usage.cache_read, 100);
    assert_eq!(second.usage.output, 80);
    assert_eq!(second.usage.reasoning_output, 20);
    assert_eq!(second.usage.total_tokens_including_cache(), 580);

    let detail = codex_parser::parse_rollout_detail(&path).expect("current detail parses");
    assert_eq!(detail.agent, Agent::Codex);
    assert_eq!(detail.models, vec!["gpt-5.4", "gpt-5.4-mini"]);
    let blocks = detail
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .collect::<Vec<_>>();
    assert!(blocks.iter().any(|block| {
        block.kind == "text"
            && block.text.as_deref() == Some("Synthetic answer after the damaged line.")
    }));
    assert!(blocks.iter().any(|block| {
        block.kind == "tool_use" && block.tool_name.as_deref() == Some("exec_command")
    }));
    assert!(blocks.iter().any(|block| {
        block.kind == "tool_use" && block.tool_name.as_deref() == Some("apply_patch")
    }));
    assert!(blocks.iter().any(|block| {
        block.kind == "tool_result"
            && block
                .text
                .as_deref()
                .is_some_and(|text| text.contains("synthetic"))
    }));
}

#[test]
fn legacy_and_archived_rollouts_are_normalized() {
    let legacy_path = fixture("sessions/2026/07/16/rollout-legacy.jsonl");
    let legacy = codex_parser::parse_rollout_file(&legacy_path).expect("legacy rollout parses");
    assert_eq!(legacy.session_id, "codex-legacy-0001");
    assert_eq!(legacy.project.as_deref(), Some("/synthetic/project-legacy"));
    assert!(legacy.models.is_empty());
    assert!(legacy.usage_entries.is_empty());
    assert_eq!(legacy.user_prompts.len(), 1);
    assert_eq!(legacy.user_prompts[0].text, "Legacy synthetic request.");

    let detail = codex_parser::parse_rollout_detail(&legacy_path).expect("legacy detail parses");
    let user_text = detail
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .flat_map(|message| message.blocks.iter())
        .filter_map(|block| block.text.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(user_text, vec!["Legacy synthetic request."]);
    assert!(detail
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .any(
            |block| block.kind == "tool_use" && block.tool_name.as_deref() == Some("shell_command")
        ));
    assert!(detail
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .any(|block| block.kind == "tool_result"
            && block.text.as_deref() == Some("synthetic legacy tool output")));

    let archived =
        codex_parser::parse_rollout_file(&fixture("archived_sessions/synthetic-archived.jsonl"))
            .expect("archived rollout parses");
    assert_eq!(archived.session_id, "codex-archived-0001");
    assert_eq!(
        archived.project.as_deref(),
        Some("/synthetic/project-archive")
    );
    assert_eq!(archived.user_prompts[0].text, "Synthetic archived request");
    assert_eq!(archived.models, vec!["gpt-5.3-codex"]);
    assert_eq!(archived.usage_entries.len(), 1);
    assert_eq!(archived.usage_entries[0].usage.uncached_input, 200);
    assert_eq!(archived.usage_entries[0].usage.cache_read, 50);
    assert_eq!(archived.usage_entries[0].usage.output, 40);
    assert_eq!(
        archived.usage_entries[0]
            .usage
            .total_tokens_including_cache(),
        290
    );
}

#[test]
fn mixed_rollout_merges_transition_prompts_and_preserves_tool_details() {
    let path = fixture("cases/rollout-mixed.jsonl");
    let rollout = codex_parser::parse_rollout_file(&path).expect("mixed rollout parses");
    assert_eq!(rollout.session_id, "codex-mixed-0001");
    assert_eq!(rollout.project.as_deref(), Some("/synthetic/project-mixed"));
    assert_eq!(
        rollout
            .user_prompts
            .iter()
            .map(|prompt| prompt.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "Legacy turn before the format upgrade.",
            "Current turn at the format transition.",
            "Second current event turn.",
        ],
        "legacy prompts before the transition merge with canonical event prompts"
    );
    assert_eq!(
        rollout.first_prompt,
        "Legacy turn before the format upgrade."
    );
    assert_eq!(rollout.message_count, 5);

    let detail = codex_parser::parse_rollout_detail(&path).expect("mixed detail parses");
    let user_text = detail
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .flat_map(|message| message.blocks.iter())
        .filter_map(|block| block.text.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(
        user_text,
        vec![
            "Legacy turn before the format upgrade.",
            "Current turn at the format transition.",
            "Second current event turn.",
        ],
        "detail uses exactly the prompt records selected for the index"
    );

    let blocks = detail
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .collect::<Vec<_>>();
    assert!(blocks.iter().any(|block| {
        block.kind == "tool_result"
            && block.tool_name.as_deref() == Some("tool_search")
            && block
                .text
                .as_deref()
                .is_some_and(|text| text.contains("synthetic.search"))
    }));
    assert!(blocks.iter().any(|block| {
        block.kind == "tool_use" && block.tool_name.as_deref() == Some("image_generation")
    }));
    assert!(blocks.iter().any(|block| {
        block.kind == "tool_result"
            && block.tool_name.as_deref() == Some("image_generation")
            && block.text.as_deref().is_some_and(|text| {
                text.contains("Synthetic revised image prompt.")
                    && text.contains("synthetic-image-result")
            })
    }));
    assert!(blocks
        .iter()
        .filter(|block| block.kind == "tool_result")
        .all(|block| block
            .text
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty())));
}

#[test]
fn codex_only_index_filters_subagents_deduplicates_usage_and_reuses_cache() {
    let paths = codex_only_paths();
    let cache = TemporaryCache::new();
    let first = indexer::load_or_build(&paths, Some(cache.path()));

    assert!(!first.from_cache);
    assert_eq!(first.source_files, 8, "history plus seven rollout files");
    assert_eq!(first.reparsed_files, 7);
    assert!(cache.path().is_file());
    assert_eq!(first.prompts.len(), 4);
    assert!(first
        .prompts
        .iter()
        .all(|prompt| prompt.agent == Agent::Codex));
    assert!(first
        .prompts
        .iter()
        .all(|prompt| prompt.id.starts_with("codex-")));
    assert_eq!(
        first
            .prompts
            .iter()
            .filter(|prompt| prompt.origin == PromptOrigin::Both)
            .count(),
        2,
        "history and event prompts merge within Codex"
    );
    assert!(first
        .prompts
        .iter()
        .all(|prompt| { prompt.text != "Synthetic automatically generated subagent task." }));

    assert_eq!(first.sessions.len(), 6);
    assert!(first
        .sessions
        .iter()
        .all(|session| session.agent == Agent::Codex));
    assert!(first
        .sessions
        .iter()
        .all(|session| session.session_id != "codex-subagent-0001"));
    assert!(first
        .session_files
        .contains_key(&(Agent::Codex, "codex-current-0001".to_string())));
    assert!(first
        .session_files
        .contains_key(&(Agent::Codex, "codex-archived-0001".to_string())));

    let all_projects = first.projects_for(AgentFilter::All);
    let codex_projects = first.projects_for(AgentFilter::Codex);
    assert_eq!(all_projects.len(), 4);
    assert_eq!(all_projects.len(), codex_projects.len());
    assert!(first.projects_for(AgentFilter::Claude).is_empty());
    assert!(codex_projects
        .iter()
        .all(|project| project.agents == vec![Agent::Codex]));

    let all = first.stats_for(AgentFilter::All);
    let codex = first.stats_for(AgentFilter::Codex);
    let claude = first.stats_for(AgentFilter::Claude);
    assert_eq!(all.total_prompts, 4);
    assert_eq!(all.total_sessions, 6);
    assert_eq!(all.total_projects, 4);
    assert_eq!(all.total_prompts, codex.total_prompts);
    assert_eq!(all.total_sessions, codex.total_sessions);
    assert_eq!(all.total_projects, codex.total_projects);
    assert_eq!(claude.total_prompts, 0);
    assert_eq!(claude.total_sessions, 0);
    assert_eq!(claude.total_projects, 0);

    let usage = &all.usage;
    assert_eq!(usage.assistant_messages, 6);
    assert_eq!(usage.uncached_input, 1_960);
    assert_eq!(usage.cache_read, 1_090);
    assert_eq!(usage.cache_creation, 0);
    assert_eq!(usage.output, 530);
    assert_eq!(usage.reasoning_output, 140);
    assert_eq!(usage.total_tokens_including_cache, 3_580);
    assert_eq!(usage.unknown_model_tokens, 0);
    assert_eq!(
        usage.total_tokens_including_cache,
        usage.uncached_input + usage.cache_read + usage.output
    );
    assert_eq!(
        usage.total_tokens_including_cache,
        codex.usage.total_tokens_including_cache
    );
    assert_eq!(claude.usage.total_tokens_including_cache, 0);

    let gpt54 = usage
        .by_model
        .iter()
        .find(|model| model.agent == Agent::Codex && model.model == "gpt-5.4")
        .expect("gpt-5.4 model aggregate");
    assert_eq!(
        gpt54.messages, 3,
        "fork copy is removed, distinct event remains"
    );
    assert_eq!(gpt54.uncached_input, 960);
    assert_eq!(gpt54.cache_read, 640);
    assert_eq!(gpt54.output, 320);
    assert_eq!(gpt54.reasoning_output, 80);
    assert_eq!(gpt54.total_tokens_including_cache, 1_920);

    let subagent_project = usage
        .by_project
        .iter()
        .find(|project| project.path == "/synthetic/project-subagent")
        .expect("subagent usage remains attributed to its cwd");
    assert_eq!(subagent_project.agents, vec![Agent::Codex]);
    assert_eq!(subagent_project.uncached_input, 400);
    assert_eq!(subagent_project.cache_read, 300);
    assert_eq!(subagent_project.output, 90);
    assert_eq!(subagent_project.reasoning_output, 30);
    assert_eq!(subagent_project.total_tokens_including_cache, 790);
    assert!(all_projects
        .iter()
        .all(|project| project.path != "/synthetic/project-subagent"));

    let subagent_calls: Vec<u64> = first
        .session_calls(Agent::Codex, "codex-current-0001")
        .iter()
        .filter(|(_, subagent)| subagent.is_some())
        .map(|(call, _)| call.usage.total_tokens_including_cache())
        .collect();
    assert_eq!(
        subagent_calls,
        vec![790],
        "a sub-agent without session_id rolls into the parent its source names"
    );
    let session_sum: u64 = first
        .sessions
        .iter()
        .map(|session| session.usage.total_tokens_including_cache)
        .sum();
    assert_eq!(
        session_sum, usage.total_tokens_including_cache,
        "session totals add up to the global total"
    );

    let search_all = indexer::search(&first.prompts, "synthetic", None, true, AgentFilter::Codex);
    assert_eq!(search_all.len(), 4);
    assert!(
        indexer::search(&first.prompts, "synthetic", None, true, AgentFilter::Claude,).is_empty()
    );

    let second = indexer::load_or_build(&paths, Some(cache.path()));
    assert!(second.from_cache);
    assert_eq!(second.reparsed_files, 0);
    assert_eq!(second.source_files, first.source_files);
    assert_eq!(
        second
            .stats_for(AgentFilter::Codex)
            .usage
            .total_tokens_including_cache,
        3_580
    );
}

/// A synthetic Codex home in a temporary directory.
struct TemporaryCodexHome {
    root: PathBuf,
}

impl TemporaryCodexHome {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "coding-agent-history-codex-home-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("sessions")).expect("create synthetic Codex home");
        Self { root }
    }

    fn write(&self, relative: &str, lines: &[String]) {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().expect("file has a parent")).expect("create directory");
        fs::write(path, lines.join("\n") + "\n").expect("write synthetic file");
    }

    fn paths(&self) -> DataPaths {
        let mut paths = codex_only_paths();
        paths.codex = CodexDataPaths {
            history: self.root.join("history.jsonl"),
            sessions: self.root.join("sessions"),
            archived_sessions: self.root.join("archived_sessions"),
            root: self.root.clone(),
        };
        paths
    }
}

impl Drop for TemporaryCodexHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn token_count(total: [u64; 4], last: [u64; 4]) -> String {
    format!(
        "{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":{},\"cached_input_tokens\":{},\"output_tokens\":{},\"reasoning_output_tokens\":{},\"total_tokens\":{}}},\"last_token_usage\":{{\"input_tokens\":{},\"cached_input_tokens\":{},\"output_tokens\":{},\"reasoning_output_tokens\":{},\"total_tokens\":{}}}}}}}",
        total[0], total[1], total[2], total[3], total[0] + total[2],
        last[0], last[1], last[2], last[3], last[0] + last[2],
    )
}

fn event(timestamp: &str, payload: &str) -> String {
    format!("{{\"timestamp\":\"{timestamp}\",\"type\":\"event_msg\",\"payload\":{payload}}}")
}

fn turn_start(timestamp: &str, turn_id: &str) -> String {
    event(
        timestamp,
        &format!("{{\"type\":\"task_started\",\"turn_id\":\"{turn_id}\"}}"),
    )
}

fn turn_context(timestamp: &str, turn_id: &str) -> String {
    format!(
        "{{\"timestamp\":\"{timestamp}\",\"type\":\"turn_context\",\"payload\":{{\"turn_id\":\"{turn_id}\",\"cwd\":\"/synthetic/fork-root\",\"model\":\"gpt-5.4\",\"effort\":\"high\"}}}}"
    )
}

fn session_meta(timestamp: &str, fields: &str) -> String {
    format!(
        "{{\"timestamp\":\"{timestamp}\",\"type\":\"session_meta\",\"payload\":{{{fields},\"cwd\":\"/synthetic/fork-root\"}}}}"
    )
}

#[test]
fn forked_sub_agent_counts_only_its_own_calls_in_the_root_conversation() {
    const ROOT: &str = "40404040-4040-4040-4040-404040404040";
    const CHILD: &str = "50505050-5050-5050-5050-505050505050";
    let home = TemporaryCodexHome::new();
    let first = token_count([1_000, 0, 50, 10], [1_000, 0, 50, 10]);
    let second = token_count([2_200, 900, 120, 30], [1_200, 900, 70, 20]);
    let after_child = token_count([3_500, 2_000, 160, 40], [1_300, 1_100, 40, 10]);
    let child_own = token_count([2_800, 1_500, 150, 35], [600, 600, 30, 5]);
    let root_file = format!("sessions/2026/04/03/rollout-2026-04-03T10-00-00-{ROOT}.jsonl");
    home.write(
        &root_file,
        &[
            session_meta(
                "2026-04-03T10:00:00.000Z",
                &format!("\"session_id\":\"{ROOT}\",\"id\":\"{ROOT}\",\"source\":\"cli\""),
            ),
            turn_start("2026-04-03T10:00:01.000Z", "turn-root-1"),
            turn_context("2026-04-03T10:00:01.001Z", "turn-root-1"),
            event(
                "2026-04-03T10:00:02.000Z",
                "{\"type\":\"user_message\",\"message\":\"Synthetic root request.\"}",
            ),
            event("2026-04-03T10:00:03.000Z", &first),
            event("2026-04-03T10:00:04.000Z", &second),
            event("2026-04-03T10:05:00.000Z", &after_child),
        ],
    );
    // Full-history spawn: the parent's history re-stamped at spawn time without its
    // turn_context, then the child's own turn. The child ends after the root.
    home.write(
        &format!("sessions/2026/04/03/rollout-2026-04-03T10-01-00-{CHILD}.jsonl"),
        &[
            session_meta(
                "2026-04-03T10:01:00.000Z",
                &format!(
                    "\"session_id\":\"{ROOT}\",\"id\":\"{CHILD}\",\"forked_from_id\":\"{ROOT}\",\"parent_thread_id\":\"{ROOT}\",\"source\":{{\"subagent\":{{\"thread_spawn\":{{\"parent_thread_id\":\"{ROOT}\",\"depth\":1}}}}}}"
                ),
            ),
            session_meta(
                "2026-04-03T10:01:00.010Z",
                &format!("\"session_id\":\"{ROOT}\",\"id\":\"{ROOT}\",\"source\":\"cli\""),
            ),
            turn_start("2026-04-03T10:01:00.011Z", "turn-root-1"),
            event("2026-04-03T10:01:00.012Z", &first),
            event("2026-04-03T10:01:00.013Z", &second),
            turn_start("2026-04-03T10:01:01.000Z", "turn-child-1"),
            turn_context("2026-04-03T10:01:01.001Z", "turn-child-1"),
            event("2026-04-03T10:01:02.000Z", &child_own),
            event(
                "2026-04-03T10:06:00.000Z",
                "{\"type\":\"agent_message\",\"message\":\"Synthetic sub-agent report.\"}",
            ),
        ],
    );
    home.write(
        "history.jsonl",
        &[
            format!("{{\"session_id\":\"{ROOT}\",\"text\":\"Synthetic root request.\",\"ts\":1775210402}}"),
            format!("{{\"session_id\":\"{ROOT}\",\"text\":\"Synthetic history-only follow-up.\",\"ts\":1775210820}}"),
        ],
    );
    let index = indexer::load_or_build(&home.paths(), None);

    let root = index
        .sessions
        .iter()
        .find(|session| session.session_id == ROOT)
        .expect("root conversation listed although the sub-agent ends later");
    assert_eq!(index.sessions.len(), 1);
    assert!(
        index.session_files[&(Agent::Codex, ROOT.to_string())].ends_with(&format!("{ROOT}.jsonl"))
    );
    let calls = index.session_calls(Agent::Codex, ROOT);
    assert_eq!(calls.len(), 4, "three root calls plus one sub-agent call");
    let subagent_tokens: u64 = calls
        .iter()
        .filter(|(_, subagent)| subagent.is_some())
        .map(|(call, _)| call.usage.total_tokens_including_cache())
        .sum();
    assert_eq!(
        subagent_tokens, 630,
        "copied parent counts are not sub-agent usage"
    );
    assert_eq!(
        root.usage.total_tokens_including_cache,
        1_050 + 1_270 + 1_340 + 630
    );
    assert_eq!(
        index
            .stats_for(AgentFilter::Codex)
            .usage
            .total_tokens_including_cache,
        root.usage.total_tokens_including_cache,
        "nothing is counted twice globally"
    );

    let origin_of = |text: &str| {
        index
            .prompts
            .iter()
            .find(|prompt| prompt.text == text && prompt.session_id.as_deref() == Some(ROOT))
            .map(|prompt| prompt.origin)
    };
    assert_eq!(
        origin_of("Synthetic root request."),
        Some(PromptOrigin::Both)
    );
    assert_eq!(
        origin_of("Synthetic history-only follow-up."),
        Some(PromptOrigin::History),
        "the root's history prompts survive a sub-agent sharing its id"
    );
}

#[test]
fn sub_agents_without_session_id_roll_up_through_their_parents_to_the_root() {
    const ROOT: &str = "60606060-6060-6060-6060-606060606060";
    const CHILD: &str = "70707070-7070-7070-7070-707070707070";
    const GRANDCHILD: &str = "80808080-8080-8080-8080-808080808080";
    let home = TemporaryCodexHome::new();
    let spawned = |parent: &str, depth: u32| {
        format!("\"source\":{{\"subagent\":{{\"thread_spawn\":{{\"parent_thread_id\":\"{parent}\",\"depth\":{depth}}}}}}}")
    };
    let rollout = |id: &str, minute: u32, source: &str, last: [u64; 4]| {
        let start = format!("2026-04-04T10:{minute:02}:00.000Z");
        home.write(
            &format!("sessions/2026/04/04/rollout-2026-04-04T10-{minute:02}-00-{id}.jsonl"),
            &[
                session_meta(&start, &format!("\"id\":\"{id}\",{source}")),
                turn_start(
                    &format!("2026-04-04T10:{minute:02}:01.000Z"),
                    &format!("turn-{id}"),
                ),
                turn_context(
                    &format!("2026-04-04T10:{minute:02}:01.001Z"),
                    &format!("turn-{id}"),
                ),
                event(
                    &format!("2026-04-04T10:{minute:02}:02.000Z"),
                    &token_count(last, last),
                ),
            ],
        );
    };
    rollout(ROOT, 0, "\"source\":\"cli\"", [1_000, 0, 100, 10]);
    rollout(CHILD, 1, &spawned(ROOT, 1), [500, 0, 50, 5]);
    rollout(GRANDCHILD, 2, &spawned(CHILD, 2), [200, 0, 20, 2]);
    let index = indexer::load_or_build(&home.paths(), None);

    assert_eq!(index.sessions.len(), 1);
    let root = &index.sessions[0];
    assert_eq!(root.session_id, ROOT);
    assert_eq!(root.usage.total_tokens_including_cache, 1_100 + 550 + 220);
    let calls = index.session_calls(Agent::Codex, ROOT);
    assert_eq!(
        calls
            .iter()
            .filter(|(_, subagent)| subagent.is_some())
            .count(),
        2
    );
    assert!(index.session_calls(Agent::Codex, CHILD).is_empty());
}

#[test]
fn spawn_agent_outputs_tie_codex_sub_agents_to_their_cards() {
    const ROOT: &str = "90909090-9090-9090-9090-909090909090";
    const WORKER: &str = "91919191-9191-9191-9191-919191919191";
    const REVIEWER: &str = "92929292-9292-9292-9292-929292929292";
    const REVIEW: &str = "93939393-9393-9393-9393-939393939393";
    let home = TemporaryCodexHome::new();
    let line = |timestamp: &str, kind: &str, payload: serde_json::Value| {
        serde_json::json!({ "timestamp": timestamp, "type": kind, "payload": payload }).to_string()
    };
    let usage = |input: u64| token_count([input, 0, 10, 0], [input, 0, 10, 0]);
    let root_file = format!("sessions/2026/04/05/rollout-2026-04-05T10-00-00-{ROOT}.jsonl");
    home.write(
        &root_file,
        &[
            session_meta(
                "2026-04-05T10:00:00.000Z",
                &format!("\"session_id\":\"{ROOT}\",\"id\":\"{ROOT}\",\"source\":\"cli\""),
            ),
            turn_start("2026-04-05T10:00:01.000Z", "turn-root"),
            turn_context("2026-04-05T10:00:01.001Z", "turn-root"),
            event("2026-04-05T10:00:02.000Z", &usage(100)),
            line(
                "2026-04-05T10:00:03.000Z",
                "response_item",
                serde_json::json!({"type": "function_call", "call_id": "call-v1", "name": "spawn_agent", "arguments": "{}"}),
            ),
            line(
                "2026-04-05T10:00:04.000Z",
                "response_item",
                serde_json::json!({"type": "function_call_output", "call_id": "call-v1",
                    "output": format!("{{\"agent_id\":\"{WORKER}\",\"nickname\":\"Ada\"}}")}),
            ),
            line(
                "2026-04-05T10:00:05.000Z",
                "response_item",
                serde_json::json!({"type": "function_call", "call_id": "call-v2", "name": "spawn_agent", "arguments": "{}"}),
            ),
            line(
                "2026-04-05T10:00:06.000Z",
                "response_item",
                serde_json::json!({"type": "function_call_output", "call_id": "call-v2",
                    "output": {"content": "{\"task_name\":\"/root/reviewer\"}", "success": true}}),
            ),
            line(
                "2026-04-05T10:00:07.000Z",
                "response_item",
                serde_json::json!({"type": "function_call", "call_id": "call-shell", "name": "shell", "arguments": "{}"}),
            ),
            line(
                "2026-04-05T10:00:08.000Z",
                "response_item",
                serde_json::json!({"type": "function_call_output", "call_id": "call-shell",
                    "output": format!("{{\"agent_id\":\"{REVIEW}\"}}")}),
            ),
        ],
    );
    let child = |id: &str, minute: u32, fields: &str, input: u64| {
        home.write(
            &format!("sessions/2026/04/05/rollout-2026-04-05T10-{minute:02}-00-{id}.jsonl"),
            &[
                session_meta(
                    &format!("2026-04-05T10:{minute:02}:00.000Z"),
                    &format!("\"session_id\":\"{ROOT}\",\"id\":\"{id}\",{fields}"),
                ),
                turn_start(
                    &format!("2026-04-05T10:{minute:02}:01.000Z"),
                    &format!("turn-{id}"),
                ),
                turn_context(
                    &format!("2026-04-05T10:{minute:02}:01.001Z"),
                    &format!("turn-{id}"),
                ),
                event(&format!("2026-04-05T10:{minute:02}:02.000Z"), &usage(input)),
            ],
        );
    };
    child(
        WORKER,
        1,
        &format!("\"source\":{{\"subagent\":{{\"thread_spawn\":{{\"parent_thread_id\":\"{ROOT}\",\"depth\":1,\"agent_nickname\":\"Ada\",\"agent_role\":\"worker\"}}}}}}"),
        3_000,
    );
    child(
        REVIEWER,
        2,
        &format!("\"agent_path\":\"/root/reviewer\",\"agent_role\":\"reviewer\",\"source\":{{\"subagent\":{{\"thread_spawn\":{{\"parent_thread_id\":\"{ROOT}\",\"depth\":1}}}}}}"),
        2_000,
    );
    child(REVIEW, 3, "\"source\":{\"subagent\":\"review\"}", 1_000);

    let index = indexer::load_or_build(&home.paths(), None);
    let mut detail =
        codex_parser::parse_rollout_detail(&home.root.join(&root_file)).expect("root detail");
    usage_detail::attach_usage_breakdown(&mut detail, &index.session_calls(Agent::Codex, ROOT));

    let rows = &detail.usage_breakdown.by_subagent;
    let summary: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.id.as_str(),
                row.name.as_deref(),
                row.kind.as_deref(),
                row.card.as_ref().map(|card| card.message_uuid.as_str()),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (WORKER, Some("Ada"), Some("worker"), Some("call-v1")),
            (REVIEWER, None, Some("reviewer"), Some("call-v2")),
            (REVIEW, None, Some("review"), None),
        ],
        "V1 agent_id and V2 task_name link; a shell output naming a thread does not"
    );
    let card = rows[0].card.as_ref().unwrap();
    let message = detail
        .messages
        .iter()
        .find(|message| message.uuid == card.message_uuid)
        .unwrap();
    assert_eq!(
        message.blocks[card.block_index].tool_name.as_deref(),
        Some("spawn_agent")
    );
}
