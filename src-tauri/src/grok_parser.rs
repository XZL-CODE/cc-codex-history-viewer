//! Grok Build（原 Cursor）会话。来源与存储：
//!
//! - Grok Build TUI 2.x（`grok`，以及切换后的 `agent`、`cursor-agent`）：
//!   `~/.grok/agent-host/sessions/<会话 id>/`，`meta.json`、`usage.json` 与 `session.sqlite`。
//! - Grok CLI 1.x：`~/.grok/sessions/<工作目录>/<会话 id>/`，`summary.json`、
//!   `chat_history.jsonl` 与 `usage.json`（带金额）。
//! - 桌面应用：`<应用数据>/Cursor/User/globalStorage/state.vscdb`，每个会话一行
//!   `composerData:<id>`，消息是 `bubbleId:<会话>:<消息>`，或新会话 `conversationState` 指向的
//!   blob。索引里每个会话的路径写作 `state.vscdb#<会话 id>`。
//! - 旧版 Cursor CLI：`~/.cursor/chats/<工作目录的 md5>/<会话 id>/store.db`。
//! - 转录：`~/.cursor/projects/<slug>/agent-transcripts/` 与
//!   `~/.grok/agent-host/projects/<slug>/agent-transcripts/`，只在数据库里没有该会话时使用。
//!
//! 各存储先转成同一种消息序列，再生成索引结果与详情。只有 2.x 与 1.x 记录用量；其余会话的
//! 用量按 [`crate::grok_usage`] 估算。

use crate::antigravity_parser;
use crate::codex_parser::nonempty_string;
use crate::grok_store::{self, BlobStore};
use crate::grok_usage::{self, Step, TokenScale};
use crate::models::{
    Agent, ChatMessage, ContentBlock, ConversationDetail, MessageUsage, NormalizedUsage,
    SessionUsage, UsageBreakdown,
};
use crate::parser::{
    self, clip_to, BlockLimit, ConvFileResult, RawPrompt, SubagentInfo, UsageEntry,
    DISPLAY_BLOCK_LIMIT,
};
use crate::pricing;
use crate::state::GrokDataPaths;
use chrono::{Local, NaiveDateTime, TimeZone};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const SOURCE_TUI: &str = "grok-tui";
pub const SOURCE_CLI: &str = "grok-cli";
pub const SOURCE_DESKTOP: &str = "grok-desktop";
pub const SOURCE_CURSOR_CLI: &str = "cursor-cli";

/// Separates the desktop database path from the session ID in an index path.
const DESKTOP_SEPARATOR: char = '#';
const DESKTOP_DB: &str = "state.vscdb";
const TRANSCRIPTS_DIR: &str = "agent-transcripts";
/// Tags the agent wraps around injected context in a user message. Blocks named with an
/// underscore are treated the same way.
const CONTEXT_TAGS: &[&str] = &[
    "timestamp",
    "rules",
    "system-reminder",
    "system_reminder",
    "attached_files",
    "user_info",
    "git_status",
    "image_files",
];

// ----------------------------- Files -----------------------------

/// One session file to index, with a signature when the file's own metadata does not tell
/// whether the session changed (session directories, desktop sessions).
pub struct GrokFile {
    pub path: PathBuf,
    /// `(signature, size)` standing in for `(mtime, size)`.
    pub signature: Option<(u64, u64)>,
}

/// Every session of the source. Desktop sessions are listed one by one from the database.
pub fn collect_files(paths: &GrokDataPaths) -> Vec<GrokFile> {
    let mut files = Vec::new();
    for directory in subdirectories(&paths.tui_sessions) {
        if directory.join("meta.json").is_file() {
            let signature = directory_signature(
                &directory,
                &[
                    "meta.json",
                    "usage.json",
                    "session.sqlite",
                    "session.sqlite-wal",
                ],
            );
            files.push(GrokFile {
                path: directory,
                signature: Some(signature),
            });
        }
    }
    for cwd in subdirectories(&paths.cli_sessions) {
        for directory in subdirectories(&cwd) {
            if directory.join("summary.json").is_file()
                || directory.join("chat_history.jsonl").is_file()
            {
                let signature = directory_signature(
                    &directory,
                    &["summary.json", "chat_history.jsonl", "usage.json"],
                );
                files.push(GrokFile {
                    path: directory,
                    signature: Some(signature),
                });
            }
        }
    }
    for root in &paths.cursor_roots {
        for cwd in subdirectories(&root.join("chats")) {
            for chat in subdirectories(&cwd) {
                let store = chat.join("store.db");
                if store.is_file() {
                    let signature = directory_signature(&chat, &["store.db", "store.db-wal"]);
                    files.push(GrokFile {
                        path: store,
                        signature: Some(signature),
                    });
                }
            }
        }
        collect_transcripts(&root.join("projects"), &mut files);
    }
    collect_transcripts(&paths.tui_projects, &mut files);
    collect_desktop(&paths.desktop_db(), &mut files);
    files
}

fn subdirectories(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    out.sort();
    out
}

/// Latest mtime and total size of a session directory's files.
fn directory_signature(directory: &Path, names: &[&str]) -> (u64, u64) {
    let mut latest = 0u64;
    let mut size = 0u64;
    for name in names {
        if let Ok(metadata) = fs::metadata(directory.join(name)) {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos().min(u128::from(u64::MAX)) as u64)
                .unwrap_or(0);
            latest = latest.max(modified);
            size = size.saturating_add(metadata.len());
        }
    }
    (latest, size)
}

/// `projects/<slug>/agent-transcripts/<id>/<id>.jsonl`, `…/<id>/subagents/<sub>.jsonl`, and
/// the older flat `…/agent-transcripts/<id>.jsonl`.
fn collect_transcripts(projects: &Path, files: &mut Vec<GrokFile>) {
    for project in subdirectories(projects) {
        let transcripts = project.join(TRANSCRIPTS_DIR);
        if !transcripts.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&transcripts)
            .max_depth(3)
            .into_iter()
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(GrokFile {
                    path: path.to_path_buf(),
                    signature: None,
                });
            }
        }
    }
}

/// One entry per desktop session that has messages. The signature is a hash of its
/// `composerData` row, which changes whenever messages are added.
fn collect_desktop(db: &Path, files: &mut Vec<GrokFile>) {
    let Some(connection) = grok_store::open_readonly(db) else {
        return;
    };
    let Ok(mut statement) = connection.prepare(
        "select key, value from cursorDiskKV where key >= 'composerData:' \
         and key < 'composerData;'",
    ) else {
        return;
    };
    let Ok(rows) = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            grok_store::value_bytes(row.get_ref(1)?),
        ))
    }) else {
        return;
    };
    for (key, value) in rows.filter_map(Result::ok) {
        let Some(value) = value else {
            continue;
        };
        let Some(id) = key
            .strip_prefix("composerData:")
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !has_desktop_messages(&value) {
            continue;
        }
        files.push(GrokFile {
            path: desktop_path(db, id),
            signature: Some((byte_hash(&value), value.len() as u64)),
        });
    }
}

/// A cheap check, without parsing, that a `composerData` row lists any message.
fn has_desktop_messages(value: &[u8]) -> bool {
    let contains = |needle: &[u8]| value.windows(needle.len()).any(|window| window == needle);
    contains(b"\"fullConversationHeadersOnly\":[{")
        || contains(b"\"headerLog\":{")
        || contains(b"\"conversation\":[{")
        || (contains(b"\"conversationState\":\"") && !contains(b"\"conversationState\":\"\""))
}

fn byte_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn desktop_path(db: &Path, id: &str) -> PathBuf {
    let mut raw = db.as_os_str().to_os_string();
    raw.push(format!("{DESKTOP_SEPARATOR}{id}"));
    PathBuf::from(raw)
}

/// `…/state.vscdb#<id>` → (database, session ID).
pub fn desktop_session(path: &Path) -> Option<(PathBuf, String)> {
    let raw = path.to_string_lossy();
    let (db, id) = raw.rsplit_once(DESKTOP_SEPARATOR)?;
    let db = PathBuf::from(db);
    (db.file_name().is_some_and(|name| name == DESKTOP_DB) && !id.is_empty())
        .then(|| (db, id.to_string()))
}

/// The file a session lives in, for revealing it: the desktop database for a desktop session.
pub fn file_on_disk(path: &Path) -> PathBuf {
    desktop_session(path).map_or_else(|| path.to_path_buf(), |(db, _)| db)
}

