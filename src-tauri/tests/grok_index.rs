//! Grok Build source: every store the family leaves on disk, built as a synthetic tree at test
//! time (SQLite databases cannot live in fixtures as text). Shapes follow real recordings and the
//! Grok CLI 1.x source; all content is made up.

use cc_history_viewer_lib::content_search;
use cc_history_viewer_lib::grok_parser;
use cc_history_viewer_lib::indexer;
use cc_history_viewer_lib::models::{Agent, AgentFilter, PromptOrigin, SessionSummary};
use cc_history_viewer_lib::state::{
    ClaudeDataPaths, CodexDataPaths, DataPaths, GeminiDataPaths, GrokDataPaths,
};
use cc_history_viewer_lib::usage_detail;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const TUI: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const CLI: &str = "bbbbbbbb-0000-4000-8000-000000000002";
const CLI_SUB: &str = "bbbbbbbb-0000-4000-8000-000000000003";
const DESK: &str = "cccccccc-0000-4000-8000-000000000004";
const DESK_SUB: &str = "cccccccc-0000-4000-8000-000000000005";
const DESK_NEW: &str = "cccccccc-0000-4000-8000-000000000006";
const CURSOR_CLI: &str = "dddddddd-0000-4000-8000-000000000007";
const TRANSCRIPT_ONLY: &str = "eeeeeeee-0000-4000-8000-000000000008";

