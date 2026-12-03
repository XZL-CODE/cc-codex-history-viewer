//! Shared domain models serialized to the React frontend with camelCase fields.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
    /// Antigravity CLI and its predecessor Gemini CLI, both stored under `~/.gemini`.
    Antigravity,
    /// Grok Build (formerly Cursor): the TUI and Grok CLI under `~/.grok`, the desktop app's
    /// `state.vscdb`, the old Cursor CLI and the transcripts under `~/.cursor`.
    Grok,
}

impl Agent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Grok => "grok",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentFilter {
    Claude,
    Codex,
    Antigravity,
    Grok,
    #[default]
    All,
}

impl AgentFilter {
    pub const fn includes(self, agent: Agent) -> bool {
        matches!(self, Self::All)
            || matches!(
                (self, agent),
                (Self::Claude, Agent::Claude)
                    | (Self::Codex, Agent::Codex)
                    | (Self::Antigravity, Agent::Antigravity)
                    | (Self::Grok, Agent::Grok)
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptOrigin {
    History,
    Conversation,
    Both,
}

/// A normalized prompt merged from an agent's history and conversation records.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptEntry {
    /// Stable hash containing the agent, cwd, timestamp, and text.
    pub id: String,
    pub agent: Agent,
    pub text: String,
    pub project: String,
    /// Unix timestamp in milliseconds.
    pub timestamp: i64,
    pub origin: PromptOrigin,
    pub session_id: Option<String>,
    /// True when the session file behind `session_id` exists in the index.
    #[serde(default)]
    pub has_conversation: bool,
    pub git_branch: Option<String>,
    pub is_command: bool,
    pub pasted_count: usize,
    pub char_count: usize,
}

/// A cwd-based project. In the `all` view, agents sharing a cwd are merged here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub path: String,
    pub name: String,
    pub agents: Vec<Agent>,
    pub prompt_count: usize,
    pub command_count: usize,
    pub session_count: usize,
    pub first_active: i64,
    pub last_active: i64,
    pub has_conversations: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub entry: PromptEntry,
    /// Character ranges in the original prompt, represented as [start, end).
    pub match_ranges: Vec<[usize; 2]>,
}

/// One full-text hit inside a conversation file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationHit {
    pub agent: Agent,
    pub session_id: String,
    pub project: String,
    pub session_title: String,
    pub session_started_at: i64,
    /// Equals `ChatMessage.uuid` in the detail view when that message survived detail merging.
    pub message_uuid: String,
    pub timestamp: i64,
    /// user | assistant
    pub role: String,
    /// text | thinking | tool_use
    pub kind: String,
    pub tool_name: Option<String>,
    pub snippet: String,
    /// Character ranges inside `snippet`, represented as [start, end).
    pub match_ranges: Vec<[usize; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSearchResponse {
    pub hits: Vec<ConversationHit>,
    pub scanned_files: usize,
    pub matched_sessions: usize,
    /// True when a per-session cap or the global limit dropped hits.
    pub truncated: bool,
    pub elapsed_ms: u64,
}

/// Token usage attributed to one session. Copied fork/resume events count once, in the earliest
/// session that recorded them, so session totals add up to the global totals.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cache_creation_1h: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total_tokens_including_cache: u64,
    /// Known-model API-equivalent cost only.
    pub est_cost_usd: f64,
    pub unknown_model_tokens: u64,
    pub assistant_messages: usize,
    /// Tokens of calls whose usage was estimated from the transcript rather than recorded.
    #[serde(default)]
    pub estimated_tokens: u64,
    /// Tokens priced at an approximate rate (a model the price list does not name).
    #[serde(default)]
    pub approx_price_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub agent: Agent,
    pub session_id: String,
    pub project: String,
    pub title: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub message_count: usize,
    pub git_branch: Option<String>,
    pub cli_version: Option<String>,
    /// Codex session_meta.source (or `cli` for Claude data); for Antigravity, which CLI wrote
    /// the session (`antigravity-cli` or `gemini-cli`); for Grok Build, which program and store
    /// (`grok-tui`, `grok-cli`, `grok-desktop` or `cursor-cli`).
    pub source: Option<String>,
    pub models: Vec<String>,
    #[serde(default)]
    pub usage: SessionUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationDetail {
    pub agent: Agent,
    pub session_id: String,
    pub project: String,
    pub git_branch: Option<String>,
    pub started_at: i64,
    pub ended_at: i64,
    pub cli_version: Option<String>,
    pub source: Option<String>,
    pub models: Vec<String>,
    pub messages: Vec<ChatMessage>,
    /// Filled from the index after parsing; parsers leave it at the default.
    #[serde(default)]
    pub usage: SessionUsage,
    /// Per-call and per-model split of `usage`, filled with it; see [`UsageBreakdown`].
    #[serde(default)]
    pub usage_breakdown: UsageBreakdown,
    /// Tool calls in this transcript that started a sub-agent, with the keys their results
    /// recorded. Parsers fill it; the usage breakdown uses it to tie sub-agents to their cards.
    #[serde(skip)]
    pub spawn_calls: Vec<SpawnCall>,
}

/// A tool call that started a sub-agent (Claude Agent / Task / Workflow, Codex `spawn_agent`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpawnCall {
    /// The message holding the call's `tool_use` block, and the block's position in it.
    pub message_uuid: String,
    pub block_index: usize,
    /// Claude `tool_use` id / Codex `call_id`.
    pub tool_use_id: String,
    /// Claude `toolUseResult.agentId`; Codex multi-agent V1 output `agent_id` (thread id).
    pub agent_id: Option<String>,
    /// Claude Workflow `toolUseResult.runId`.
    pub workflow_run_id: Option<String>,
    /// Codex multi-agent V2 output `task_name` (the sub-agent's `agent_path`).
    pub task_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub agent: Agent,
    pub uuid: String,
    /// user | assistant | system
    pub role: String,
    pub timestamp: i64,
    pub is_sidechain: bool,
    pub blocks: Vec<ContentBlock>,
    /// Usage of the API call this record carries; see [`MessageUsage`]. Only assistant messages
    /// have it, and only the first record of a call that spans several records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<MessageUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentBlock {
    /// text | thinking | tool_use | tool_result | image
    pub kind: String,
    pub text: Option<String>,
    pub tool_name: Option<String>,
    pub tool_input: Option<serde_json::Value>,
    /// True when `text` was cut at the display limit.
    #[serde(default)]
    pub truncated: bool,
    /// Set on a `tool_result` whose full output Claude Code persisted to a file under the
    /// projects directory; see [`PersistedOutput`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persisted_output: Option<PersistedOutput>,
}

/// Payload of `read_persisted_output`: the file's text, capped at the display limit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedOutputText {
    pub text: String,
    pub truncated: bool,
    pub size: u64,
}