/// Desktop session ID → the folder of the window it was started in, from each workspace's
/// `workspace.json` and the session list in its own `state.vscdb`.
pub fn desktop_workspaces(paths: &GrokDataPaths) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for workspace in subdirectories(&paths.desktop_workspaces()) {
        let Some(folder) = read_json(&workspace.join("workspace.json"))
            .and_then(|value| nonempty_string(value.get("folder")))
            .map(|uri| antigravity_parser::workspace_path(&uri))
        else {
            continue;
        };
        let Some(connection) = grok_store::open_readonly(&workspace.join(DESKTOP_DB)) else {
            continue;
        };
        let Some(data) = grok_store::kv_json(&connection, "ItemTable", "composer.composerData")
        else {
            continue;
        };
        for composer in data
            .get("allComposers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = nonempty_string(composer.get("composerId")) {
                out.entry(id).or_insert_with(|| folder.clone());
            }
        }
    }
    out
}

/// True for an agent transcript, which only fills in sessions no database holds.
pub fn is_transcript(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jsonl")
        && path
            .components()
            .any(|component| component.as_os_str() == TRANSCRIPTS_DIR)
}

/// The `<slug>` of `projects/<slug>/agent-transcripts/…`.
pub fn transcript_project_slug(path: &Path) -> Option<String> {
    let components: Vec<_> = path.components().map(|c| c.as_os_str()).collect();
    let position = components.iter().position(|c| *c == TRANSCRIPTS_DIR)?;
    position
        .checked_sub(1)
        .map(|index| components[index].to_string_lossy().to_string())
}

/// The `<md5>` directory of an old Cursor CLI `chats/<md5>/<id>/store.db`.
pub fn cursor_cli_project_hash(path: &Path) -> Option<String> {
    if path.file_name()? != "store.db" {
        return None;
    }
    Some(
        path.parent()?
            .parent()?
            .file_name()?
            .to_string_lossy()
            .to_string(),
    )
}

/// MD5 of a working directory, as the old Cursor CLI names its chat directories.
pub fn cursor_cli_hash(project: &str) -> String {
    use md5::{Digest, Md5};
    grok_store::hex(&Md5::digest(project.as_bytes()))
}