const TUI_PROJECT: &str = "/synthetic/grok-app";
const CLI_PROJECT: &str = "/synthetic/cli-app";
const DESK_PROJECT: &str = "/synthetic/desk-app";

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Tree {
    root: PathBuf,
    paths: DataPaths,
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn ms(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn write_json(path: &Path, value: &Value) {
    write(path, &serde_json::to_string(value).unwrap());
}

fn jsonl(lines: &[Value]) -> String {
    lines
        .iter()
        .map(|line| serde_json::to_string(line).unwrap() + "\n")
        .collect()
}

/// A content address: any 32 bytes work, the reader never checks the hash.
fn blob_id(tag: u8, index: u8) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[0] = tag;
    id[31] = index;
    id
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn field(number: u32, value: &[u8], out: &mut Vec<u8>) {
    varint(u64::from(number << 3 | 2), out);
    varint(value.len() as u64, out);
    out.extend_from_slice(value);
}

/// A conversation root: the message IDs in field 2 inside field 1, next to an unrelated ID.
fn root_node(ids: &[[u8; 32]]) -> Vec<u8> {
    let mut list = Vec::new();
    for id in ids {
        field(2, id, &mut list);
    }
    let mut root = Vec::new();
    field(4, &blob_id(0xee, 0), &mut root);
    field(1, &list, &mut root);
    root
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let buffer = chunk.iter().enumerate().fold(0u32, |acc, (index, byte)| {
            acc | u32::from(*byte) << (16 - 8 * index)
        });
        for index in 0..=chunk.len() {
            out.push(ALPHABET[(buffer >> (18 - 6 * index) & 63) as usize] as char);
        }
    }
    while out.len() % 4 != 0 {
        out.push('=');
    }
    out
}

fn kv_table(connection: &Connection, table: &str) {
    connection
        .execute_batch(&format!(
            "create table {table} (key text unique on conflict replace, value blob)"
        ))
        .unwrap();
}

fn put(connection: &Connection, table: &str, key: &str, value: &[u8]) {
    connection
        .execute(
            &format!("insert into {table} (key, value) values (?1, ?2)"),
            params![key, value],
        )
        .unwrap();
}

fn put_json(connection: &Connection, table: &str, key: &str, value: &Value) {
    put(
        connection,
        table,
        key,
        serde_json::to_string(value).unwrap().as_bytes(),
    );
}

/// Messages of a TUI 2.x conversation, as AI-SDK JSON.
fn tui_messages() -> Vec<Value> {
    vec![
        json!({"role": "system", "content": "You are a synthetic coding agent. ".repeat(200)}),
        json!({"role": "user", "content": [{"type": "text", "text":
            "<user_info>OS: synthetic</user_info>\n<user_query>\n修复登录页面的 bug\n</user_query>"}]}),
        json!({"role": "assistant", "content": [
            {"type": "reasoning", "text": "Look at the login form first."},
            {"type": "tool-call", "toolCallId": "call_1", "toolName": "CallDynamicTool",
             "args": {"toolName": "read_file", "arguments": {"path": "src/login.ts"}}}],
            "providerOptions": {"cursor": {"modelName": "grok-4.7"}}}),
        json!({"role": "tool", "content": [{"type": "tool-result", "toolCallId": "call_1",
            "toolName": "CallDynamicTool", "result": "export function login() { return nul; }"}]}),
        json!({"role": "assistant", "content": [{"type": "text", "text": "已修复 synthetic typo。"}],
            "providerOptions": {"cursor": {"modelName": "grok-4.7"}}}),
    ]
}

fn write_tui(grok: &Path) {
    let directory = grok.join("agent-host/sessions").join(TUI);
    fs::create_dir_all(&directory).unwrap();
    let connection = Connection::open(directory.join("session.sqlite")).unwrap();
    kv_table(&connection, "cursorDiskKV");
    kv_table(&connection, "ItemTable");
    let messages = tui_messages();
    let ids: Vec<[u8; 32]> = (0..messages.len() as u8)
        .map(|index| blob_id(0x01, index))
        .collect();
    for (id, message) in ids.iter().zip(&messages).rev() {
        put_json(
            &connection,
            "cursorDiskKV",
            &format!("agentKv:blob:{}", hex(id)),
            message,
        );
    }
    let root_id = blob_id(0x01, 0xff);
    put(
        &connection,
        "cursorDiskKV",
        &format!("agentKv:blob:{}", hex(&root_id)),
        &root_node(&ids),
    );
    write_json(
        &directory.join("meta.json"),
        &json!({
            "sessionId": TUI,
            "title": "Synthetic login fix",
            "workspacePaths": [TUI_PROJECT],
            "createdAtMs": ms("2026-12-02T08:00:00Z"),
            "updatedAtMs": ms("2026-12-02T08:03:00Z"),
            "latestRootBlobIdHex": hex(&root_id),
        }),
    );
    write_json(
        &directory.join("usage.json"),
        &json!({"turns": [{
            "turnId": "turn-synthetic-1",
            "turnNumber": 1,
            "endedAt": "2026-12-02T08:02:30Z",
            "modelUsage": {"grok-4.7": {
                "inputTokens": 12_000, "cachedReadTokens": 10_000, "cacheCreationTokens": 0,
                "outputTokens": 800, "reasoningTokens": 300
            }}
        }]}),
    );
    write(&directory.join("grok-session-model"), "grok-4.7\n");
    // The TUI's own transcript copy of the same session.
    write(
        &grok
            .join("agent-host/projects/synthetic-grok-app/agent-transcripts")
            .join(TUI)
            .join(format!("{TUI}.jsonl")),
        &jsonl(&[
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>修复登录页面的 bug</user_query>"}]}}),
        ]),
    );
    write(
        &grok.join("sessions/%2Fsynthetic%2Fgrok-app/prompt_history.jsonl"),
        &jsonl(&[
            json!({"timestamp": "2026-12-02T08:01:00Z", "session_id": TUI, "prompt": "修复登录页面的 bug", "is_bash": false}),
            json!({"timestamp": "2026-12-02T08:05:00Z", "session_id": TUI, "prompt": "git status", "is_bash": true}),
        ]),
    );
}

fn write_cli(grok: &Path) {
    let cwd = grok.join("sessions/%2Fsynthetic%2Fcli-app");
    let main = cwd.join(CLI);
    write_json(
        &main.join("summary.json"),
        &json!({
            "info": {"id": CLI, "cwd": CLI_PROJECT},
            "generated_title": "Synthetic CLI session",
            "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T10:10:00Z",
            "current_model_id": "grok-code-fast-1",
            "head_branch": "main",
        }),
    );
    write(
        &main.join("chat_history.jsonl"),
        &jsonl(&[
            json!({"type": "system", "content": "Synthetic system prompt."}),
            json!({"type": "user", "content": [{"type": "text", "text": "Explain the synthetic build script"}], "prompt_index": 0}),
            json!({"type": "reasoning", "summary": [{"text": "Read the script."}]}),
            json!({"type": "assistant", "content": "", "model_id": "grok-code-fast-1",
                "tool_calls": [{"id": "tc_1", "function": {"name": "run_command", "arguments": "{\"command\":\"cat build.sh\"}"}}]}),
            json!({"type": "tool_result", "tool_call_id": "tc_1", "content": "echo synthetic"}),
            json!({"type": "user", "content": [{"type": "text", "text": "Tool output follows"}], "synthetic_reason": "tool_followup"}),
            json!({"type": "assistant", "content": "It prints a synthetic line.", "model_id": "grok-code-fast-1"}),
        ]),
    );
    let usage = json!({"turns": [{
        "turnNumber": 1,
        "endedAt": "2026-12-01T10:05:00Z",
        "inputTokens": 5_000, "outputTokens": 400,
        "modelUsage": {"grok-code-fast-1": {
            "inputTokens": 5_000, "cachedReadTokens": 3_000, "cacheCreationTokens": 0,
            "outputTokens": 400, "reasoningTokens": 100, "costUsdTicks": 1_234_500_000_i64
        }}
    }]});
    write_json(&main.join("usage.json"), &usage);

    // A sub-agent: its usage is already in the parent's ledger.
    let sub = cwd.join(CLI_SUB);
    write_json(
        &sub.join("summary.json"),
        &json!({
            "info": {"id": CLI_SUB, "cwd": CLI_PROJECT},
            "created_at": "2026-12-01T10:02:00Z",
            "updated_at": "2026-12-01T10:03:00Z",
            "parent_session_id": CLI,
            "session_kind": "subagent",
        }),
    );
    write(
        &sub.join("chat_history.jsonl"),
        &jsonl(&[
            json!({"type": "user", "content": [{"type": "text", "text": "Synthetic sub-agent task"}]}),
            json!({"type": "assistant", "content": "Synthetic sub-agent answer", "model_id": "grok-code-fast-1"}),
        ]),
    );
    write_json(&sub.join("usage.json"), &usage);
}

fn write_desktop(app: &Path) {
    let global = app.join("User/globalStorage");
    fs::create_dir_all(&global).unwrap();
    let connection = Connection::open(global.join("state.vscdb")).unwrap();
    kv_table(&connection, "cursorDiskKV");
    kv_table(&connection, "ItemTable");

    // An older session: bubbles in the order its headers list them, one sub-agent.
    let bubbles = [
        (
            "b1",
            json!({"type": 1, "text": "把 synthetic 表格改成分页", "createdAt": "2026-11-20T09:00:00Z",
            "contextWindowStatusAtCreation": {"tokensUsed": 9_000}}),
        ),
        (
            "b2",
            json!({"type": 2, "text": "", "createdAt": "2026-11-20T09:00:20Z",
            "modelInfo": {"modelName": "claude-4.6-sonnet-medium-thinking"},
            "thinking": {"text": "Find the table component."},
            "toolFormerData": {"name": "grep", "toolCallId": "t1", "modelCallId": "m1",
                "params": "{\"pattern\":\"SyntheticTable\"}", "result": "src/table.tsx:1"}}),
        ),
        (
            "b3",
            json!({"type": 2, "text": "分页已加上 synthetic pager。", "createdAt": "2026-11-20T09:01:00Z",
            "modelInfo": {"modelName": "claude-4.6-sonnet-medium-thinking"}}),
        ),
        (
            "orphan",
            json!({"type": 2, "text": "a stale copy that no header lists"}),
        ),
    ];
    for (id, bubble) in &bubbles {
        put_json(
            &connection,
            "cursorDiskKV",
            &format!("bubbleId:{DESK}:{id}"),
            bubble,
        );
    }
    put_json(
        &connection,
        "cursorDiskKV",
        &format!("composerData:{DESK}"),
        &json!({
            "_v": 14,
            "composerId": DESK,
            "name": "Synthetic pager",
            "createdAt": ms("2026-11-20T09:00:00Z"),
            "lastUpdatedAt": ms("2026-11-20T09:01:00Z"),
            "fullConversationHeadersOnly": [{"bubbleId": "b1", "type": 1}, {"bubbleId": "b2", "type": 2}, {"bubbleId": "b3", "type": 2}],
            "subagentComposerIds": [DESK_SUB],
            "modelConfig": {"modelName": "claude-4.6-sonnet-medium-thinking"},
            "promptTokenBreakdown": {"categories": [
                {"id": "systemPrompt", "label": "System prompt", "estimatedTokens": 8_000, "characterCount": 32_000},
                {"id": "messages", "label": "Messages", "estimatedTokens": 1_000, "characterCount": 4_000}
            ]},
        }),
    );
    put_json(
        &connection,
        "cursorDiskKV",
        &format!("bubbleId:{DESK_SUB}:s1"),
        &json!({"type": 1, "text": "Synthetic explore task", "createdAt": "2026-11-20T09:00:30Z"}),
    );
    put_json(
        &connection,
        "cursorDiskKV",
        &format!("bubbleId:{DESK_SUB}:s2"),
        &json!({"type": 2, "text": "Synthetic explore result", "createdAt": "2026-11-20T09:00:40Z",
            "modelInfo": {"modelName": "claude-4.6-sonnet-medium-thinking"}}),
    );
    put_json(
        &connection,
        "cursorDiskKV",
        &format!("composerData:{DESK_SUB}"),
        &json!({
            "_v": 14,
            "composerId": DESK_SUB,
            "createdAt": ms("2026-11-20T09:00:30Z"),
            "lastUpdatedAt": ms("2026-11-20T09:00:40Z"),
            "fullConversationHeadersOnly": [{"bubbleId": "s1", "type": 1}, {"bubbleId": "s2", "type": 2}],
            "subagentInfo": {"parentComposerId": DESK, "subagentTypeName": "explore"},
        }),
    );

    // A newer session: only a conversation state pointing into the shared blob table.
    let messages = [
        json!({"role": "user", "content": [{"type": "text", "text":
            "<timestamp>Thursday, Nov 26, 2026, 2:30 PM (UTC+0)</timestamp>\n<user_query>synthetic dark mode toggle</user_query>"}]}),
        json!({"role": "assistant", "content": [{"type": "text", "text": "Added the synthetic toggle."}],
            "providerOptions": {"cursor": {"modelName": "default"}}}),
    ];
    let ids: Vec<[u8; 32]> = (0..messages.len() as u8)
        .map(|index| blob_id(0x02, index))
        .collect();
    for (id, message) in ids.iter().zip(&messages) {
        put_json(
            &connection,
            "cursorDiskKV",
            &format!("agentKv:blob:{}", hex(id)),
            message,
        );
    }
    put_json(
        &connection,
        "cursorDiskKV",
        &format!("composerData:{DESK_NEW}"),
        &json!({
            "_v": 18,
            "composerId": DESK_NEW,
            "createdAt": ms("2026-11-26T14:30:00Z"),
            "lastUpdatedAt": ms("2026-11-26T14:31:00Z"),
            "conversationState": format!("~{}", base64(&root_node(&ids))),
            "modelConfig": {"modelName": "default"},
        }),
    );
    // A draft that never got a message.
    put_json(
        &connection,
        "cursorDiskKV",
        "composerData:ffffffff-0000-4000-8000-00000000000f",
        &json!({"_v": 18, "composerId": "draft", "conversationState": ""}),
    );

    // The window both sessions were started in.
    let workspace = app.join("User/workspaceStorage/synthetic-workspace");
    write_json(
        &workspace.join("workspace.json"),
        &json!({"folder": "file:///synthetic/desk-app"}),
    );
    let workspace_db = Connection::open(workspace.join("state.vscdb")).unwrap();
    kv_table(&workspace_db, "ItemTable");
    put_json(
        &workspace_db,
        "ItemTable",
        "composer.composerData",
        &json!({"allComposers": [{"composerId": DESK}, {"composerId": DESK_NEW}]}),
    );
}

fn write_cursor(cursor: &Path) {
    // Old Cursor CLI: metadata as hex JSON, blobs by ID.
    let chat = cursor
        .join("chats")
        .join(grok_parser::cursor_cli_hash(TUI_PROJECT))
        .join(CURSOR_CLI);
    fs::create_dir_all(&chat).unwrap();
    let connection = Connection::open(chat.join("store.db")).unwrap();
    connection
        .execute_batch(
            "create table meta (key text primary key, value text);
             create table blobs (id text primary key, data blob);",
        )
        .unwrap();
    let messages = [
        json!({"role": "user", "content": [{"type": "text", "text": "<user_query>synthetic cursor cli question</user_query>"}]}),
        json!({"role": "assistant", "content": [{"type": "text", "text": "Synthetic cursor cli answer."}],
            "providerOptions": {"cursor": {"modelName": "gpt-5.2"}}}),
    ];
    let ids: Vec<[u8; 32]> = (0..messages.len() as u8)
        .map(|index| blob_id(0x03, index))
        .collect();
    for (id, message) in ids.iter().zip(&messages) {
        connection
            .execute(
                "insert into blobs (id, data) values (?1, ?2)",
                params![hex(id), serde_json::to_vec(message).unwrap()],
            )
            .unwrap();
    }
    let root_id = blob_id(0x03, 0xff);
    connection
        .execute(
            "insert into blobs (id, data) values (?1, ?2)",
            params![hex(&root_id), root_node(&ids)],
        )
        .unwrap();
    let meta = json!({
        "agentId": CURSOR_CLI,
        "latestRootBlobId": hex(&root_id),
        "name": "Synthetic cursor cli",
        "createdAt": ms("2026-10-01T12:00:00Z"),
        "lastUsedModel": "gpt-5.2",
    });
    connection
        .execute(
            "insert into meta (key, value) values ('0', ?1)",
            params![hex(serde_json::to_string(&meta).unwrap().as_bytes())],
        )
        .unwrap();

    let transcripts = cursor.join("projects/synthetic-desk-app/agent-transcripts");
    // A copy of a desktop session: the database wins.
    write(
        &transcripts.join(DESK).join(format!("{DESK}.jsonl")),
        &jsonl(&[
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>把 synthetic 表格改成分页</user_query>"}]}}),
        ]),
    );
    // A session no database holds.
    write(
        &transcripts
            .join(TRANSCRIPT_ONLY)
            .join(format!("{TRANSCRIPT_ONLY}.jsonl")),
        &jsonl(&[
            json!({"role": "user", "message": {"content": [{"type": "text", "text":
                "<timestamp>2026-11-10T07:00:00Z</timestamp>\n<user_query>synthetic transcript only prompt</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [
                {"type": "text", "text": "Synthetic transcript reply."},
                {"type": "tool_use", "name": "Shell", "input": {"command": "ls"}}]}}),
        ]),
    );
}

impl Tree {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "grok-index-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let grok = root.join("grok");
        let cursor = root.join("cursor");
        let app = root.join("cursor-app");
        write_tui(&grok);
        write_cli(&grok);
        write_desktop(&app);
        write_cursor(&cursor);
        let missing = root.join("missing");
        let paths = DataPaths {
            claude: ClaudeDataPaths {
                root: missing.clone(),
                history: missing.join("history.jsonl"),
                projects: missing.join("projects"),
                sessions: missing.join("sessions"),
            },
            codex: CodexDataPaths {
                root: missing.clone(),
                history: missing.join("codex-history.jsonl"),
                sessions: missing.join("codex-sessions"),
                archived_sessions: missing.join("codex-archived"),
            },
            gemini: GeminiDataPaths::under(missing.join("gemini")),
            grok: GrokDataPaths::under(grok, vec![cursor], app),
        };
        Self { root, paths }
    }
}

fn session<'a>(index: &'a indexer::AppIndex, id: &str) -> &'a SessionSummary {
    index
        .sessions
        .iter()
        .find(|session| session.session_id == id)
        .unwrap_or_else(|| panic!("session {id} missing"))
}