/// A tool result whose complete output lives in `projects/<dir>/<session>/tool-results/*.txt`.
/// The parser records the absolute path written into the transcript; the command layer
/// re-resolves it against the current projects directory and drops it when the file is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedOutput {
    /// Path relative to the Claude projects directory, `/`-separated (after resolution).
    pub path: String,
    /// File size in bytes (0 until resolved).
    pub size: u64,
    /// True when `ContentBlock.text` was replaced by the file's full content (export path).
    #[serde(default)]
    pub inlined: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStats {
    pub total_prompts: usize,
    pub total_projects: usize,
    pub total_sessions: usize,
    pub total_messages: usize,
    pub history_prompts: usize,
    pub conversation_prompts: usize,
    pub command_count: usize,
    pub first_use: i64,
    pub last_use: i64,
    pub by_day: Vec<DayCount>,
    pub by_hour: Vec<HourCount>,
    pub by_weekday: Vec<WeekdayCount>,
    pub top_projects: Vec<ProjectCount>,
    pub cli_versions: Vec<CliVersionInfo>,
    pub usage: UsageStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayCount {
    pub day: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HourCount {
    pub hour: u8,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeekdayCount {
    /// 0 = Monday, 6 = Sunday.
    pub weekday: u8,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCount {
    pub path: String,
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliVersionInfo {
    pub agent: Agent,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexMeta {
    pub built_at: i64,
    pub from_cache: bool,
    pub source_files: usize,
    pub reparsed_files: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexPhase {
    Scanning,
    Parsing,
    Assembling,
    Done,
}

/// Payload of the `index-progress` event emitted while an index builds.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexProgress {
    pub phase: IndexPhase,
    /// Files parsed so far in the `parsing` phase.
    pub done: usize,
    /// Files that need parsing in this build (0 while scanning).
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub preview: String,
    pub path: Option<String>,
    pub prompt_count: usize,
    pub folder_count: usize,
    pub day_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationExportResult {
    pub preview: String,
    pub path: Option<String>,
    pub message_count: usize,
}

/// One session picked for a batch export, addressed by agent + session ID.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub agent: Agent,
    pub session_id: String,
}

/// Payload of the `export-progress` event emitted while a batch export parses sessions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProgress {
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsExportResult {
    /// The merged Markdown file, or the folder holding one file per session plus index.md.
    pub path: String,
    pub merged: bool,
    pub session_count: usize,
    pub message_count: usize,
    /// Markdown files written; index.md is included in folder mode.
    pub file_count: usize,
}

// ----------------------------- Session import -----------------------------

/// One cloud project found in an import zip, keyed by the project's root `cwd`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProject {
    /// Directory name under `projects/` inside the zip.
    pub cloud_dir: String,
    /// Root working directory recorded in the sessions (decodes to `cloud_dir`); falls back
    /// to `cloud_dir` when no session line carries a cwd.
    pub cloud_cwd: String,
    pub session_count: usize,
    /// Suggested local working directory: a remembered mapping, else a local Claude project
    /// with the same folder name.
    pub suggested_local: Option<String>,
    /// `remembered` | `name` | null
    pub suggestion_source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportInspection {
    pub zip_path: String,
    pub projects: Vec<ImportProject>,
    pub session_count: usize,
    /// Entries outside `projects/<dir>/` (or junk such as `.DS_Store`) that will be ignored.
    pub skipped_entries: Vec<String>,
}

/// The user's mapping for one cloud project; `local_cwd` empty/null keeps the original path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMapping {
    pub cloud_cwd: String,
    #[serde(default)]
    pub local_cwd: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportAction {
    /// The session does not exist locally.
    Add,
    /// The local transcript is a prefix of the imported one, or only side files are missing.
    Update,
    /// Identical transcript and side files.
    SkipIdentical,
    /// The imported transcript is an older snapshot (a prefix of the local one).
    SkipOlder,
    /// Neither side is a prefix of the other, or a same-named side file differs.
    Conflict,
}

/// Line count and last record time of one side of a session, for the conflict dialog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSide {
    pub lines: usize,
    /// Unix milliseconds of the last record carrying a timestamp; 0 when none.
    pub last_timestamp: i64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedSession {
    pub session_id: String,
    pub cloud_dir: String,
    pub cloud_cwd: String,
    /// Directory name the session will be written to under the local projects directory.
    pub target_dir: String,
    /// Working directory the session will carry locally (rewritten when mapped).
    pub target_cwd: String,
    /// First user prompt of the imported transcript, for recognition.
    pub title: String,
    pub action: ImportAction,
    pub imported: SessionSide,
    pub local: Option<SessionSide>,
    /// Files in the side directory that will be written.
    pub side_files: usize,
    /// Directory name of another local project already holding a session with this ID.
    pub existing_elsewhere: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlanCounts {
    pub add: usize,
    pub update: usize,
    pub skip: usize,
    pub conflict: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlan {
    pub zip_path: String,
    pub sessions: Vec<PlannedSession>,
    pub counts: ImportPlanCounts,
    pub skipped_entries: Vec<String>,
}

/// The user's choice for one conflicting session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictDecision {
    pub cloud_dir: String,
    pub session_id: String,
    /// True keeps the local session untouched; false overwrites it with the imported one.
    pub keep_local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedProject {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub kept_local: usize,
    pub overwritten: usize,
    /// Transcript and side files written in total.
    pub files_written: usize,
    pub skipped_entries: Vec<String>,
    /// Local projects that received at least one written session.
    pub projects: Vec<ImportedProject>,
    pub index: IndexMeta,
}

// ----------------------------- External sessions -----------------------------

/// Which file of an external session: the detailed export (thinking, tool calls and results
/// included) or the brief one (dialogue only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalVariant {
    Full,
    Brief,
}

/// What the external session detail shows: everything, or the dialogue only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalView {
    Full,
    Dialogue,
}

/// One imported single-conversation Markdown export, merged from its detailed and brief files.
/// Conversation fields come from the primary file: the detailed one when present, else the brief.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSessionSummary {
    /// `{agent}-{sessionId}`, or `{agent}-md-{hash}` when the session ID is unusable as a path.
    pub id: String,
    pub agent: Agent,
    pub session_id: String,
    pub title: String,
    /// Project path as printed in the export (someone else's machine).
    pub project: String,
    pub started_at: i64,
    pub ended_at: i64,
    /// Messages parsed from the primary file.
    pub message_count: usize,
    /// True when the Markdown files were copied into the app data directory.
    pub kept: bool,
    pub has_full: bool,
    pub has_brief: bool,
    /// Unix milliseconds of the latest import into this entry.
    pub imported_at: i64,
    pub full_file_name: Option<String>,
    pub brief_file_name: Option<String>,
    pub git_branch: Option<String>,
    pub cli_version: Option<String>,
    /// Token and cost lines of the export's header, when it printed them.
    pub tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSessionList {
    /// Newest import first.
    pub sessions: Vec<ExternalSessionSummary>,
    /// Kept entries that could not be read back from the app data directory.
    pub load_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSessionDetail {
    pub summary: ExternalSessionSummary,
    /// The view actually returned (`dialogue` when only the brief file exists).
    pub view: ExternalView,
    pub detail: ConversationDetail,
}

/// Outcome of importing one Markdown file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalImportItem {
    pub path: String,
    pub file_name: String,
    /// Set when the file was rejected; the other fields are then empty.
    pub error: Option<String>,
    pub id: Option<String>,
    pub variant: Option<ExternalVariant>,
    /// True when the file replaced an earlier import of the same variant.
    pub replaced: bool,
    /// True when the entry is kept, so the file was also written to the app data directory.
    pub kept: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalImportResult {
    pub items: Vec<ExternalImportItem>,
}

// ----------------------------- Settings -----------------------------

/// Old four-field Claude settings remain valid because every new field defaults to empty.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsInput {
    pub claude_data_dir: String,
    pub codex_data_dir: String,
    /// Root shared by Antigravity CLI and Gemini CLI; empty means `~/.gemini`.
    pub gemini_data_dir: String,
    /// Grok Build TUI and Grok CLI; empty means `GROK_HOME`, then `~/.grok`.
    pub grok_data_dir: String,
    /// Old Cursor CLI chats and the agent transcripts; empty means `~/.cursor`.
    pub cursor_data_dir: String,
    /// The desktop app's data directory (still named `Cursor`); empty means the system's
    /// application data directory.
    pub cursor_app_data_dir: String,
    /// Legacy-compatible optional Claude path overrides.
    pub history_file: String,
    pub projects_dir: String,
    pub sessions_dir: String,
    /// Remembered import mappings: cloud root cwd (for example `/home/user/repo`) to the
    /// local working directory it was imported as. Confirmed on every import.
    pub import_path_mappings: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub claude_data_dir: String,
    pub codex_data_dir: String,
    #[serde(default)]
    pub gemini_data_dir: String,
    #[serde(default)]
    pub grok_data_dir: String,
    #[serde(default)]
    pub cursor_data_dir: String,
    #[serde(default)]
    pub cursor_app_data_dir: String,
    pub history_file: String,
    pub projects_dir: String,
    pub sessions_dir: String,
    #[serde(default)]
    pub import_path_mappings: std::collections::BTreeMap<String, String>,
    pub config_path: String,
    pub resolved: ResolvedPaths,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPaths {
    pub claude: ResolvedClaudePaths,
    pub codex: ResolvedCodexPaths,
    pub gemini: ResolvedGeminiPaths,
    pub grok: ResolvedGrokPaths,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedClaudePaths {
    pub history: String,
    pub projects: String,
    pub sessions: String,
    pub history_exists: bool,
    pub projects_exists: bool,
    pub sessions_exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedCodexPaths {
    pub root: String,
    pub history: String,
    pub sessions: String,
    pub archived_sessions: String,
    pub root_exists: bool,
    pub history_exists: bool,
    pub sessions_exists: bool,
    pub archived_sessions_exists: bool,
}

/// Where the Antigravity source reads: Antigravity CLI conversations and Gemini CLI sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedGeminiPaths {
    pub root: String,
    /// `antigravity-cli/brain`, one directory per Antigravity CLI conversation.
    pub antigravity_conversations: String,
    /// `tmp`, one directory per project with Gemini CLI sessions under `chats/`.
    pub gemini_cli_sessions: String,
    pub root_exists: bool,
    pub antigravity_conversations_exists: bool,
    pub gemini_cli_sessions_exists: bool,
}

/// Where the Grok Build source reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedGrokPaths {
    /// `~/.grok`: TUI 2.x sessions under `agent-host/sessions`, Grok CLI 1.x under `sessions`.
    pub grok_root: String,
    /// `~/.cursor`: old Cursor CLI chats and agent transcripts.
    pub cursor_root: String,
    /// The desktop app's `User/globalStorage/state.vscdb`.
    pub desktop_db: String,
    pub grok_root_exists: bool,
    pub cursor_root_exists: bool,
    pub desktop_db_exists: bool,
}

// ----------------------------- Token usage -----------------------------

/// Product-neutral token accounting. `reasoning_output` is a subset of `output` and
/// `cache_creation_1h` a subset of `cache_creation`; neither is added to a total twice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedUsage {
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    /// Cache writes billed at the 1-hour tier (Claude `cache_creation.ephemeral_1h_input_tokens`);
    /// the rest of `cache_creation` is the 5-minute tier. Always 0 for Codex.
    #[serde(default)]
    pub cache_creation_1h: u64,
    pub output: u64,
    pub reasoning_output: u64,
}

impl NormalizedUsage {
    pub const fn total_tokens_including_cache(self) -> u64 {
        self.uncached_input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
            .saturating_add(self.output)
    }

    /// Prompt size of the call: every input token, cached or not.
    pub const fn context_tokens(self) -> u64 {
        self.uncached_input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }

    /// Cache writes billed at the 5-minute tier.
    pub const fn cache_creation_5m(self) -> u64 {
        self.cache_creation.saturating_sub(self.cache_creation_1h)
    }

    pub const fn cache_hit_rate(self) -> Option<f64> {
        let denominator = self.uncached_input.saturating_add(self.cache_read);
        if denominator == 0 {
            None
        } else {
            Some(self.cache_read as f64 / denominator as f64)
        }
    }

    pub fn add_assign(&mut self, other: Self) {
        self.uncached_input = self.uncached_input.saturating_add(other.uncached_input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_creation = self.cache_creation.saturating_add(other.cache_creation);
        self.cache_creation_1h = self
            .cache_creation_1h
            .saturating_add(other.cache_creation_1h);
        self.output = self.output.saturating_add(other.output);
        self.reasoning_output = self.reasoning_output.saturating_add(other.reasoning_output);
    }
}

/// API-equivalent cost of one call or of a sum of calls, split the way the price list bills it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostParts {
    pub uncached_input: f64,
    pub cache_read: f64,
    pub cache_creation: f64,
    pub output: f64,
}

impl CostParts {
    pub fn total(self) -> f64 {
        self.uncached_input + self.cache_read + self.cache_creation + self.output
    }

    pub fn add_assign(&mut self, other: Self) {
        self.uncached_input += other.uncached_input;
        self.cache_read += other.cache_read;
        self.cache_creation += other.cache_creation;
        self.output += other.output;
    }
}

/// Usage of the API call a transcript record carries. A Claude call is written as one record per
/// content block, all repeating the same `message.id` and usage, so only its first record gets
/// this; a Codex `token_count` event lands on the assistant message that precedes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUsage {
    /// Fingerprint shared with the index (`UsageEntry.dedup_key`), so the call can be matched
    /// against the session's attributed calls.
    pub call_key: String,
    pub model: String,
    #[serde(flatten)]
    pub usage: NormalizedUsage,
    /// Reasoning effort as recorded (`xhigh`, `medium`, ...); `None` when not recorded.
    pub effort: Option<String>,
    /// `None` when the model has no known pricing.
    pub est_cost_usd: Option<f64>,
    /// False when the index attributes this call to another session: a fork/resume copied it
    /// here, and it is counted in the session that made it.
    pub attributed: bool,
    /// Usage estimated from the transcript, not recorded by the agent.
    #[serde(default)]
    pub estimated: bool,
    /// Priced at an approximate rate: the price list does not name the model.
    #[serde(default)]
    pub approx_price: bool,
}

/// One API call the index attributes to the session, for the detail view's timeline. Claude
/// sub-agent calls come from `<session>/subagents/*.jsonl` and have no message in the transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCall {
    pub call_key: String,
    pub timestamp: i64,
    pub model: String,
    #[serde(flatten)]
    pub usage: NormalizedUsage,
    /// Reasoning effort as recorded (`xhigh`, `medium`, ...); `None` when not recorded.
    pub effort: Option<String>,
    pub est_cost_usd: Option<f64>,
    pub subagent: bool,
    #[serde(default)]
    pub estimated: bool,
    #[serde(default)]
    pub approx_price: bool,
}

/// The tool card in the transcript that started a sub-agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnCard {
    pub message_uuid: String,
    pub block_index: usize,
}

/// One sub-agent file's calls within the session. Name and kind are kept as recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentUsage {
    pub id: String,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub calls: usize,
    #[serde(flatten)]
    pub usage: NormalizedUsage,
    pub total_tokens_including_cache: u64,
    /// `None` when any of its calls has no known price.
    pub est_cost_usd: Option<f64>,
    /// The call that started it, when its record names this sub-agent.
    pub card: Option<SpawnCard>,
}

/// The session's attributed calls split by model and, within a model, by reasoning effort.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModelUsage {
    pub model: String,
    /// The effort these calls share; `None` groups the calls that recorded none.
    pub effort: Option<String>,
    pub calls: usize,
    #[serde(flatten)]
    pub usage: NormalizedUsage,
    pub total_tokens_including_cache: u64,
    /// `None` when the model has no known pricing.
    pub est_cost_usd: Option<f64>,
    /// What the same calls would cost with every input token billed at the uncached rate.
    pub est_cost_no_cache_usd: Option<f64>,
    /// Any of these calls has estimated usage.
    #[serde(default)]
    pub estimated: bool,
    #[serde(default)]
    pub approx_price: bool,
}

/// Detail-view split of the usage the index attributes to one session. Token sums over `calls`
/// and over `by_model` both equal `ConversationDetail.usage`; costs cover known-price models only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBreakdown {
    /// In timestamp order, sub-agent calls included.
    pub calls: Vec<UsageCall>,
    /// One row per model and effort. Models are ordered by their total tokens, largest first;
    /// a model's rows stay together, in effort order (`minimal` → `max`, unrecorded last).
    pub by_model: Vec<SessionModelUsage>,
    pub cost_parts: CostParts,
    /// Known-model cost had nothing been cached (all input at the uncached rate).
    pub est_cost_no_cache_usd: f64,
    /// Calls present in this transcript that belong to another session (fork/resume copies).
    pub unattributed_calls: usize,
    /// One row per sub-agent file, most tokens first.
    #[serde(default)]
    pub by_subagent: Vec<SubagentUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStats {
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cache_creation_1h: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total_tokens_including_cache: u64,
    /// Known-model API-equivalent cost only.
    pub est_cost_usd: f64,
    pub unknown_model_tokens: u64,
    pub assistant_messages: usize,
    /// See [`SessionUsage::estimated_tokens`].
    #[serde(default)]
    pub estimated_tokens: u64,
    /// See [`SessionUsage::approx_price_tokens`].
    #[serde(default)]
    pub approx_price_tokens: u64,
    pub by_model: Vec<ModelUsage>,
    pub by_day: Vec<DayUsage>,
    pub by_project: Vec<ProjectUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub agent: Agent,
    pub model: String,
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cache_creation_1h: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total_tokens_including_cache: u64,
    pub messages: usize,
    pub est_cost_usd: Option<f64>,
    pub unknown_model_tokens: u64,
    /// Any of these calls has estimated usage.
    #[serde(default)]
    pub estimated: bool,
    #[serde(default)]
    pub approx_price: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayUsage {
    pub day: String,
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cache_creation_1h: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total_tokens_including_cache: u64,
    pub est_cost_usd: f64,
    pub unknown_model_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUsage {
    pub path: String,
    pub name: String,
    pub agents: Vec<Agent>,
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cache_creation_1h: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total_tokens_including_cache: u64,
    pub est_cost_usd: f64,
    pub unknown_model_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_total_includes_both_cache_categories_not_reasoning_twice() {
        let usage = NormalizedUsage {
            uncached_input: 100,
            cache_read: 40,
            cache_creation: 20,
            cache_creation_1h: 5,
            output: 30,
            reasoning_output: 10,
        };
        assert_eq!(usage.total_tokens_including_cache(), 190);
        assert_eq!(usage.context_tokens(), 160);
        assert_eq!(usage.cache_creation_5m(), 15);
        assert_eq!(usage.cache_hit_rate(), Some(40.0 / 140.0));
    }

    #[test]
    fn cache_tier_split_never_underflows_and_survives_old_json() {
        let malformed = NormalizedUsage {
            cache_creation: 3,
            cache_creation_1h: 9,
            ..NormalizedUsage::default()
        };
        assert_eq!(malformed.cache_creation_5m(), 0);
        let old: NormalizedUsage = serde_json::from_str(
            r#"{"uncachedInput":1,"cacheRead":2,"cacheCreation":3,"output":4,"reasoningOutput":0}"#,
        )
        .unwrap();
        assert_eq!(old.cache_creation_1h, 0);
        assert_eq!(old.cache_creation_5m(), 3);
    }

    #[test]
    fn message_usage_flattens_token_fields_next_to_call_metadata() {
        let usage = MessageUsage {
            call_key: "claude:id:msg_1".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            usage: NormalizedUsage {
                uncached_input: 1,
                cache_read: 2,
                cache_creation: 3,
                cache_creation_1h: 1,
                output: 4,
                reasoning_output: 0,
            },
            effort: Some("xhigh".to_string()),
            est_cost_usd: None,
            attributed: true,
            estimated: false,
            approx_price: false,
        };
        let json = serde_json::to_value(&usage).unwrap();
        assert_eq!(json["callKey"], "claude:id:msg_1");
        assert_eq!(json["cacheRead"], 2);
        assert_eq!(json["cacheCreation1h"], 1);
        assert!(json["estCostUsd"].is_null());
        assert_eq!(json["effort"], "xhigh");
        let back: MessageUsage = serde_json::from_value(json).unwrap();
        assert_eq!(back, usage);
    }

    #[test]
    fn zero_input_has_no_cache_hit_rate() {
        assert_eq!(NormalizedUsage::default().cache_hit_rate(), None);
    }
}