/// Directory slugs compare equal when their alphanumeric runs match: `Users-me-My-Project`
/// for `/Users/me/My Project`.
pub fn slug_key(text: &str) -> String {
    let mut out = String::new();
    for character in text.chars() {
        if character.is_alphanumeric() {
            out.extend(character.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

// ----------------------------- Prompt history -----------------------------

/// Every `sessions/<cwd>/prompt_history.jsonl`; TUI 2.x keeps writing them.
pub fn history_files(paths: &GrokDataPaths) -> Vec<PathBuf> {
    subdirectories(&paths.cli_sessions)
        .into_iter()
        .map(|directory| directory.join("prompt_history.jsonl"))
        .filter(|path| path.is_file())
        .collect()
}

/// One `prompt_history.jsonl`: `{timestamp, session_id, prompt, is_bash}` per line. Shell
/// commands run with `!` are not prompts and are skipped.
pub fn parse_history(path: &Path) -> Vec<RawPrompt> {
    let project = path.parent().map(cwd_of_directory).unwrap_or_default();
    let mut prompts = Vec::new();
    let _ = parser::for_each_jsonl_line(path, |_, line| {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if value.get("is_bash").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let Some(text) = nonempty_string(value.get("prompt")) else {
            return;
        };
        let Some(timestamp) = time_of(value.get("timestamp")) else {
            return;
        };
        prompts.push(RawPrompt {
            agent: Agent::Grok,
            text,
            project: project.clone(),
            timestamp,
            session_id: nonempty_string(value.get("session_id")),
            git_branch: None,
            pasted_count: 0,
            from_history: true,
        });
    });
    prompts
}

/// A `sessions/<cwd>` directory's working directory: its `.cwd` file, else the URL-decoded
/// name. Empty when the name is a hash.
fn cwd_of_directory(directory: &Path) -> String {
    if let Ok(text) = fs::read_to_string(directory.join(".cwd")) {
        let text = text.trim();
        if !text.is_empty() {
            return text.to_string();
        }
    }
    let name = directory
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let decoded = percent_decode(&name);
    if decoded.contains('/') || decoded.contains('\\') {
        decoded
    } else {
        String::new()
    }
}

fn percent_decode(text: &str) -> String {
    let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// RFC 3339 text, or epoch seconds / milliseconds.
fn time_of(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::String(text) => parser::iso_to_ms(text),
        Value::Number(number) => {
            let raw = number.as_f64()?;
            Some(if raw < 1e11 {
                (raw * 1000.0) as i64
            } else {
                raw as i64
            })
        }
        _ => None,
    }
}

/// Prompt times of one session from every prompt history, in order.
fn session_prompt_times(grok_root: &Path, session_id: &str) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    for directory in subdirectories(&grok_root.join("sessions")) {
        let path = directory.join("prompt_history.jsonl");
        let _ = parser::for_each_jsonl_line(&path, |_, line| {
            if !line.contains(session_id) {
                return;
            }
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                return;
            };
            if value.get("session_id").and_then(Value::as_str) != Some(session_id) {
                return;
            }
            if let (Some(time), Some(text)) = (
                time_of(value.get("timestamp")),
                nonempty_string(value.get("prompt")),
            ) {
                out.push((time, text));
            }
        });
    }
    out.sort_by_key(|(time, _)| *time);
    out
}

// ----------------------------- Messages -----------------------------

#[derive(Debug, Clone)]
enum Part {
    Text(String),
    Thinking(String),
    ToolCall {
        id: Option<String>,
        name: String,
        input: Value,
    },
}

#[derive(Debug, Clone)]
enum Item {
    User {
        uuid: Option<String>,
        text: String,
        timestamp: i64,
        /// Recorded context size when the message was created.
        context: Option<u64>,
        images: usize,
    },
    /// Injected context: counted in estimates, not shown.
    Context { text: String },
    Assistant {
        uuid: Option<String>,
        timestamp: i64,
        model: Option<String>,
        effort: Option<String>,
        group: Option<String>,
        parts: Vec<Part>,
    },
    ToolResult {
        uuid: Option<String>,
        timestamp: i64,
        tool_call_id: Option<String>,
        tool_name: Option<String>,
        text: String,
    },
}

impl Item {
    fn timestamp(&self) -> i64 {
        match self {
            Self::User { timestamp, .. }
            | Self::Assistant { timestamp, .. }
            | Self::ToolResult { timestamp, .. } => *timestamp,
            Self::Context { .. } => 0,
        }
    }

    fn set_timestamp(&mut self, value: i64) {
        match self {
            Self::User { timestamp, .. }
            | Self::Assistant { timestamp, .. }
            | Self::ToolResult { timestamp, .. } => *timestamp = value,
            Self::Context { .. } => {}
        }
    }
}

/// One recorded usage row: a turn's usage for one model.
#[derive(Debug, Clone)]
struct RecordedUsage {
    key: String,
    /// 1-based turn number, matching the n-th user prompt.
    turn: usize,
    timestamp: i64,
    model: String,
    usage: NormalizedUsage,
    cost: Option<f64>,
}

/// A session of any store, normalized.
struct Session {
    id: String,
    path: PathBuf,
    source: &'static str,
    project: Option<String>,
    title: Option<String>,
    git_branch: Option<String>,
    started_at: i64,
    ended_at: i64,
    model: Option<String>,
    effort: Option<String>,
    is_subagent: bool,
    parent_session_id: Option<String>,
    subagent_kind: Option<String>,
    child_session_ids: Vec<String>,
    items: Vec<Item>,
    /// `None`: estimate. `Some`: the session records its usage (possibly none).
    recorded: Option<Vec<RecordedUsage>>,
    /// Fixed prompt overhead the session recorded.
    overhead: Option<u64>,
    scale: TokenScale,
}

impl Session {
    fn new(id: String, path: &Path, source: &'static str) -> Self {
        Self {
            id,
            path: path.to_path_buf(),
            source,
            project: None,
            title: None,
            git_branch: None,
            started_at: 0,
            ended_at: 0,
            model: None,
            effort: None,
            is_subagent: false,
            parent_session_id: None,
            subagent_kind: None,
            child_session_ids: Vec::new(),
            items: Vec::new(),
            recorded: None,
            overhead: None,
            scale: TokenScale::default(),
        }
    }
}

/// The prompt a user message carries: the `<user_query>` block when there is one, else the
/// text without injected context blocks. `None` when nothing typed remains.
fn user_prompt_text(raw: &str) -> Option<String> {
    if let Some(inner) = between(raw, "<user_query>", "</user_query>") {
        let inner = inner.trim();
        return (!inner.is_empty()).then(|| inner.to_string());
    }
    let stripped = strip_context_blocks(raw);
    let text = stripped.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

/// Remove `<tag …>…</tag>` blocks whose tag is a known context tag or contains `_`.
fn strip_context_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let is_context = !name.is_empty()
            && after[name.len()..].starts_with(['>', ' ', '\n'])
            && (CONTEXT_TAGS.contains(&name.as_str()) || name.contains('_'));
        let close = format!("</{name}>");
        match (is_context, after.find(&close)) {
            (true, Some(end)) => {
                out.push_str(&rest[..open]);
                rest = &after[end + close.len()..];
            }
            _ => {
                out.push_str(&rest[..open + 1]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The `<timestamp>` an agent injects into a user message, when it parses.
fn injected_time(raw: &str) -> Option<i64> {
    let inner = between(raw, "<timestamp>", "</timestamp>")?.trim();
    if let Some(time) = parser::iso_to_ms(inner) {
        return Some(time);
    }
    // `Wednesday, Dec 3, 2026, 10:41 AM (UTC+8)`
    let (text, offset) = match inner.rsplit_once('(') {
        Some((text, zone)) => (text.trim().trim_end_matches(','), utc_offset(zone)),
        None => (inner, None),
    };
    let text = text.split_once(", ").map_or(text, |(weekday, rest)| {
        if weekday.chars().all(char::is_alphabetic) {
            rest
        } else {
            text
        }
    });
    let naive = [
        "%b %e, %Y, %I:%M %p",
        "%B %e, %Y, %I:%M %p",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text.trim(), format).ok())?;
    match offset {
        Some(seconds) => Some((naive.and_utc().timestamp() - i64::from(seconds)) * 1000),
        None => Local
            .from_local_datetime(&naive)
            .single()
            .map(|time| time.timestamp_millis()),
    }
}

/// `UTC+8)` / `UTC-05:30)` → seconds east of UTC.
fn utc_offset(zone: &str) -> Option<i32> {
    let zone = zone.trim().trim_end_matches(')');
    let rest = zone
        .strip_prefix("UTC")
        .or_else(|| zone.strip_prefix("GMT"))?;
    if rest.is_empty() {
        return Some(0);
    }
    let sign = if rest.starts_with('-') { -1 } else { 1 };
    let rest = rest.trim_start_matches(['+', '-']);
    let (hours, minutes) = rest.split_once(':').unwrap_or((rest, "0"));
    let hours: i32 = hours.parse().ok()?;
    let minutes: i32 = minutes.parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

/// Text of an AI-SDK content value: a string, or the `text` parts of a list.
fn content_texts(content: Option<&Value>) -> Vec<String> {
    match content {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn count_images(content: Option<&Value>) -> usize {
    content
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|part| {
                    matches!(
                        part.get("type").and_then(Value::as_str),
                        Some("image" | "image_url" | "file")
                    )
                })
                .count()
        })
        .unwrap_or(0)
}

/// A user message: the typed prompt, or injected context when nothing typed remains.
fn user_item(uuid: Option<String>, texts: &[String], images: usize, timestamp: i64) -> Item {
    let raw = texts.join("\n");
    let typed: Vec<String> = texts
        .iter()
        .filter_map(|text| user_prompt_text(text))
        .collect();
    if typed.is_empty() && images == 0 {
        return Item::Context { text: raw };
    }
    let timestamp = if timestamp > 0 {
        timestamp
    } else {
        injected_time(&raw).unwrap_or(0)
    };
    Item::User {
        uuid,
        text: typed.join("\n"),
        timestamp,
        context: None,
        images,
    }
}

/// `CallDynamicTool` wraps the real tool: show it by its own name and arguments.
fn tool_call(id: Option<String>, name: String, input: Value) -> Part {
    if name == "CallDynamicTool" {
        if let Some(real) = input.get("toolName").and_then(Value::as_str) {
            let arguments = input.get("arguments").cloned().unwrap_or(Value::Null);
            return Part::ToolCall {
                id,
                name: real.to_string(),
                input: arguments,
            };
        }
    }
    Part::ToolCall { id, name, input }
}

/// The model a blob message names in `providerOptions.cursor.modelName`.
fn blob_model(message: &Value) -> Option<String> {
    let named = |value: &Value| {
        value
            .pointer("/providerOptions/cursor/modelName")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    named(message).or_else(|| {
        message
            .get("content")
            .and_then(Value::as_array)?
            .iter()
            .find_map(named)
    })
}

/// A tool result's text: `result`, else its text content, else the structured output.
fn blob_tool_result(part: &Value, message: &Value) -> String {
    match part.get("result") {
        Some(Value::String(text)) if !text.trim().is_empty() => return text.clone(),
        Some(value @ (Value::Object(_) | Value::Array(_))) => {
            return serde_json::to_string_pretty(value).unwrap_or_default()
        }
        _ => {}
    }
    let texts: Vec<&str> = part
        .get("experimental_content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if !texts.is_empty() {
        return texts.join("\n");
    }
    let output = message.pointer("/providerOptions/cursor/highLevelToolCallResult/output");
    let pick = |pointer: &str| {
        output
            .and_then(|output| output.pointer(pointer))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    pick("/success/content")
        .or_else(|| pick("/error/errorMessage"))
        .or_else(|| pick("/failure/interleavedOutput"))
        .or_else(|| pick("/failure/stdout"))
        .unwrap_or_default()
}

/// AI-SDK messages (TUI 2.x, newer desktop sessions, old Cursor CLI) in order. System messages
/// are the prompt overhead; they are returned as its token count.
fn items_from_blobs(messages: &[(String, Value)], scale: TokenScale) -> (Vec<Item>, u64) {
    let mut items = Vec::new();
    let mut overhead = 0u64;
    let mut seen: HashSet<&str> = HashSet::new();
    for (id, message) in messages {
        let uuid = Some(id.chars().take(16).collect::<String>());
        let uuid = if seen.insert(id.as_str()) {
            uuid
        } else {
            uuid.map(|uuid| format!("{uuid}-{}", items.len()))
        };
        let content = message.get("content");
        match message.get("role").and_then(Value::as_str).unwrap_or("") {
            "system" => {
                overhead += content_texts(content)
                    .iter()
                    .map(|text| scale.tokens(text))
                    .sum::<u64>();
            }
            "user" => {
                items.push(user_item(
                    uuid,
                    &content_texts(content),
                    count_images(content),
                    0,
                ));
            }
            "assistant" => {
                let mut parts = Vec::new();
                match content {
                    Some(Value::String(text)) if !text.trim().is_empty() => {
                        parts.push(Part::Text(text.clone()));
                    }
                    Some(Value::Array(list)) => {
                        for part in list {
                            match part.get("type").and_then(Value::as_str).unwrap_or("") {
                                "text" => {
                                    if let Some(text) = nonempty_string(part.get("text")) {
                                        parts.push(Part::Text(text));
                                    }
                                }
                                "reasoning" => {
                                    if let Some(text) = nonempty_string(part.get("text")) {
                                        parts.push(Part::Thinking(text));
                                    }
                                }
                                "tool-call" => parts.push(tool_call(
                                    nonempty_string(part.get("toolCallId")),
                                    nonempty_string(part.get("toolName"))
                                        .unwrap_or_else(|| "tool".to_string()),
                                    part.get("args")
                                        .or_else(|| part.get("input"))
                                        .cloned()
                                        .unwrap_or(Value::Null),
                                )),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                if !parts.is_empty() {
                    items.push(Item::Assistant {
                        uuid,
                        timestamp: 0,
                        model: blob_model(message),
                        effort: None,
                        group: None,
                        parts,
                    });
                }
            }
            "tool" => {
                for part in content.and_then(Value::as_array).into_iter().flatten() {
                    if part.get("type").and_then(Value::as_str) != Some("tool-result") {
                        continue;
                    }
                    items.push(Item::ToolResult {
                        uuid: uuid.clone(),
                        timestamp: 0,
                        tool_call_id: nonempty_string(part.get("toolCallId")),
                        // The wrapper's name; the call it answers names the real tool.
                        tool_name: nonempty_string(part.get("toolName"))
                            .filter(|name| name != "CallDynamicTool"),
                        text: blob_tool_result(part, message),
                    });
                }
            }
            _ => {}
        }
    }
    (items, overhead)
}

// ----------------------------- TUI 2.x -----------------------------

fn parse_tui(directory: &Path) -> Option<Session> {
    let meta: Value = read_json(&directory.join("meta.json"))?;
    let id = nonempty_string(meta.get("sessionId")).or_else(|| file_name(directory))?;
    let mut session = Session::new(id.clone(), directory, SOURCE_TUI);
    session.project = meta
        .get("workspacePaths")
        .and_then(Value::as_array)
        .and_then(|paths| paths.iter().find_map(|path| nonempty_string(Some(path))));
    session.title = nonempty_string(meta.get("title"));
    session.started_at = time_of(meta.get("createdAtMs")).unwrap_or(0);
    session.ended_at = time_of(meta.get("updatedAtMs")).unwrap_or(session.started_at);
    session.model = read_text(&directory.join("grok-session-model"));
    session.effort = read_text(&directory.join("grok-session-effort"))
        .and_then(|text| text.lines().nth(1).map(str::trim).map(str::to_string))
        .filter(|effort| !effort.is_empty());

    if let Some(connection) = grok_store::open_readonly(&directory.join("session.sqlite")) {
        let store = BlobStore::AgentKv(&connection);
        let root = nonempty_string(meta.get("latestRootBlobIdHex"))
            .and_then(|id| grok_store::root_bytes(&store, &id));
        let mut messages = root
            .map(|root| grok_store::messages_from_root(&store, &root))
            .unwrap_or_default();
        if messages.is_empty() {
            // The session holds only its own blobs: insertion order is conversation order.
            messages = store.all_json_in_insert_order();
        }
        let (items, overhead) = items_from_blobs(&messages, session.scale);
        session.items = items;
        session.overhead = (overhead > 0).then_some(overhead);
    }
    let usage: Option<Value> = read_json(&directory.join("usage.json"));
    session.recorded = Some(
        usage
            .as_ref()
            .map(|usage| recorded_usage(usage, &session))
            .unwrap_or_default(),
    );
    let grok_root = directory.parent()?.parent()?.parent()?;
    let prompt_times = session_prompt_times(grok_root, &id);
    place_in_turns(&mut session, &prompt_times);
    Some(session)
}

/// `usage.json` of TUI 2.x and Grok CLI 1.x: per turn and model. `inputTokens` includes the
/// cache reads and writes; `outputTokens` includes reasoning.
fn recorded_usage(usage: &Value, session: &Session) -> Vec<RecordedUsage> {
    let mut out = Vec::new();
    for (index, turn) in usage
        .get("turns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let number = turn
            .get("turnNumber")
            .and_then(Value::as_u64)
            .map_or(index + 1, |number| number as usize);
        let ended = turn.get("endedAt").and_then(Value::as_str).unwrap_or("");
        let timestamp = parser::iso_to_ms(ended).unwrap_or(0);
        let turn_key =
            nonempty_string(turn.get("turnId")).unwrap_or_else(|| format!("{ended}:{number}"));
        let mut rows: Vec<(String, &Value)> = turn
            .get("modelUsage")
            .and_then(Value::as_object)
            .map(|models| {
                models
                    .iter()
                    .map(|(model, row)| (model.clone(), row))
                    .collect()
            })
            .unwrap_or_default();
        if rows.is_empty() {
            let model = nonempty_string(turn.get("primaryModelId"))
                .or_else(|| session.model.clone())
                .unwrap_or_default();
            rows.push((model, turn));
        }
        for (model, row) in rows {
            let count = |key: &str| row.get(key).and_then(Value::as_u64).unwrap_or(0);
            let input = count("inputTokens");
            let cache_read = count("cachedReadTokens");
            let cache_creation = count("cacheCreationTokens");
            let output = count("outputTokens");
            let usage = NormalizedUsage {
                uncached_input: input
                    .saturating_sub(cache_read)
                    .saturating_sub(cache_creation),
                cache_read,
                cache_creation,
                cache_creation_1h: 0,
                output,
                reasoning_output: count("reasoningTokens").min(output),
            };
            if usage.total_tokens_including_cache() == 0 {
                continue;
            }
            let partial = row.get("costIsPartial").and_then(Value::as_bool) == Some(true)
                || row.get("usageIsIncomplete").and_then(Value::as_bool) == Some(true);
            let cost = row
                .get("costUsdTicks")
                .and_then(Value::as_i64)
                .filter(|_| !partial)
                .map(|ticks| ticks as f64 / 1e10);
            out.push(RecordedUsage {
                key: format!("grok:turn:{turn_key}:{model}"),
                turn: number,
                timestamp,
                model,
                usage,
                cost,
            });
        }
    }
    out
}

/// Give messages without their own time one from the records: the n-th prompt the time the
/// prompt history logged for it, the rest of turn n the time the turn ended; whatever remains
/// falls between its neighbours.
fn place_in_turns(session: &mut Session, prompt_times: &[(i64, String)]) {
    let mut turn_ends: HashMap<usize, i64> = HashMap::new();
    for row in session.recorded.iter().flatten() {
        if row.timestamp > 0 {
            let end = turn_ends.entry(row.turn).or_insert(row.timestamp);
            *end = (*end).max(row.timestamp);
        }
    }
    let mut remaining: Vec<(i64, String)> = prompt_times.to_vec();
    let mut turn = 0usize;
    for item in &mut session.items {
        match item {
            Item::User {
                text, timestamp, ..
            } => {
                turn += 1;
                if *timestamp == 0 {
                    let position = remaining
                        .iter()
                        .position(|(_, prompt)| prompt.trim() == text.trim())
                        .or_else(|| (!remaining.is_empty()).then_some(0));
                    if let Some(position) = position {
                        *timestamp = remaining.remove(position).0;
                    }
                }
            }
            other => {
                if other.timestamp() == 0 {
                    if let Some(end) = turn_ends.get(&turn) {
                        other.set_timestamp(*end);
                    }
                }
            }
        }
    }
    fill_times(&mut session.items, session.started_at, session.ended_at);
}

/// Messages still without a time get the previous known time (or the session start).
fn fill_times(items: &mut [Item], started_at: i64, ended_at: i64) {
    let mut last = started_at;
    for item in items.iter_mut() {
        if matches!(item, Item::Context { .. }) {
            continue;
        }
        let time = item.timestamp();
        if time > 0 {
            last = time;
        } else if last > 0 {
            item.set_timestamp(last);
        } else if ended_at > 0 {
            item.set_timestamp(ended_at);
        }
    }
}

// ----------------------------- Grok CLI 1.x -----------------------------

fn parse_cli(directory: &Path) -> Option<Session> {
    let summary: Value = read_json(&directory.join("summary.json")).unwrap_or(Value::Null);
    let id = summary
        .pointer("/info/id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| file_name(directory))?;
    let mut session = Session::new(id.clone(), directory, SOURCE_CLI);
    session.project = summary
        .pointer("/info/cwd")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| directory.parent().map(cwd_of_directory))
        .filter(|cwd| !cwd.is_empty());
    session.title = nonempty_string(summary.get("generated_title"))
        .or_else(|| nonempty_string(summary.get("session_summary")));
    session.git_branch = nonempty_string(summary.get("head_branch"));
    session.started_at = time_of(summary.get("created_at")).unwrap_or(0);
    session.ended_at = time_of(summary.get("updated_at")).unwrap_or(session.started_at);
    session.model = nonempty_string(summary.get("current_model_id"));
    session.effort = nonempty_string(summary.get("reasoning_effort"));
    let kind = nonempty_string(summary.get("session_kind"));
    let parent = nonempty_string(summary.get("parent_session_id"));
    // Forks name their parent too but are sessions of their own.
    session.is_subagent = parent.is_some()
        && kind
            .as_deref()
            .is_some_and(|kind| kind.starts_with("subagent"));
    if session.is_subagent {
        session.parent_session_id = parent;
        session.subagent_kind = kind;
    }

    let mut overhead = 0u64;
    let _ = parser::for_each_jsonl_line(&directory.join("chat_history.jsonl"), |line_no, line| {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let uuid = Some(format!("line-{line_no}"));
        match value.get("type").and_then(Value::as_str).unwrap_or("") {
            "system" => {
                overhead += content_texts(value.get("content"))
                    .iter()
                    .map(|text| session.scale.tokens(text))
                    .sum::<u64>();
            }
            "user" => {
                let texts = content_texts(value.get("content"));
                let human = value
                    .get("synthetic_reason")
                    .and_then(Value::as_str)
                    .map_or(true, |reason| reason == "human");
                if human {
                    let images = count_images(value.get("content"));
                    session.items.push(user_item(uuid, &texts, images, 0));
                } else {
                    session.items.push(Item::Context {
                        text: texts.join("\n"),
                    });
                }
            }
            "assistant" => {
                let mut parts = Vec::new();
                if let Some(text) = nonempty_string(value.get("content")) {
                    parts.push(Part::Text(text));
                }
                for call in value
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let function = call.get("function").unwrap_or(call);
                    let name =
                        nonempty_string(function.get("name")).unwrap_or_else(|| "tool".to_string());
                    let input = match function.get("arguments") {
                        Some(Value::String(text)) => {
                            serde_json::from_str(text).unwrap_or(Value::String(text.clone()))
                        }
                        Some(other) => other.clone(),
                        None => Value::Null,
                    };
                    parts.push(tool_call(nonempty_string(call.get("id")), name, input));
                }
                if !parts.is_empty() {
                    session.items.push(Item::Assistant {
                        uuid,
                        timestamp: 0,
                        model: nonempty_string(value.get("model_id")),
                        effort: nonempty_string(value.get("reasoning_effort")),
                        group: None,
                        parts,
                    });
                }
            }
            "reasoning" => {
                let text: Vec<&str> = value
                    .get("summary")
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect()
                    })
                    .unwrap_or_default();
                let text = text.join("\n");
                if !text.trim().is_empty() {
                    session.items.push(Item::Assistant {
                        uuid,
                        timestamp: 0,
                        model: None,
                        effort: None,
                        group: None,
                        parts: vec![Part::Thinking(text)],
                    });
                }
            }
            "tool_result" => {
                session.items.push(Item::ToolResult {
                    uuid,
                    timestamp: 0,
                    tool_call_id: nonempty_string(value.get("tool_call_id")),
                    tool_name: None,
                    text: value
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
            }
            "backend_tool_call" => {
                let kind = value.get("kind").cloned().unwrap_or(Value::Null);
                let name = kind
                    .as_object()
                    .and_then(|object| object.keys().next().cloned())
                    .unwrap_or_else(|| "backend_tool".to_string());
                session.items.push(Item::Assistant {
                    uuid,
                    timestamp: 0,
                    model: None,
                    effort: None,
                    group: None,
                    parts: vec![Part::ToolCall {
                        id: None,
                        name,
                        input: kind,
                    }],
                });
            }
            _ => {}
        }
    });
    session.overhead = (overhead > 0).then_some(overhead);
    // A sub-agent's usage is already folded into its parent's ledger.
    let usage: Option<Value> = read_json(&directory.join("usage.json"));
    session.recorded = Some(match (&usage, session.is_subagent) {
        (Some(usage), false) => recorded_usage(usage, &session),
        _ => Vec::new(),
    });
    let grok_root = directory.parent()?.parent()?.parent()?;
    let prompt_times = session_prompt_times(grok_root, &id);
    place_in_turns(&mut session, &prompt_times);
    Some(session)
}

// ----------------------------- Old Cursor CLI -----------------------------

fn parse_cursor_cli(store_path: &Path) -> Option<Session> {
    let connection = grok_store::open_readonly(store_path)?;
    let meta = grok_store::cursor_cli_meta(&connection).unwrap_or(Value::Null);
    let id =
        nonempty_string(meta.get("agentId")).or_else(|| store_path.parent().and_then(file_name))?;
    let mut session = Session::new(id, store_path, SOURCE_CURSOR_CLI);
    session.title = nonempty_string(meta.get("name"));
    session.model = nonempty_string(meta.get("lastUsedModel"));
    session.started_at = time_of(meta.get("createdAt")).unwrap_or(0);
    session.ended_at = fs::metadata(store_path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(session.started_at, |duration| duration.as_millis() as i64)
        .max(session.started_at);
    let store = BlobStore::Blobs(&connection);
    let messages = nonempty_string(meta.get("latestRootBlobId"))
        .and_then(|root| grok_store::root_bytes(&store, &root))
        .map(|root| grok_store::messages_from_root(&store, &root))
        .unwrap_or_default();
    let (items, overhead) = items_from_blobs(&messages, session.scale);
    session.items = items;
    session.overhead = (overhead > 0).then_some(overhead);
    fill_times(&mut session.items, session.started_at, session.ended_at);
    Some(session)
}

// ----------------------------- Desktop app -----------------------------

/// Parse several desktop sessions of one database over one connection.
pub fn parse_desktop_batch(db: &Path, ids: &[String]) -> Vec<Option<ConvFileResult>> {
    let Some(connection) = grok_store::open_readonly(db) else {
        return ids.iter().map(|_| None).collect();
    };
    let headers = grok_store::has_table(&connection, "composerHeaders");
    ids.iter()
        .map(|id| {
            parse_desktop(&connection, db, id, headers)
                .filter(|session| !session.items.is_empty())
                .map(|session| build(session, None).0)
        })
        .collect()
}

fn parse_desktop(
    connection: &Connection,
    db: &Path,
    id: &str,
    has_headers: bool,
) -> Option<Session> {
    let data = grok_store::kv_json(connection, "cursorDiskKV", &format!("composerData:{id}"))?;
    let mut session = Session::new(id.to_string(), &desktop_path(db, id), SOURCE_DESKTOP);
    let header: Option<(Value, bool)> = has_headers
        .then(|| {
            connection
                .query_row(
                    "select value, isSubagent from composerHeaders where composerId = ?1",
                    [id],
                    |row| {
                        let value = grok_store::value_bytes(row.get_ref(0)?)
                            .and_then(|bytes| grok_store::json_of(&bytes))
                            .unwrap_or(Value::Null);
                        let subagent = row.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0;
                        Ok((value, subagent))
                    },
                )
                .ok()
        })
        .flatten();
    let header_value = header.as_ref().map(|(value, _)| value);
    session.project = [
        "/workspaceIdentifier/uri/fsPath",
        "/draftTarget/environment/uri/fsPath",
    ]
    .iter()
    .find_map(|pointer| {
        header_value
            .and_then(|value| value.pointer(pointer))
            .or_else(|| data.pointer(pointer))
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .map(str::to_string)
    });
    session.title = nonempty_string(data.get("name"))
        .or_else(|| header_value.and_then(|value| nonempty_string(value.get("name"))));
    session.started_at = time_of(data.get("createdAt")).unwrap_or(0);
    session.ended_at = time_of(data.get("lastUpdatedAt"))
        .or_else(|| header_value.and_then(|value| time_of(value.get("lastUpdatedAt"))))
        .unwrap_or(session.started_at)
        .max(session.started_at);
    session.model = data
        .pointer("/modelConfig/modelName")
        .and_then(Value::as_str)
        .map(str::to_string);
    let info = data.get("subagentInfo").filter(|info| info.is_object());
    session.is_subagent = info.is_some() || header.as_ref().is_some_and(|(_, subagent)| *subagent);
    if session.is_subagent {
        session.parent_session_id = info.and_then(|info| {
            ["parentComposerId", "parentId", "parentComposer"]
                .iter()
                .find_map(|key| nonempty_string(info.get(*key)))
        });
        session.subagent_kind = info
            .and_then(|info| nonempty_string(info.get("subagentTypeName")))
            .or_else(|| info.and_then(|info| nonempty_string(info.get("type"))));
    }
    session.child_session_ids = data
        .get("subagentComposerIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(|id| nonempty_string(Some(id)))
                .collect()
        })
        .unwrap_or_default();
    if let Some(breakdown) = data.get("promptTokenBreakdown") {
        let (overhead, characters, tokens) = breakdown_overhead(breakdown);
        session.scale = TokenScale::calibrated(characters, tokens);
        session.overhead = (overhead > 0).then_some(overhead);
    }

    let bubble_ids = desktop_bubble_order(connection, id, &data);
    if !bubble_ids.is_empty() {
        for bubble_id in bubble_ids {
            let Some(bubble) = grok_store::kv_json(
                connection,
                "cursorDiskKV",
                &format!("bubbleId:{id}:{bubble_id}"),
            ) else {
                continue;
            };
            push_bubble(&mut session.items, &bubble_id, &bubble);
        }
    } else if let Some(inline) = data.get("conversation").and_then(Value::as_array) {
        for bubble in inline {
            let bubble_id = nonempty_string(bubble.get("bubbleId")).unwrap_or_default();
            push_bubble(&mut session.items, &bubble_id, bubble);
        }
    } else if let Some(state) = data.get("conversationState").and_then(Value::as_str) {
        let store = BlobStore::AgentKv(connection);
        let messages = grok_store::messages_from_conversation_state(&store, state);
        let (items, overhead) = items_from_blobs(&messages, session.scale);
        session.items = items;
        if session.overhead.is_none() && overhead > 0 {
            session.overhead = Some(overhead);
        }
    }
    fill_times(&mut session.items, session.started_at, session.ended_at);
    Some(session)
}

/// Bubble IDs in conversation order: `fullConversationHeadersOnly`, else the
/// `composerConvHeaders:<id>:<chunk>` rows a `headerLog` points to. Bubbles listed nowhere are
/// copies and are not read.
fn desktop_bubble_order(connection: &Connection, id: &str, data: &Value) -> Vec<String> {
    let from = |list: &Value| -> Vec<String> {
        list.as_array()
            .map(|headers| {
                headers
                    .iter()
                    .filter_map(|header| nonempty_string(header.get("bubbleId")))
                    .collect()
            })
            .unwrap_or_default()
    };
    if let Some(list) = data.get("fullConversationHeadersOnly") {
        let ids = from(list);
        if !ids.is_empty() {
            return ids;
        }
    }
    if data.get("headerLog").is_none() {
        return Vec::new();
    }
    let start = format!("composerConvHeaders:{id}:");
    let end = format!("composerConvHeaders:{id};");
    let Ok(mut statement) = connection
        .prepare("select value from cursorDiskKV where key >= ?1 and key < ?2 order by key")
    else {
        return Vec::new();
    };
    let Ok(rows) = statement.query_map([start, end], |row| {
        Ok(grok_store::value_bytes(row.get_ref(0)?))
    }) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok)
        .flatten()
        .filter_map(|bytes| grok_store::json_of(&bytes))
        .flat_map(|chunk| from(&chunk))
        .collect()
}

/// `promptTokenBreakdown`: the overhead (every category but the conversation), and the
/// characters and tokens of all categories for calibration.
fn breakdown_overhead(breakdown: &Value) -> (u64, u64, u64) {
    let mut overhead = 0u64;
    let mut characters = 0u64;
    let mut tokens = 0u64;
    for category in breakdown
        .get("categories")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let estimated = category
            .get("estimatedTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        characters += category
            .get("characterCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tokens += estimated;
        let name = format!(
            "{} {}",
            category.get("id").and_then(Value::as_str).unwrap_or(""),
            category.get("label").and_then(Value::as_str).unwrap_or("")
        )
        .to_ascii_lowercase();
        let conversation = [
            "message",
            "conversation",
            "history",
            "chat",
            "user",
            "assistant",
        ]
        .iter()
        .any(|word| name.contains(word));
        if !conversation {
            overhead += estimated;
        }
    }
    (overhead, characters, tokens)
}

/// One desktop bubble: type 1 is the user, type 2 the assistant (text, thinking or one tool
/// call with its result).
fn push_bubble(items: &mut Vec<Item>, bubble_id: &str, bubble: &Value) {
    let timestamp = time_of(bubble.get("createdAt"))
        .or_else(|| time_of(bubble.get("startedAtMs")))
        .unwrap_or(0);
    let uuid = (!bubble_id.is_empty()).then(|| bubble_id.to_string());
    match bubble.get("type").and_then(Value::as_i64) {
        Some(1) => {
            let text = nonempty_string(bubble.get("text"))
                .or_else(|| {
                    bubble
                        .get("richText")
                        .and_then(Value::as_str)
                        .and_then(rich_text)
                })
                .unwrap_or_default();
            let images = bubble
                .get("images")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if text.is_empty() && images == 0 {
                return;
            }
            items.push(Item::User {
                uuid,
                text,
                timestamp,
                context: bubble
                    .pointer("/contextWindowStatusAtCreation/tokensUsed")
                    .and_then(Value::as_u64),
                images,
            });
        }
        Some(2) => {
            let mut parts = Vec::new();
            if let Some(thinking) = bubble
                .pointer("/thinking/text")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
            {
                parts.push(Part::Thinking(thinking.to_string()));
            }
            if let Some(text) = nonempty_string(bubble.get("text")) {
                parts.push(Part::Text(text));
            }
            let tool = bubble.get("toolFormerData").filter(|tool| tool.is_object());
            let mut result = None;
            let mut group = None;
            if let Some(tool) = tool {
                let name = nonempty_string(tool.get("name")).unwrap_or_else(|| "tool".to_string());
                let input = ["params", "rawArgs"]
                    .iter()
                    .find_map(|key| match tool.get(*key) {
                        Some(Value::String(text)) if !text.is_empty() => {
                            Some(serde_json::from_str(text).unwrap_or(Value::String(text.clone())))
                        }
                        Some(value @ Value::Object(_)) => Some(value.clone()),
                        _ => None,
                    })
                    .unwrap_or(Value::Null);
                let id = nonempty_string(tool.get("toolCallId"));
                group = nonempty_string(tool.get("modelCallId"));
                parts.push(Part::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    input,
                });
                let text = match tool.get("result") {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Null) | None => {
                        nonempty_string(tool.get("error")).unwrap_or_default()
                    }
                    Some(other) => serde_json::to_string_pretty(other).unwrap_or_default(),
                };
                result = Some(Item::ToolResult {
                    uuid: uuid.as_ref().map(|uuid| format!("{uuid}-result")),
                    timestamp,
                    tool_call_id: id,
                    tool_name: Some(name),
                    text,
                });
            }
            if parts.is_empty() {
                return;
            }
            items.push(Item::Assistant {
                uuid,
                timestamp,
                model: bubble
                    .pointer("/modelInfo/modelName")
                    .and_then(Value::as_str)
                    .filter(|model| !model.is_empty())
                    .map(str::to_string),
                effort: None,
                group,
                parts,
            });
            if let Some(result) = result {
                items.push(result);
            }
        }
        _ => {}
    }
}

/// Plain text of a Lexical `richText` document.
fn rich_text(raw: &str) -> Option<String> {
    fn walk(node: &Value, out: &mut String) {
        if let Some(text) = node.get("text").and_then(Value::as_str) {
            out.push_str(text);
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                walk(child, out);
            }
            if node.get("type").and_then(Value::as_str) == Some("paragraph") {
                out.push('\n');
            }
        }
    }
    let value: Value = serde_json::from_str(raw).ok()?;
    let mut out = String::new();
    walk(value.get("root").unwrap_or(&value), &mut out);
    let text = out.trim();
    (!text.is_empty()).then(|| text.to_string())
}

// ----------------------------- Transcripts -----------------------------

fn parse_transcript(path: &Path) -> Option<Session> {
    let id = path.file_stem()?.to_string_lossy().to_string();
    let mut session = Session::new(id, path, SOURCE_DESKTOP);
    if path.starts_with_grok_agent_host() {
        session.source = SOURCE_TUI;
    }
    let parent = path.parent()?;
    if parent.file_name().is_some_and(|name| name == "subagents") {
        session.is_subagent = true;
        session.parent_session_id = parent.parent().and_then(file_name);
    }
    let modified = fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_millis() as i64);
    let _ = parser::for_each_jsonl_line(path, |line_no, line| {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let uuid = Some(format!("line-{line_no}"));
        let content = value.pointer("/message/content");
        match value.get("role").and_then(Value::as_str).unwrap_or("") {
            "user" => {
                session.items.push(user_item(
                    uuid,
                    &content_texts(content),
                    count_images(content),
                    0,
                ));
            }
            "assistant" => {
                let mut parts = Vec::new();
                for part in content.and_then(Value::as_array).into_iter().flatten() {
                    match part.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            if let Some(text) = nonempty_string(part.get("text")) {
                                parts.push(Part::Text(text));
                            }
                        }
                        "thinking" | "reasoning" => {
                            if let Some(text) = nonempty_string(part.get("text"))
                                .or_else(|| nonempty_string(part.get("thinking")))
                            {
                                parts.push(Part::Thinking(text));
                            }
                        }
                        "tool_use" => parts.push(tool_call(
                            nonempty_string(part.get("id")),
                            nonempty_string(part.get("name")).unwrap_or_else(|| "tool".to_string()),
                            part.get("input").cloned().unwrap_or(Value::Null),
                        )),
                        _ => {}
                    }
                }
                if let Some(Value::String(text)) = content {
                    if !text.trim().is_empty() {
                        parts.push(Part::Text(text.clone()));
                    }
                }
                if !parts.is_empty() {
                    session.items.push(Item::Assistant {
                        uuid,
                        timestamp: 0,
                        model: None,
                        effort: None,
                        group: None,
                        parts,
                    });
                }
            }
            _ => {}
        }
    });
    let first = session
        .items
        .iter()
        .map(Item::timestamp)
        .find(|time| *time > 0);
    session.started_at = first.unwrap_or(modified);
    session.ended_at = modified.max(session.started_at);
    fill_times(&mut session.items, session.started_at, session.ended_at);
    Some(session)
}

trait GrokPath {
    fn starts_with_grok_agent_host(&self) -> bool;
}

impl GrokPath for Path {
    /// TUI 2.x writes its transcripts under `~/.grok/agent-host/projects/`.
    fn starts_with_grok_agent_host(&self) -> bool {
        let components: Vec<_> = self.components().map(|c| c.as_os_str()).collect();
        components
            .windows(2)
            .any(|pair| pair[0] == "agent-host" && pair[1] == "projects")
    }
}

// ----------------------------- Result and detail -----------------------------

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn read_text(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let first = text.lines().next()?.trim().to_string();
    (!first.is_empty()).then_some(first)
}

fn file_name(path: &Path) -> Option<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
}

fn read_session(path: &Path) -> Option<Session> {
    if let Some((db, id)) = desktop_session(path) {
        let connection = grok_store::open_readonly(&db)?;
        let headers = grok_store::has_table(&connection, "composerHeaders");
        return parse_desktop(&connection, &db, &id, headers);
    }
    if is_transcript(path) {
        return parse_transcript(path);
    }
    if path.file_name().is_some_and(|name| name == "store.db") {
        return parse_cursor_cli(path);
    }
    if path.join("meta.json").is_file() {
        return parse_tui(path);
    }
    if path.is_dir() {
        return parse_cli(path);
    }
    None
}

/// Parse one session of the source for the index (desktop sessions too, one at a time).
pub fn parse_file(path: &Path) -> Option<ConvFileResult> {
    let session = read_session(path)?;
    if session.items.is_empty() {
        return None;
    }
    Some(build(session, None).0)
}

/// Conversation detail of one session.
pub fn parse_detail_with_limit(path: &Path, block_limit: BlockLimit) -> Option<ConversationDetail> {
    let session = read_session(path)?;
    let (result, messages) = build(session, Some(block_limit));
    Some(ConversationDetail {
        agent: Agent::Grok,
        session_id: result.session_id,
        project: result.project.unwrap_or_default(),
        git_branch: result.git_branch,
        started_at: result.started_at,
        ended_at: result.ended_at,
        cli_version: None,
        source: result.source,
        models: result.models,
        messages,
        usage: SessionUsage::default(),
        usage_breakdown: UsageBreakdown::default(),
        spawn_calls: Vec::new(),
    })
}

fn block(kind: &str, text: &str, tool_name: Option<String>, limit: BlockLimit) -> ContentBlock {
    let (text, truncated) = clip_to(text, limit);
    ContentBlock {
        kind: kind.to_string(),
        text: Some(text),
        tool_name,
        tool_input: None,
        truncated,
        persisted_output: None,
    }
}

fn message(uuid: String, role: &str, timestamp: i64, blocks: Vec<ContentBlock>) -> ChatMessage {
    ChatMessage {
        agent: Agent::Grok,
        uuid,
        role: role.to_string(),
        timestamp,
        is_sidechain: false,
        blocks,
        usage: None,
    }
}

fn part_tokens(part: &Part, scale: TokenScale) -> u64 {
    match part {
        Part::Text(text) | Part::Thinking(text) => scale.tokens(text),
        Part::ToolCall { name, input, .. } => {
            scale.tokens(name) + scale.tokens(&serde_json::to_string(input).unwrap_or_default())
        }
    }
}

/// The index result, and the messages when `detail` carries a block limit.
fn build(session: Session, detail: Option<BlockLimit>) -> (ConvFileResult, Vec<ChatMessage>) {
    let limit = detail.unwrap_or(DISPLAY_BLOCK_LIMIT);
    let project = session
        .project
        .clone()
        .filter(|project| !project.is_empty());
    let mut messages: Vec<ChatMessage> = Vec::new();
    let mut message_of_item: Vec<Option<usize>> = Vec::with_capacity(session.items.len());
    let mut tool_names: HashMap<String, String> = HashMap::new();
    let mut user_prompts = Vec::new();
    let mut first_prompt = String::new();
    let mut message_count = 0usize;
    let mut models: Vec<String> = Vec::new();
    let mut started_at = i64::MAX;
    let mut ended_at = 0i64;

    for (index, item) in session.items.iter().enumerate() {
        let time = item.timestamp();
        if time > 0 {
            started_at = started_at.min(time);
            ended_at = ended_at.max(time);
        }
        let uuid = |own: &Option<String>| own.clone().unwrap_or_else(|| format!("m-{index}"));
        match item {
            Item::User {
                uuid: own,
                text,
                timestamp,
                images,
                ..
            } => {
                message_count += 1;
                if first_prompt.is_empty() && !text.is_empty() {
                    first_prompt = text.clone();
                }
                if !text.is_empty() {
                    user_prompts.push(RawPrompt {
                        agent: Agent::Grok,
                        text: text.clone(),
                        project: project.clone().unwrap_or_default(),
                        timestamp: *timestamp,
                        session_id: Some(session.id.clone()),
                        git_branch: session.git_branch.clone(),
                        pasted_count: 0,
                        from_history: false,
                    });
                }
                let mut blocks = Vec::new();
                if !text.is_empty() {
                    blocks.push(block("text", text, None, limit));
                }
                for _ in 0..*images {
                    blocks.push(block("image", "[image]", None, limit));
                }
                message_of_item.push(Some(messages.len()));
                messages.push(message(uuid(own), "user", *timestamp, blocks));
            }
            Item::Context { .. } => message_of_item.push(None),
            Item::Assistant {
                uuid: own,
                timestamp,
                model,
                parts,
                ..
            } => {
                message_count += 1;
                if let Some(model) = model.as_ref().filter(|model| !model.is_empty()) {
                    if !models.contains(model) {
                        models.push(model.clone());
                    }
                }
                let mut blocks = Vec::new();
                for part in parts {
                    match part {
                        Part::Thinking(text) => blocks.push(block("thinking", text, None, limit)),
                        Part::Text(text) => blocks.push(block("text", text, None, limit)),
                        Part::ToolCall { id, name, input } => {
                            if let Some(id) = id {
                                tool_names.insert(id.clone(), name.clone());
                            }
                            blocks.push(ContentBlock {
                                kind: "tool_use".to_string(),
                                text: None,
                                tool_name: Some(name.clone()),
                                tool_input: Some(input.clone()),
                                truncated: false,
                                persisted_output: None,
                            });
                        }
                    }
                }
                message_of_item.push(Some(messages.len()));
                messages.push(message(uuid(own), "assistant", *timestamp, blocks));
            }
            Item::ToolResult {
                uuid: own,
                timestamp,
                tool_call_id,
                tool_name,
                text,
            } => {
                let name = tool_name.clone().or_else(|| {
                    tool_call_id
                        .as_ref()
                        .and_then(|id| tool_names.get(id))
                        .cloned()
                });
                message_of_item.push(Some(messages.len()));
                messages.push(message(
                    uuid(own),
                    "assistant",
                    *timestamp,
                    vec![block("tool_result", text, name, limit)],
                ));
            }
        }
    }
    if started_at == i64::MAX {
        started_at = session.started_at;
        ended_at = session.ended_at;
    }
    if session.started_at > 0 {
        started_at = started_at.min(session.started_at);
    }
    ended_at = ended_at.max(session.ended_at).max(started_at);

    let (usage_entries, attached) = session_usage(&session, &message_of_item, &messages);
    for entry in &usage_entries {
        if !entry.model.is_empty() && !models.contains(&entry.model) {
            models.push(entry.model.clone());
        }
    }
    if models.is_empty() {
        if let Some(model) = &session.model {
            models.push(model.clone());
        }
    }
    models.sort();
    for (position, usage) in attached {
        if let Some(message) = messages.get_mut(position) {
            message.usage = Some(usage);
        }
    }
    // The context recorded with the first prompt is the overhead plus that prompt; later ones
    // include history too.
    let overhead_sample = session.overhead.or_else(|| {
        match session
            .items
            .iter()
            .find(|item| matches!(item, Item::User { .. }))
        {
            Some(Item::User {
                context: Some(context),
                text,
                ..
            }) => Some(context.saturating_sub(session.scale.tokens(text))),
            _ => None,
        }
    });
    if first_prompt.is_empty() {
        first_prompt = session.title.clone().unwrap_or_default();
    }
    let subagent_info = session.is_subagent.then(|| SubagentInfo {
        id: session.id.clone(),
        name: session.title.clone(),
        kind: session.subagent_kind.clone(),
        ..SubagentInfo::default()
    });
    let result = ConvFileResult {
        agent: Agent::Grok,
        path: session.path.clone(),
        session_id: session.id.clone(),
        project,
        git_branch: session.git_branch.clone(),
        version: None,
        source: Some(session.source.to_string()),
        models,
        is_subagent: session.is_subagent,
        parent_session_id: session.parent_session_id.clone(),
        subagent_info,
        project_hash: None,
        child_session_ids: session.child_session_ids.clone(),
        overhead_sample: overhead_sample.filter(|sample| *sample > 0),
        started_at,
        ended_at,
        message_count,
        first_prompt,
        user_prompts,
        usage_entries,
    };
    (
        result,
        if detail.is_some() {
            messages
        } else {
            Vec::new()
        },
    )
}

/// Usage entries of a session, and the message each is shown on.
fn session_usage(
    session: &Session,
    message_of_item: &[Option<usize>],
    messages: &[ChatMessage],
) -> (Vec<UsageEntry>, Vec<(usize, MessageUsage)>) {
    let project = session.project.clone().unwrap_or_default();
    let mut entries = Vec::new();
    let mut attached = Vec::new();
    let effort = session.effort.clone();

    if let Some(recorded) = &session.recorded {
        // Turn n runs from the n-th user prompt to the next; its rows go on its last assistant
        // messages, one each.
        let mut turn_messages: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut turn = 0usize;
        for (index, item) in session.items.iter().enumerate() {
            match item {
                Item::User { .. } => turn += 1,
                Item::Assistant { .. } => {
                    if let Some(position) = message_of_item[index] {
                        turn_messages.entry(turn).or_default().push(position);
                    }
                }
                _ => {}
            }
        }
        let mut used: HashMap<usize, usize> = HashMap::new();
        for row in recorded {
            let entry = UsageEntry {
                agent: Agent::Grok,
                dedup_key: row.key.clone(),
                model: row.model.clone(),
                timestamp: if row.timestamp > 0 {
                    row.timestamp
                } else {
                    session.ended_at
                },
                project: project.clone(),
                usage: row.usage,
                effort: effort.clone(),
                estimated: false,
                overhead_missing: false,
                cache_miss: false,
                recorded_cost_usd: row.cost,
            };
            let taken = used.entry(row.turn).or_insert(0);
            if let Some(position) = turn_messages
                .get(&row.turn)
                .and_then(|positions| positions.iter().rev().nth(*taken))
            {
                *taken += 1;
                attached.push((*position, message_usage(&entry)));
            }
            entries.push(entry);
        }
        return (entries, attached);
    }

    let steps: Vec<Step> = session
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            Item::User { text, context, .. } => Some(Step::User {
                tokens: session.scale.tokens(text),
                context: *context,
            }),
            Item::Context { text } => Some(Step::Input {
                tokens: session.scale.tokens(text),
            }),
            Item::ToolResult { text, .. } => Some(Step::Input {
                tokens: session.scale.tokens(text),
            }),
            Item::Assistant {
                timestamp,
                model,
                effort: own_effort,
                group,
                parts,
                ..
            } => Some(Step::Output {
                tokens: parts
                    .iter()
                    .map(|part| part_tokens(part, session.scale))
                    .sum(),
                reasoning: parts
                    .iter()
                    .filter(|part| matches!(part, Part::Thinking(_)))
                    .map(|part| part_tokens(part, session.scale))
                    .sum(),
                model: model
                    .clone()
                    .or_else(|| session.model.clone())
                    .unwrap_or_default(),
                effort: own_effort.clone().or_else(|| effort.clone()),
                timestamp: *timestamp,
                group: group.clone(),
                message: message_of_item[index].unwrap_or(usize::MAX),
            }),
        })
        .collect();
    let has_write = |model: &str| pricing::has_cache_write_rate(Agent::Grok, model);
    let calls = grok_usage::estimate(&steps, session.overhead, &has_write);
    for (index, call) in calls.into_iter().enumerate() {
        let entry = UsageEntry {
            agent: Agent::Grok,
            dedup_key: format!("grok:est:{}:{index}", session.id),
            model: call.model,
            timestamp: if call.timestamp > 0 {
                call.timestamp
            } else {
                session.ended_at
            },
            project: project.clone(),
            usage: call.usage,
            effort: call.effort,
            estimated: true,
            overhead_missing: call.overhead_missing,
            cache_miss: call.cache_miss,
            recorded_cost_usd: None,
        };
        if call.message < messages.len() {
            attached.push((call.message, message_usage(&entry)));
        }
        entries.push(entry);
    }
    (entries, attached)
}

fn message_usage(entry: &UsageEntry) -> MessageUsage {
    MessageUsage {
        call_key: entry.dedup_key.clone(),
        model: entry.model.clone(),
        usage: entry.usage,
        effort: entry.effort.clone(),
        est_cost_usd: None,
        attributed: true,
        estimated: entry.estimated,
        approx_price: pricing::is_approximate_price(Agent::Grok, &entry.model),
    }
}

/// Searchable text of a session: its messages as the detail view shows them.
pub fn search_messages(path: &Path) -> Vec<ChatMessage> {
    read_session(path)
        .map(|session| build(session, Some(None)).1)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_text_keeps_the_query_and_drops_injected_context() {
        assert_eq!(
            user_prompt_text("<user_info>OS</user_info>\n<user_query>\nfix it\n</user_query>")
                .as_deref(),
            Some("fix it")
        );
        assert_eq!(
            user_prompt_text("<timestamp>x</timestamp>\nplain <b>bold</b> text").as_deref(),
            Some("plain <b>bold</b> text")
        );
        assert_eq!(
            user_prompt_text("<system_reminder>note</system_reminder>"),
            None
        );
    }

    #[test]
    fn injected_timestamps_parse_with_and_without_offset() {
        let time = injected_time("<timestamp>Wednesday, Dec 3, 2026, 10:41 AM (UTC+8)</timestamp>")
            .unwrap();
        assert_eq!(time, parser::iso_to_ms("2026-12-03T02:41:00Z").unwrap());
        assert_eq!(
            injected_time("<timestamp>2026-12-03T02:41:00Z</timestamp>"),
            parser::iso_to_ms("2026-12-03T02:41:00Z")
        );
    }

    #[test]
    fn desktop_paths_round_trip() {
        let path = desktop_path(
            Path::new("/synthetic/a#b/User/globalStorage/state.vscdb"),
            "c1",
        );
        let (db, id) = desktop_session(&path).unwrap();
        assert_eq!(
            db,
            PathBuf::from("/synthetic/a#b/User/globalStorage/state.vscdb")
        );
        assert_eq!(id, "c1");
        assert!(desktop_session(Path::new("/synthetic/x.jsonl")).is_none());
    }

    #[test]
    fn slugs_and_hashes_match_working_directories() {
        assert_eq!(
            slug_key("Users-me-My-Project"),
            slug_key("/Users/me/My Project")
        );
        assert_eq!(cursor_cli_hash(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(percent_decode("%2Fsrv%2Fapp%20x%E4%BD%A0"), "/srv/app x你");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn rich_text_is_flattened() {
        let raw = r#"{"root":{"children":[{"type":"paragraph","children":[{"text":"hello"}]}]}}"#;
        assert_eq!(rich_text(raw).as_deref(), Some("hello"));
    }
}