#[test]
fn every_store_becomes_one_session_with_its_project() {
    let tree = Tree::new();
    let index = indexer::load_or_build(&tree.paths, None);
    let mut ids: Vec<&str> = index
        .sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .collect();
    ids.sort();
    // Sub-agents fold into their parents; transcripts of stored sessions are dropped.
    assert_eq!(
        ids,
        vec![TUI, CLI, DESK, DESK_NEW, CURSOR_CLI, TRANSCRIPT_ONLY]
    );
    let expect = [
        (TUI, "grok-tui", TUI_PROJECT),
        (CLI, "grok-cli", CLI_PROJECT),
        (DESK, "grok-desktop", DESK_PROJECT),
        (DESK_NEW, "grok-desktop", DESK_PROJECT),
        (CURSOR_CLI, "cursor-cli", TUI_PROJECT),
        (TRANSCRIPT_ONLY, "grok-desktop", DESK_PROJECT),
    ];
    for (id, source, project) in expect {
        let session = session(&index, id);
        assert_eq!(session.agent, Agent::Grok);
        assert_eq!(session.source.as_deref(), Some(source), "{id}");
        assert_eq!(session.project, project, "{id}");
    }
    assert_eq!(session(&index, CLI).git_branch.as_deref(), Some("main"));
    assert_eq!(session(&index, TUI).title, "修复登录页面的 bug");
    assert_eq!(
        session(&index, DESK_NEW).started_at,
        ms("2026-11-26T14:30:00Z")
    );
    assert_eq!(
        session(&index, TRANSCRIPT_ONLY).started_at,
        ms("2026-11-10T07:00:00Z")
    );
    assert_eq!(index.stats_for(AgentFilter::Grok).total_sessions, 6);
    assert_eq!(index.stats_for(AgentFilter::Claude).total_sessions, 0);
    assert!(index
        .projects_for(AgentFilter::Grok)
        .iter()
        .any(|project| project.path == DESK_PROJECT && project.agents == vec![Agent::Grok]));
    // One prompt history and eight files: three session directories, the desktop database
    // once for its three sessions, the Cursor CLI store and three transcripts.
    assert_eq!(index.source_files, 9);
}

#[test]
fn prompt_history_merges_with_the_conversation() {
    let tree = Tree::new();
    let index = indexer::load_or_build(&tree.paths, None);
    let prompts: Vec<_> = index
        .prompts
        .iter()
        .filter(|prompt| prompt.agent == Agent::Grok)
        .collect();
    let login = prompts
        .iter()
        .find(|prompt| prompt.text == "修复登录页面的 bug")
        .unwrap();
    assert_eq!(login.origin, PromptOrigin::Both);
    assert_eq!(login.project, TUI_PROJECT);
    assert_eq!(login.timestamp, ms("2026-12-02T08:01:00Z"));
    assert!(login.has_conversation);
    // Shell commands, tool follow-ups and sub-agent tasks are not prompts.
    for text in [
        "git status",
        "Tool output follows",
        "Synthetic sub-agent task",
        "Synthetic explore task",
    ] {
        assert!(prompts.iter().all(|prompt| prompt.text != text), "{text}");
    }
    assert!(prompts
        .iter()
        .any(|prompt| prompt.text == "synthetic dark mode toggle"
            && prompt.timestamp == ms("2026-11-26T14:30:00Z")));
}

#[test]
fn recorded_usage_is_kept_and_the_rest_is_estimated() {
    let tree = Tree::new();
    let index = indexer::load_or_build(&tree.paths, None);

    let tui = &session(&index, TUI).usage;
    assert_eq!(tui.uncached_input, 2_000);
    assert_eq!(tui.cache_read, 10_000);
    assert_eq!(tui.output, 800);
    assert_eq!(tui.reasoning_output, 300);
    assert_eq!(tui.estimated_tokens, 0);
    assert_eq!(tui.unknown_model_tokens, 0);
    // grok-4.7: $2 input, $0.5 cache read, $6 output per million.
    assert!((tui.est_cost_usd - (2_000.0 * 2.0 + 10_000.0 * 0.5 + 800.0 * 6.0) / 1e6).abs() < 1e-9);

    // The recorded amount, even for a model the price list does not carry; the sub-agent's
    // copy of the ledger is not counted again.
    let cli = &session(&index, CLI).usage;
    assert!((cli.est_cost_usd - 0.12345).abs() < 1e-9);
    assert_eq!(cli.unknown_model_tokens, 0);
    assert_eq!(cli.assistant_messages, 1);
    assert_eq!(cli.total_tokens_including_cache, 5_400);

    let desk = &session(&index, DESK).usage;
    assert!(desk.total_tokens_including_cache > 0);
    assert_eq!(desk.estimated_tokens, desk.total_tokens_including_cache);
    assert_eq!(desk.approx_price_tokens, 0);
    assert_eq!(desk.unknown_model_tokens, 0);
    // Two calls of its own (the grouped tool call, the reply) and the sub-agent's one.
    assert_eq!(desk.assistant_messages, 3);
    // The first call starts from the recorded context.
    assert!(desk.cache_creation + desk.uncached_input + desk.cache_read >= 9_000);

    // No breakdown of its own: the desktop median overhead is added; Auto is priced as
    // Composer 2.5, approximately.
    let new = &session(&index, DESK_NEW).usage;
    assert_eq!(new.estimated_tokens, new.total_tokens_including_cache);
    assert_eq!(new.approx_price_tokens, new.total_tokens_including_cache);
    assert!(new.uncached_input >= 8_000, "{}", new.uncached_input);
    assert!(new.est_cost_usd > 0.0);

    // Older models stay unpriced.
    let old = &session(&index, CURSOR_CLI).usage;
    assert_eq!(old.unknown_model_tokens, old.total_tokens_including_cache);

    let stats = &index.stats_for(AgentFilter::Grok).usage;
    assert!(
        stats.estimated_tokens > 0 && stats.estimated_tokens < stats.total_tokens_including_cache
    );
    assert_eq!(stats.approx_price_tokens, new.total_tokens_including_cache);
    let auto = stats
        .by_model
        .iter()
        .find(|row| row.model == "default")
        .unwrap();
    assert!(auto.estimated && auto.approx_price);
    let recorded = stats
        .by_model
        .iter()
        .find(|row| row.model == "grok-4.7")
        .unwrap();
    assert!(!recorded.estimated && !recorded.approx_price);
}

#[test]
fn details_show_the_conversation_in_order() {
    let tree = Tree::new();
    let index = indexer::load_or_build(&tree.paths, None);
    let path = PathBuf::from(&index.session_files[&(Agent::Grok, TUI.to_string())]);
    let detail = grok_parser::parse_detail_with_limit(&path, Some(10_000)).unwrap();
    let summary: Vec<String> = detail
        .messages
        .iter()
        .map(|message| {
            let blocks: Vec<String> = message
                .blocks
                .iter()
                .map(|block| match &block.tool_name {
                    Some(name) => format!("{}:{name}", block.kind),
                    None => block.kind.clone(),
                })
                .collect();
            format!("{} {}", message.role, blocks.join(","))
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "user text",
            "assistant thinking,tool_use:read_file",
            "assistant tool_result:read_file",
            "assistant text",
        ]
    );
    assert_eq!(
        detail.messages[0].blocks[0].text.as_deref(),
        Some("修复登录页面的 bug")
    );
    assert_eq!(detail.messages[0].timestamp, ms("2026-12-02T08:01:00Z"));
    assert_eq!(detail.messages[3].timestamp, ms("2026-12-02T08:02:30Z"));
    // The turn's recorded usage sits on its last assistant message.
    let usage = detail.messages[3].usage.as_ref().unwrap();
    assert_eq!(usage.usage.cache_read, 10_000);
    assert!(!usage.estimated);

    let desk_path = PathBuf::from(&index.session_files[&(Agent::Grok, DESK.to_string())]);
    let mut desk = grok_parser::parse_detail_with_limit(&desk_path, Some(10_000)).unwrap();
    assert!(desk.messages.iter().all(|message| message
        .blocks
        .iter()
        .all(|block| block.text.as_deref() != Some("a stale copy that no header lists"))));
    usage_detail::attach_usage_breakdown(&mut desk, &index.session_calls(Agent::Grok, DESK));
    let breakdown = &desk.usage_breakdown;
    assert_eq!(breakdown.calls.len(), 3);
    assert!(breakdown
        .calls
        .iter()
        .all(|call| call.estimated && !call.approx_price));
    assert_eq!(
        breakdown.calls.iter().filter(|call| call.subagent).count(),
        1
    );
    assert_eq!(breakdown.unattributed_calls, 0);
    let tokens: u64 = breakdown
        .calls
        .iter()
        .map(|call| call.usage.total_tokens_including_cache())
        .sum();
    assert_eq!(
        tokens,
        session(&index, DESK).usage.total_tokens_including_cache
    );

    let cli_path = PathBuf::from(&index.session_files[&(Agent::Grok, CLI.to_string())]);
    let mut cli = grok_parser::parse_detail_with_limit(&cli_path, Some(10_000)).unwrap();
    usage_detail::attach_usage_breakdown(&mut cli, &index.session_calls(Agent::Grok, CLI));
    assert!((cli.usage_breakdown.calls[0].est_cost_usd.unwrap() - 0.12345).abs() < 1e-9);
}

#[test]
fn content_search_reads_the_databases() {
    let tree = Tree::new();
    let index = indexer::load_or_build(&tree.paths, None);
    for (query, id) in [
        ("synthetic pager", DESK),
        ("synthetic typo", TUI),
        ("SyntheticTable", DESK),
        ("synthetic toggle", DESK_NEW),
        ("cursor cli answer", CURSOR_CLI),
    ] {
        let response = content_search::search_index(&index, query, AgentFilter::Grok, None, None);
        assert!(
            response.hits.iter().any(|hit| hit.session_id == id),
            "{query}"
        );
    }
}

#[test]
fn unchanged_sessions_come_from_the_cache_and_one_changed_desktop_session_reparses() {
    let tree = Tree::new();
    let cache = tree.root.join("app-data/index_cache.json");
    let first = indexer::load_or_build(&tree.paths, Some(&cache));
    assert!(!first.from_cache);
    let second = indexer::load_or_build(&tree.paths, Some(&cache));
    assert!(second.from_cache);
    assert_eq!(second.reparsed_files, 0);
    assert_eq!(second.sessions.len(), first.sessions.len());
    assert_eq!(
        session(&second, DESK).usage.total_tokens_including_cache,
        session(&first, DESK).usage.total_tokens_including_cache
    );

    let db = tree.paths.grok.desktop_db();
    let connection = Connection::open(&db).unwrap();
    put_json(
        &connection,
        "cursorDiskKV",
        &format!("bubbleId:{DESK_NEW}:late"),
        &json!({"type": 1, "text": "unused"}),
    );
    let key = format!("composerData:{DESK}");
    let value: Vec<u8> = connection
        .query_row(
            "select value from cursorDiskKV where key = ?1",
            [&key],
            |row| row.get(0),
        )
        .unwrap();
    let mut data: Value = serde_json::from_slice(&value).unwrap();
    data["name"] = json!("Synthetic pager, renamed");
    put_json(&connection, "cursorDiskKV", &key, &data);
    drop(connection);

    let third = indexer::load_or_build(&tree.paths, Some(&cache));
    assert_eq!(third.reparsed_files, 1);
}
