//! Agent-aware incremental index construction and aggregation.

use crate::models::*;
use crate::parser::{self, ConvFileResult, RawPrompt, SubagentInfo, UsageEntry};
use crate::pricing;
use crate::state::DataPaths;
use crate::{antigravity_parser, codex_parser, gemini_parser, grok_parser, grok_usage};
use chrono::{Datelike, Local, TimeZone, Timelike};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const DEDUP_WINDOW_MS: i64 = 5 * 60 * 1000;
const CACHE_VERSION: u32 = 10;
/// Desktop sessions parsed over one database connection.
const DESKTOP_BATCH: usize = 64;
/// A desktop session waiting to be parsed: cache key, fingerprint, composer ID.
type DesktopSession = (String, FileFingerprint, String);

pub struct AppIndex {
    pub prompts: Vec<PromptEntry>,
    pub sessions: Vec<SessionSummary>,
    pub session_files: HashMap<(Agent, String), String>,
    /// Usage attributed per (agent, session id); see [`attribute_session_usage`].
    pub session_usage: HashMap<(Agent, String), SessionUsage>,
    /// Globally unique usage events (fork/resume copies removed), for on-demand range statistics.
    pub usage_events: Vec<UsageEntry>,
    /// Which session owns each entry of `usage_events`; see [`attribute_session_usage`].
    pub usage_ownership: UsageOwnership,
    /// CLI versions seen in Claude `sessions/*.json`, merged into every statistics view.
    pub claude_cli_versions: Vec<String>,
    projects_all: Vec<ProjectInfo>,
    projects_claude: Vec<ProjectInfo>,
    projects_codex: Vec<ProjectInfo>,
    projects_antigravity: Vec<ProjectInfo>,
    projects_grok: Vec<ProjectInfo>,
    stats_all: AppStats,
    stats_claude: AppStats,
    stats_codex: AppStats,
    stats_antigravity: AppStats,
    stats_grok: AppStats,
    pub source_files: usize,
    pub built_at: i64,
    pub from_cache: bool,
    pub reparsed_files: usize,
}

impl AppIndex {
    pub fn projects_for(&self, filter: AgentFilter) -> &[ProjectInfo] {
        match filter {
            AgentFilter::Claude => &self.projects_claude,
            AgentFilter::Codex => &self.projects_codex,
            AgentFilter::Antigravity => &self.projects_antigravity,
            AgentFilter::Grok => &self.projects_grok,
            AgentFilter::All => &self.projects_all,
        }
    }

    pub fn stats_for(&self, filter: AgentFilter) -> &AppStats {
        match filter {
            AgentFilter::Claude => &self.stats_claude,
            AgentFilter::Codex => &self.stats_codex,
            AgentFilter::Antigravity => &self.stats_antigravity,
            AgentFilter::Grok => &self.stats_grok,
            AgentFilter::All => &self.stats_all,
        }
    }

    /// Every call attributed to one session in `usage_events` order (by timestamp), each with
    /// the sub-agent whose file it came from (`None` for the session's own). Adds up to
    /// `session_usage`.
    pub fn session_calls(
        &self,
        agent: Agent,
        session_id: &str,
    ) -> Vec<(&UsageEntry, Option<&SubagentInfo>)> {
        self.usage_ownership
            .calls(&self.usage_events, agent, session_id)
    }
}

/// Owner of every entry in `AppIndex::usage_events`, built by [`attribute_session_usage`].
#[derive(Default)]
pub struct UsageOwnership {
    /// Parallel to `usage_events`: index into `sessions`.
    owner: Vec<u32>,
    /// Parallel to `usage_events`: index into `subagents` of the sub-agent file the event came
    /// from, `u32::MAX` for the owning session's own file.
    subagent: Vec<u32>,
    sessions: Vec<(Agent, String)>,
    session_slots: HashMap<(Agent, String), u32>,
    subagents: Vec<SubagentInfo>,
    subagent_slots: HashMap<(Agent, String), u32>,
}

impl UsageOwnership {
    fn new(events: usize) -> Self {
        Self {
            owner: vec![u32::MAX; events],
            subagent: vec![u32::MAX; events],
            sessions: Vec::new(),
            session_slots: HashMap::new(),
            subagents: Vec::new(),
            subagent_slots: HashMap::new(),
        }
    }

    /// Slot of a sub-agent file, keyed by its id; copies of one file share the first one's.
    fn subagent_slot(&mut self, agent: Agent, info: SubagentInfo) -> u32 {
        let key = (agent, info.id.clone());
        if let Some(slot) = self.subagent_slots.get(&key) {
            return *slot;
        }
        let slot = self.subagents.len() as u32;
        self.subagents.push(info);
        self.subagent_slots.insert(key, slot);
        slot
    }

    fn slot(&mut self, agent: Agent, session_id: &str) -> u32 {
        let key = (agent, session_id.to_string());
        if let Some(slot) = self.session_slots.get(&key) {
            return *slot;
        }
        let slot = self.sessions.len() as u32;
        self.sessions.push(key.clone());
        self.session_slots.insert(key, slot);
        slot
    }

    /// The entries of `events` (the list this ownership was built for) one session owns, in
    /// list order, each with the sub-agent it came from.
    pub fn calls<'a>(
        &'a self,
        events: &'a [UsageEntry],
        agent: Agent,
        session_id: &str,
    ) -> Vec<(&'a UsageEntry, Option<&'a SubagentInfo>)> {
        let Some(slot) = self.session_slots.get(&(agent, session_id.to_string())) else {
            return Vec::new();
        };
        self.owner
            .iter()
            .enumerate()
            .filter(|(_, owner)| *owner == slot)
            .filter_map(|(index, _)| {
                let subagent = self.subagents.get(self.subagent[index] as usize);
                events.get(index).map(|event| (event, subagent))
            })
            .collect()
    }
}

// ----------------------------- File cache -----------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FileFingerprint {
    mtime_ns: u64,
    len: u64,
}

impl FileFingerprint {
    fn is_present(self) -> bool {
        self.mtime_ns > 0 || self.len > 0
    }

    fn read(path: &Path) -> Self {
        fs::metadata(path)
            .ok()
            .map(|metadata| Self {
                mtime_ns: metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos().min(u128::from(u64::MAX)) as u64)
                    .unwrap_or(0),
                len: metadata.len(),
            })
            .unwrap_or(Self {
                mtime_ns: 0,
                len: 0,
            })
    }
}

#[derive(Serialize, Deserialize)]
struct HistoryCache {
    agent: Agent,
    fingerprint: FileFingerprint,
    prompts: Vec<RawPrompt>,
}

#[derive(Serialize, Deserialize)]
struct FileCache {
    agent: Agent,
    fingerprint: FileFingerprint,
    conv: ConvFileResult,
}

#[derive(Serialize, Deserialize)]
struct CacheV5 {
    version: u32,
    /// Key is `agent:absolute-path`, so changing roots cannot cross-contaminate records.
    histories: HashMap<String, HistoryCache>,
    files: HashMap<String, FileCache>,
}

impl CacheV5 {
    fn empty() -> Self {
        Self {
            version: CACHE_VERSION,
            histories: HashMap::new(),
            files: HashMap::new(),
        }
    }
}

fn cache_key(agent: Agent, path: &Path) -> String {
    format!("{}:{}", agent.as_str(), path.to_string_lossy())
}

fn read_cache(path: &Path) -> Option<CacheV5> {
    let file = File::open(path).ok()?;
    let cache: CacheV5 = serde_json::from_reader(BufReader::new(file)).ok()?;
    (cache.version == CACHE_VERSION).then_some(cache)
}

fn write_cache(path: &Path, cache: &CacheV5) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let temporary = path.with_extension("json.tmp");
    let written = File::create(&temporary).ok().and_then(|file| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, cache).ok()?;
        writer.flush().ok()
    });
    if written.is_some() {
        if fs::rename(&temporary, path).is_err() {
            let _ = fs::remove_file(&temporary);
        }
    } else {
        let _ = fs::remove_file(&temporary);
    }
}

#[derive(Clone)]
struct FileSpec {
    agent: Agent,
    path: PathBuf,
    /// Set when the file's own metadata does not show changes: Grok Build session directories
    /// and desktop sessions, which share one database.
    fingerprint: Option<FileFingerprint>,
}

/// Progress callback invoked from parser worker threads while an index builds.
pub type ProgressFn<'a> = &'a (dyn Fn(IndexProgress) + Sync);

fn no_progress(_: IndexProgress) {}

pub fn load_or_build(paths: &DataPaths, cache_path: Option<&Path>) -> AppIndex {
    build(paths, cache_path, false, &no_progress)
}

pub fn build_and_cache(paths: &DataPaths, cache_path: Option<&Path>) -> AppIndex {
    build(paths, cache_path, true, &no_progress)
}

/// Build the index, reusing the cache unless `force` is set, and report progress as files parse.
pub fn build_with_progress(
    paths: &DataPaths,
    cache_path: Option<&Path>,
    force: bool,
    progress: ProgressFn,
) -> AppIndex {
    build(paths, cache_path, force, progress)
}

fn build(
    paths: &DataPaths,
    cache_path: Option<&Path>,
    force: bool,
    progress: ProgressFn,
) -> AppIndex {
    progress(IndexProgress {
        phase: IndexPhase::Scanning,
        done: 0,
        total: 0,
    });
    let specs = collect_source_files(paths);
    let mut old = if force {
        CacheV5::empty()
    } else {
        cache_path
            .and_then(read_cache)
            .unwrap_or_else(CacheV5::empty)
    };

    let mut history_specs = vec![
        (Agent::Claude, paths.claude.history.clone()),
        (Agent::Codex, paths.codex.history.clone()),
        (Agent::Antigravity, paths.gemini.antigravity_history.clone()),
    ];
    history_specs.extend(
        grok_parser::history_files(&paths.grok)
            .into_iter()
            .map(|path| (Agent::Grok, path)),
    );
    let mut histories = HashMap::new();
    let mut history_changed = false;
    for (agent, path) in history_specs {
        let path = path.as_path();
        let key = cache_key(agent, path);
        let fingerprint = FileFingerprint::read(path);
        let cached = old.histories.remove(&key);
        let prompts = match cached {
            Some(record)
                if !force && record.agent == agent && record.fingerprint == fingerprint =>
            {
                record.prompts
            }
            _ => {
                history_changed = true;
                match agent {
                    Agent::Claude => parser::parse_history(path),
                    Agent::Codex => codex_parser::parse_history(path),
                    Agent::Antigravity => antigravity_parser::parse_history(path),
                    Agent::Grok => grok_parser::parse_history(path),
                }
            }
        };
        histories.insert(
            key,
            HistoryCache {
                agent,
                fingerprint,
                prompts,
            },
        );
    }

    let mut files = HashMap::with_capacity(specs.len());
    let mut to_parse = Vec::new();
    for spec in specs {
        let key = cache_key(spec.agent, &spec.path);
        let fingerprint = spec
            .fingerprint
            .unwrap_or_else(|| FileFingerprint::read(&spec.path));
        match old.files.remove(&key) {
            Some(record)
                if !force && record.agent == spec.agent && record.fingerprint == fingerprint =>
            {
                files.insert(key, record);
            }
            _ => to_parse.push((key, fingerprint, spec)),
        }
    }

    let reparsed_files = to_parse.len();
    progress(IndexProgress {
        phase: IndexPhase::Parsing,
        done: 0,
        total: reparsed_files,
    });
    for (key, fingerprint, conv) in parse_files_parallel(to_parse, progress) {
        files.insert(
            key,
            FileCache {
                agent: conv.agent,
                fingerprint,
                conv,
            },
        );
    }

    let removed_any = !old.files.is_empty() || !old.histories.is_empty();
    let from_cache = !force && !history_changed && reparsed_files == 0 && !removed_any;
    let cache = CacheV5 {
        version: CACHE_VERSION,
        histories,
        files,
    };
    if force || history_changed || reparsed_files > 0 || removed_any {
        if let Some(path) = cache_path {
            write_cache(path, &cache);
        }
    }
    progress(IndexProgress {
        phase: IndexPhase::Assembling,
        done: reparsed_files,
        total: reparsed_files,
    });
    let index = assemble_index(paths, cache, from_cache, reparsed_files);
    progress(IndexProgress {
        phase: IndexPhase::Done,
        done: reparsed_files,
        total: reparsed_files,
    });
    index
}

type ParsedFile = (String, FileFingerprint, ConvFileResult);

/// Parse files in parallel. Grok Build desktop sessions of one database are parsed in batches
/// that share a connection.
fn parse_files_parallel(
    items: Vec<(String, FileFingerprint, FileSpec)>,
    progress: ProgressFn,
) -> Vec<ParsedFile> {
    let total = items.len();
    let finished = AtomicUsize::new(0);
    let report = |count: usize| {
        let done = finished.fetch_add(count, Ordering::Relaxed) + count;
        progress(IndexProgress {
            phase: IndexPhase::Parsing,
            done,
            total,
        });
    };

    let mut files = Vec::new();
    let mut desktop: HashMap<PathBuf, Vec<DesktopSession>> = HashMap::new();
    for (key, fingerprint, spec) in items {
        match (spec.agent, grok_parser::desktop_session(&spec.path)) {
            (Agent::Grok, Some((db, id))) => {
                desktop.entry(db).or_default().push((key, fingerprint, id));
            }
            _ => files.push((key, fingerprint, spec)),
        }
    }
    let batches: Vec<(PathBuf, Vec<DesktopSession>)> = desktop
        .into_iter()
        .flat_map(|(db, sessions)| {
            sessions
                .chunks(DESKTOP_BATCH)
                .map(|chunk| (db.clone(), chunk.to_vec()))
                .collect::<Vec<_>>()
        })
        .collect();

    let mut parsed: Vec<ParsedFile> = files
        .into_par_iter()
        .filter_map(|(key, fingerprint, spec)| {
            let result = match spec.agent {
                Agent::Claude => parser::parse_conversation_file(&spec.path),
                Agent::Codex => codex_parser::parse_rollout_file(&spec.path),
                Agent::Antigravity => antigravity_parser::parse_file(&spec.path),
                Agent::Grok => grok_parser::parse_file(&spec.path),
            };
            report(1);
            result.map(|result| (key, fingerprint, result))
        })
        .collect();
    parsed.extend(
        batches
            .into_par_iter()
            .flat_map_iter(|(db, chunk)| {
                let ids: Vec<String> = chunk.iter().map(|(_, _, id)| id.clone()).collect();
                let results = grok_parser::parse_desktop_batch(&db, &ids);
                report(chunk.len());
                chunk
                    .into_iter()
                    .zip(results)
                    .filter_map(|((key, fingerprint, _), result)| {
                        result.map(|result| (key, fingerprint, result))
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>(),
    );
    parsed
}

fn collect_source_files(paths: &DataPaths) -> Vec<FileSpec> {
    let mut files = Vec::new();
    collect_jsonl_recursive(&paths.claude.projects, false, Agent::Claude, &mut files);
    collect_jsonl_recursive(&paths.codex.sessions, true, Agent::Codex, &mut files);
    collect_jsonl_recursive(
        &paths.codex.archived_sessions,
        false,
        Agent::Codex,
        &mut files,
    );
    collect_antigravity_files(paths, &mut files);
    files.extend(
        grok_parser::collect_files(&paths.grok)
            .into_iter()
            .map(|file| FileSpec {
                agent: Agent::Grok,
                path: file.path,
                fingerprint: file
                    .signature
                    .map(|(mtime_ns, len)| FileFingerprint { mtime_ns, len }),
            }),
    );
    files.sort_by(|left, right| {
        left.agent
            .cmp(&right.agent)
            .then_with(|| left.path.cmp(&right.path))
    });
    files
}

fn collect_jsonl_recursive(
    directory: &Path,
    require_rollout_prefix: bool,
    agent: Agent,
    files: &mut Vec<FileSpec>,
) {
    if !directory.is_dir() {
        return;
    }
    for entry in walkdir::WalkDir::new(directory)
        .into_iter()
        .filter_map(Result::ok)
    {
        let path = entry.path();
        let is_jsonl = path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl");
        let allowed_name = !require_rollout_prefix
            || path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("rollout-"));
        if is_jsonl && allowed_name {
            files.push(FileSpec {
                agent,
                path: path.to_path_buf(),
                fingerprint: None,
            });
        }
    }
}

/// Antigravity CLI: one transcript per conversation under `brain/`. Gemini CLI: the session
/// files under each project's `tmp/<dir>/chats/`.
fn collect_antigravity_files(paths: &DataPaths, files: &mut Vec<FileSpec>) {
    if let Ok(entries) = fs::read_dir(&paths.gemini.antigravity_brain) {
        for entry in entries.flatten() {
            if let Some(path) = antigravity_parser::transcript_for(&entry.path()) {
                files.push(FileSpec {
                    agent: Agent::Antigravity,
                    path,
                    fingerprint: None,
                });
            }
        }
    }
    let Ok(projects) = fs::read_dir(&paths.gemini.gemini_tmp) else {
        return;
    };
    for project in projects.flatten() {
        let chats = project.path().join("chats");
        if !chats.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&chats)
            .max_depth(2)
            .into_iter()
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if path.is_file() && gemini_parser::is_session_file(path, &chats) {
                files.push(FileSpec {
                    agent: Agent::Antigravity,
                    path: path.to_path_buf(),
                    fingerprint: None,
                });
            }
        }
    }
}

// ----------------------------- Assembly -----------------------------

fn assemble_index(
    paths: &DataPaths,
    cache: CacheV5,
    from_cache: bool,
    reparsed_files: usize,
) -> AppIndex {
    let source_files = source_file_count(&cache);
    let mut histories: Vec<RawPrompt> = cache
        .histories
        .into_values()
        .flat_map(|history| history.prompts)
        .collect();
    let mut conv: Vec<ConvFileResult> = cache
        .files
        .into_values()
        .map(|record| record.conv)
        .collect();
    conv.sort_by(|left, right| {
        left.agent
            .cmp(&right.agent)
            .then_with(|| left.path.cmp(&right.path))
    });

    drop_shadowed_grok_transcripts(&mut conv);
    resolve_missing_claude_projects(&histories, &mut conv);
    associate_codex_history(&mut histories, &conv);
    resolve_antigravity_projects(paths, &mut histories, &mut conv);
    resolve_grok_sessions(paths, &mut histories, &mut conv);
    apply_grok_overhead(&mut conv);

    let mut prompts = merge_prompts(histories, &conv);
    let winners = session_winners(paths, &conv);
    let usage_events = collect_unique_events(&conv);
    let (session_usage, usage_ownership) = attribute_session_usage(&conv, &usage_events);
    let sessions = build_sessions(&winners, &session_usage);
    let session_files = winners
        .iter()
        .map(|result| {
            (
                (result.agent, result.session_id.clone()),
                result.path.to_string_lossy().to_string(),
            )
        })
        .collect();
    let present_sessions: HashSet<(Agent, &str)> = winners
        .iter()
        .map(|result| (result.agent, result.session_id.as_str()))
        .collect();
    for prompt in &mut prompts {
        prompt.has_conversation = prompt
            .session_id
            .as_deref()
            .is_some_and(|session_id| present_sessions.contains(&(prompt.agent, session_id)));
    }

    let projects_all = aggregate_projects(&prompts, &sessions, AgentFilter::All);
    let projects_claude = aggregate_projects(&prompts, &sessions, AgentFilter::Claude);
    let projects_codex = aggregate_projects(&prompts, &sessions, AgentFilter::Codex);
    let projects_antigravity = aggregate_projects(&prompts, &sessions, AgentFilter::Antigravity);
    let projects_grok = aggregate_projects(&prompts, &sessions, AgentFilter::Grok);
    let extra_claude_versions = collect_claude_session_versions(&paths.claude.sessions);
    let stats_all = compute_stats(
        &prompts,
        &sessions,
        &usage_events,
        AgentFilter::All,
        &extra_claude_versions,
        None,
    );
    let stats_claude = compute_stats(
        &prompts,
        &sessions,
        &usage_events,
        AgentFilter::Claude,
        &extra_claude_versions,
        None,
    );
    let stats_codex = compute_stats(
        &prompts,
        &sessions,
        &usage_events,
        AgentFilter::Codex,
        &extra_claude_versions,
        None,
    );
    let stats_antigravity = compute_stats(
        &prompts,
        &sessions,
        &usage_events,
        AgentFilter::Antigravity,
        &extra_claude_versions,
        None,
    );
    let stats_grok = compute_stats(
        &prompts,
        &sessions,
        &usage_events,
        AgentFilter::Grok,
        &extra_claude_versions,
        None,
    );

    AppIndex {
        prompts,
        sessions,
        session_files,
        session_usage,
        usage_events,
        usage_ownership,
        claude_cli_versions: extra_claude_versions,
        projects_all,
        projects_claude,
        projects_codex,
        projects_antigravity,
        projects_grok,
        stats_all,
        stats_claude,
        stats_codex,
        stats_antigravity,
        stats_grok,
        source_files,
        built_at: now_ms(),
        from_cache,
        reparsed_files,
    }
}

/// History files that exist, plus session files; a database counts once however many desktop
/// sessions it holds.
fn source_file_count(cache: &CacheV5) -> usize {
    let histories = cache
        .histories
        .values()
        .filter(|history| history.fingerprint.is_present())
        .count();
    let files: HashSet<PathBuf> = cache
        .files
        .values()
        .map(|record| grok_parser::file_on_disk(&record.conv.path))
        .collect();
    histories + files.len()
}

/// Grok Build agent transcripts only stand in for sessions no database holds.
fn drop_shadowed_grok_transcripts(conv: &mut Vec<ConvFileResult>) {
    let stored: HashSet<String> = conv
        .iter()
        .filter(|result| result.agent == Agent::Grok && !grok_parser::is_transcript(&result.path))
        .map(|result| result.session_id.clone())
        .collect();
    conv.retain(|result| {
        result.agent != Agent::Grok
            || !grok_parser::is_transcript(&result.path)
            || !stored.contains(&result.session_id)
    });
}

/// Grok Build: mark desktop sessions their parent lists as sub-agents, give sessions without a
/// working directory one (prompt history, the desktop window they were started in, the old
/// Cursor CLI's md5-named directory, the transcript directory's slug, then the parent's), and
/// give prompt-history lines their session's project.
fn resolve_grok_sessions(
    paths: &DataPaths,
    history: &mut [RawPrompt],
    conv: &mut [ConvFileResult],
) {
    let mut parent_of: HashMap<String, String> = HashMap::new();
    for result in conv.iter().filter(|result| result.agent == Agent::Grok) {
        for child in &result.child_session_ids {
            if *child != result.session_id {
                parent_of
                    .entry(child.clone())
                    .or_insert_with(|| result.session_id.clone());
            }
        }
    }
    for result in conv.iter_mut().filter(|result| result.agent == Agent::Grok) {
        if let Some(parent) = parent_of.get(&result.session_id) {
            result.is_subagent = true;
            if result.parent_session_id.is_none() {
                result.parent_session_id = Some(parent.clone());
            }
        }
        if result.is_subagent && result.subagent_info.is_none() {
            result.subagent_info = Some(SubagentInfo {
                id: result.session_id.clone(),
                ..SubagentInfo::default()
            });
        }
    }

    let by_session: HashMap<String, String> = history
        .iter()
        .filter(|prompt| prompt.agent == Agent::Grok && !prompt.project.is_empty())
        .filter_map(|prompt| Some((prompt.session_id.clone()?, prompt.project.clone())))
        .collect();
    let missing = |result: &ConvFileResult| result.agent == Agent::Grok && result.project.is_none();
    for result in conv.iter_mut().filter(|result| missing(result)) {
        result.project = by_session.get(&result.session_id).cloned();
    }
    let desktop_missing = conv
        .iter()
        .any(|result| missing(result) && grok_parser::desktop_session(&result.path).is_some());
    if desktop_missing {
        let workspaces = grok_parser::desktop_workspaces(&paths.grok);
        for result in conv.iter_mut().filter(|result| missing(result)) {
            result.project = workspaces.get(&result.session_id).cloned();
        }
    }
    if conv.iter().any(missing) {
        let known: HashSet<String> = history
            .iter()
            .map(|prompt| prompt.project.clone())
            .chain(conv.iter().filter_map(|result| result.project.clone()))
            .filter(|project| !project.is_empty())
            .collect();
        let by_hash: HashMap<String, &String> = known
            .iter()
            .map(|project| (grok_parser::cursor_cli_hash(project), project))
            .collect();
        let by_slug: HashMap<String, &String> = known
            .iter()
            .map(|project| (grok_parser::slug_key(project), project))
            .collect();
        for result in conv.iter_mut().filter(|result| missing(result)) {
            let project = grok_parser::cursor_cli_project_hash(&result.path)
                .and_then(|hash| by_hash.get(&hash))
                .or_else(|| {
                    grok_parser::transcript_project_slug(&result.path)
                        .and_then(|slug| by_slug.get(&grok_parser::slug_key(&slug)))
                });
            result.project = project.map(|project| (*project).clone());
        }
    }
    let parents: HashMap<String, String> = conv
        .iter()
        .filter(|result| result.agent == Agent::Grok)
        .filter_map(|result| Some((result.session_id.clone(), result.project.clone()?)))
        .collect();
    for result in conv
        .iter_mut()
        .filter(|result| missing(result) && result.is_subagent)
    {
        result.project = result
            .parent_session_id
            .as_ref()
            .and_then(|parent| parents.get(parent))
            .cloned();
    }

    for result in conv.iter_mut().filter(|result| result.agent == Agent::Grok) {
        let Some(project) = result.project.clone().filter(|project| !project.is_empty()) else {
            continue;
        };
        for prompt in &mut result.user_prompts {
            if prompt.project.is_empty() {
                prompt.project = project.clone();
            }
        }
        for usage in &mut result.usage_entries {
            if usage.project.is_empty() {
                usage.project = project.clone();
            }
        }
    }
    let sessions: HashMap<&str, &str> = conv
        .iter()
        .filter(|result| result.agent == Agent::Grok)
        .filter_map(|result| {
            let project = result
                .project
                .as_deref()
                .filter(|project| !project.is_empty())?;
            Some((result.session_id.as_str(), project))
        })
        .collect();
    for prompt in history
        .iter_mut()
        .filter(|prompt| prompt.agent == Agent::Grok)
    {
        if let Some(project) = prompt
            .session_id
            .as_deref()
            .and_then(|session_id| sessions.get(session_id))
        {
            prompt.project = (*project).to_string();
        }
    }
}

/// Estimated Grok Build calls of sessions that recorded no fixed prompt overhead (system prompt,
/// tool definitions) get the median overhead the source's other sessions recorded, or that of
/// all Grok Build sessions when the source has none.
fn apply_grok_overhead(conv: &mut [ConvFileResult]) {
    let mut by_source: HashMap<String, Vec<u64>> = HashMap::new();
    let mut all = Vec::new();
    for result in conv.iter().filter(|result| result.agent == Agent::Grok) {
        if let Some(sample) = result.overhead_sample {
            by_source
                .entry(result.source.clone().unwrap_or_default())
                .or_default()
                .push(sample);
            all.push(sample);
        }
    }
    let Some(fallback) = median(&mut all) else {
        return;
    };
    let medians: HashMap<String, u64> = by_source
        .into_iter()
        .filter_map(|(source, mut samples)| median(&mut samples).map(|value| (source, value)))
        .collect();
    for result in conv.iter_mut().filter(|result| result.agent == Agent::Grok) {
        let overhead = result
            .source
            .as_ref()
            .and_then(|source| medians.get(source))
            .copied()
            .unwrap_or(fallback);
        for entry in result
            .usage_entries
            .iter_mut()
            .filter(|entry| entry.estimated && entry.overhead_missing)
        {
            grok_usage::add_overhead(&mut entry.usage, overhead, entry.cache_miss);
            entry.overhead_missing = false;
        }
    }
}

fn median(values: &mut [u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    Some(values[values.len() / 2])
}

fn resolve_missing_claude_projects(history: &[RawPrompt], conv: &mut [ConvFileResult]) {
    let mut paths = HashSet::new();
    for prompt in history
        .iter()
        .filter(|prompt| prompt.agent == Agent::Claude)
    {
        if !prompt.project.is_empty() {
            paths.insert(prompt.project.clone());
        }
    }
    for result in conv.iter().filter(|result| result.agent == Agent::Claude) {
        if let Some(path) = result.project.as_ref().filter(|path| !path.is_empty()) {
            paths.insert(path.clone());
        }
    }
    let decoded: HashMap<String, String> = paths
        .into_iter()
        .map(|path| (encode_claude_project_dir(&path), path))
        .collect();

    for result in conv
        .iter_mut()
        .filter(|result| result.agent == Agent::Claude && result.project.is_none())
    {
        let directory = result
            .path
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let project = decoded.get(&directory).cloned().unwrap_or(directory);
        result.project = Some(project.clone());
        for prompt in &mut result.user_prompts {
            if prompt.project.is_empty() {
                prompt.project = project.clone();
            }
        }
        for usage in &mut result.usage_entries {
            if usage.project.is_empty() {
                usage.project = project.clone();
            }
        }
    }
}

/// Claude Code names each project directory by replacing every non-alphanumeric character of
/// the cwd with `-`: `/Users/me/我的项目` becomes `-Users-me-----` and `C:\work` becomes `C--work`.
pub(crate) fn encode_claude_project_dir(path: &str) -> String {
    path.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect()
}

/// Give Codex history prompts their session's project and drop the ones a sub-agent sent.
/// Sub-agents can share the root conversation's id, so a root rollout decides for that id.
fn associate_codex_history(history: &mut Vec<RawPrompt>, conv: &[ConvFileResult]) {
    let mut sessions: HashMap<&str, (&str, bool)> = HashMap::new();
    for result in conv.iter().filter(|result| result.agent == Agent::Codex) {
        let id = result.session_id.as_str();
        if result.is_subagent && sessions.get(id).is_some_and(|(_, subagent)| !subagent) {
            continue;
        }
        sessions.insert(
            id,
            (result.project.as_deref().unwrap_or(""), result.is_subagent),
        );
    }
    history.retain_mut(|prompt| {
        if prompt.agent != Agent::Codex {
            return true;
        }
        let Some(session_id) = prompt.session_id.as_deref() else {
            return true;
        };
        match sessions.get(session_id) {
            Some((_, true)) => false,
            Some((project, false)) => {
                prompt.project = (*project).to_string();
                true
            }
            None => true,
        }
    });
}

/// Antigravity CLI transcripts carry no working directory. Take it from `history.jsonl` by
/// conversation ID, else from a history line with the same prompt text within the dedup window
/// (a conversation's first input is logged before it has an ID), else from
/// `cache/last_conversations.json`; sub-agents inherit their parent's. Gemini CLI sessions in an
/// old hash-named directory are matched against every known working directory.
fn resolve_antigravity_projects(
    paths: &DataPaths,
    history: &mut [RawPrompt],
    conv: &mut [ConvFileResult],
) {
    let mut by_session: HashMap<String, String> = history
        .iter()
        .filter(|prompt| prompt.agent == Agent::Antigravity && !prompt.project.is_empty())
        .filter_map(|prompt| {
            prompt
                .session_id
                .clone()
                .map(|session_id| (session_id, prompt.project.clone()))
        })
        .collect();
    let last_conversations: Option<serde_json::Map<String, serde_json::Value>> =
        fs::read_to_string(&paths.gemini.antigravity_last_conversations)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
    for (workspace, session_id) in last_conversations.into_iter().flatten() {
        if let Some(session_id) = session_id.as_str() {
            by_session
                .entry(session_id.to_string())
                .or_insert_with(|| antigravity_parser::workspace_path(&workspace));
        }
    }

    for result in conv.iter_mut().filter(|result| {
        result.agent == Agent::Antigravity && result.project.is_none() && !result.is_subagent
    }) {
        if let Some(project) = by_session.get(&result.session_id) {
            result.project = Some(project.clone());
            continue;
        }
        let matched = result.user_prompts.iter().find_map(|prompt| {
            history.iter().position(|line| {
                line.agent == Agent::Antigravity
                    && line.session_id.is_none()
                    && !line.project.is_empty()
                    && line.text == prompt.text
                    && (line.timestamp - prompt.timestamp).abs() <= DEDUP_WINDOW_MS
            })
        });
        if let Some(position) = matched {
            let line = &mut history[position];
            line.session_id = Some(result.session_id.clone());
            result.project = Some(line.project.clone());
        }
    }

    let parents: HashMap<String, String> = conv
        .iter()
        .filter(|result| result.agent == Agent::Antigravity)
        .filter_map(|result| {
            result
                .project
                .clone()
                .map(|project| (result.session_id.clone(), project))
        })
        .collect();
    for result in conv.iter_mut().filter(|result| {
        result.agent == Agent::Antigravity && result.project.is_none() && result.is_subagent
    }) {
        result.project = result
            .parent_session_id
            .as_ref()
            .and_then(|parent| parents.get(parent))
            .cloned();
    }

    if conv
        .iter()
        .any(|result| result.project.is_none() && result.project_hash.is_some())
    {
        let known: HashSet<String> = history
            .iter()
            .map(|prompt| prompt.project.clone())
            .chain(conv.iter().filter_map(|result| result.project.clone()))
            .filter(|project| !project.is_empty())
            .collect();
        let by_hash: HashMap<String, String> = known
            .into_iter()
            .map(|project| (gemini_parser::project_hash(&project), project))
            .collect();
        for result in conv.iter_mut().filter(|result| result.project.is_none()) {
            if let Some(project) = result
                .project_hash
                .as_ref()
                .and_then(|hash| by_hash.get(hash))
            {
                result.project = Some(project.clone());
            }
        }
    }

    for result in conv
        .iter_mut()
        .filter(|result| result.agent == Agent::Antigravity)
    {
        let Some(project) = result.project.clone() else {
            continue;
        };
        for prompt in &mut result.user_prompts {
            if prompt.project.is_empty() {
                prompt.project = project.clone();
            }
        }
        for usage in &mut result.usage_entries {
            if usage.project.is_empty() {
                usage.project = project.clone();
            }
        }
    }
}

// ----------------------------- Prompts and sessions -----------------------------

fn merge_prompts(history: Vec<RawPrompt>, conv: &[ConvFileResult]) -> Vec<PromptEntry> {
    let mut all = history;
    all.extend(
        conv.iter()
            .filter(|result| !result.is_subagent)
            .flat_map(|result| result.user_prompts.iter().cloned()),
    );
    let mut groups: HashMap<(Agent, String, String), Vec<RawPrompt>> = HashMap::new();
    for prompt in all.into_iter().filter(|prompt| !prompt.text.is_empty()) {
        groups
            .entry((prompt.agent, prompt.project.clone(), prompt.text.clone()))
            .or_default()
            .push(prompt);
    }

    let mut entries = Vec::new();
    for ((agent, project, text), mut items) in groups {
        items.sort_by_key(|item| item.timestamp);
        let mut start = 0usize;
        while start < items.len() {
            let base_ts = items[start].timestamp;
            let mut end = start;
            let mut history_seen = false;
            let mut conversation_seen = false;
            let mut session_id = None;
            let mut git_branch = None;
            let mut pasted_count = 0usize;
            while end < items.len()
                && items[end].timestamp.saturating_sub(base_ts) <= DEDUP_WINDOW_MS
            {
                let item = &items[end];
                history_seen |= item.from_history;
                conversation_seen |= !item.from_history;
                if item.session_id.is_some() && (!item.from_history || session_id.is_none()) {
                    session_id = item.session_id.clone();
                }
                if git_branch.is_none() {
                    git_branch = item.git_branch.clone();
                }
                pasted_count = pasted_count.max(item.pasted_count);
                end += 1;
            }
            let origin = match (history_seen, conversation_seen) {
                (true, true) => PromptOrigin::Both,
                (true, false) => PromptOrigin::History,
                _ => PromptOrigin::Conversation,
            };
            entries.push(PromptEntry {
                id: make_prompt_id(agent, &project, base_ts, &text),
                agent,
                text: text.clone(),
                project: project.clone(),
                timestamp: base_ts,
                origin,
                session_id,
                has_conversation: false,
                git_branch,
                is_command: text.starts_with('/'),
                pasted_count,
                char_count: text.chars().count(),
            });
            start = end;
        }
    }
    entries.sort_by(|left, right| {
        right
            .timestamp
            .cmp(&left.timestamp)
            .then_with(|| left.agent.cmp(&right.agent))
            .then_with(|| left.id.cmp(&right.id))
    });
    entries
}

fn make_prompt_id(agent: Agent, project: &str, timestamp: i64, text: &str) -> String {
    format!(
        "{}-{:016x}",
        agent.as_str(),
        parser::stable_hash(&[agent.as_str(), project, &timestamp.to_string(), text])
    )
}

/// One file per session. Codex sub-agents share the root conversation's id, so the root's own
/// rollout wins over them; then a live rollout over an archived copy, then the latest-ending.
fn session_winners<'a>(paths: &DataPaths, conv: &'a [ConvFileResult]) -> Vec<&'a ConvFileResult> {
    let mut winners: HashMap<(Agent, &str), &ConvFileResult> = HashMap::new();
    for candidate in conv {
        let key = (candidate.agent, candidate.session_id.as_str());
        match winners.get(&key).copied() {
            None => {
                winners.insert(key, candidate);
            }
            Some(current) => {
                let is_active = |result: &ConvFileResult| {
                    result.agent != Agent::Codex || result.path.starts_with(&paths.codex.sessions)
                };
                let score = |result: &ConvFileResult| {
                    (
                        !result.is_subagent,
                        is_active(result),
                        result.ended_at,
                        result.message_count,
                    )
                };
                let candidate_score = score(candidate);
                let current_score = score(current);
                if candidate_score > current_score {
                    winners.insert(key, candidate);
                }
            }
        }
    }
    let mut values: Vec<&ConvFileResult> = winners.into_values().collect();
    values.sort_by(|left, right| {
        left.agent
            .cmp(&right.agent)
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    values
}

fn build_sessions(
    conv: &[&ConvFileResult],
    usage: &HashMap<(Agent, String), SessionUsage>,
) -> Vec<SessionSummary> {
    let mut sessions: Vec<SessionSummary> = conv
        .iter()
        .filter(|result| !result.is_subagent)
        .map(|result| SessionSummary {
            agent: result.agent,
            session_id: result.session_id.clone(),
            project: result.project.clone().unwrap_or_default(),
            title: result.first_prompt.clone(),
            started_at: result.started_at,
            ended_at: result.ended_at,
            message_count: result.message_count,
            git_branch: result.git_branch.clone(),
            cli_version: result.version.clone(),
            source: result.source.clone(),
            models: result.models.clone(),
            usage: usage
                .get(&(result.agent, result.session_id.clone()))
                .cloned()
                .unwrap_or_default(),
        })
        .collect();
    sessions.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| left.agent.cmp(&right.agent))
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    sessions
}

/// Last path component, accepting both `/` and `\` so Windows working directories get a name.
pub(crate) fn project_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn aggregate_projects(
    prompts: &[PromptEntry],
    sessions: &[SessionSummary],
    filter: AgentFilter,
) -> Vec<ProjectInfo> {
    let mut projects: HashMap<String, ProjectInfo> = HashMap::new();
    for prompt in prompts
        .iter()
        .filter(|prompt| filter.includes(prompt.agent))
    {
        if prompt.project.is_empty() {
            continue;
        }
        let info = projects
            .entry(prompt.project.clone())
            .or_insert_with(|| ProjectInfo {
                path: prompt.project.clone(),
                name: project_name(&prompt.project),
                agents: Vec::new(),
                prompt_count: 0,
                command_count: 0,
                session_count: 0,
                first_active: prompt.timestamp,
                last_active: prompt.timestamp,
                has_conversations: false,
            });
        if !info.agents.contains(&prompt.agent) {
            info.agents.push(prompt.agent);
        }
        info.prompt_count += 1;
        info.command_count += usize::from(prompt.is_command);
        info.first_active = info.first_active.min(prompt.timestamp);
        info.last_active = info.last_active.max(prompt.timestamp);
    }
    for session in sessions
        .iter()
        .filter(|session| filter.includes(session.agent) && !session.project.is_empty())
    {
        let info = projects
            .entry(session.project.clone())
            .or_insert_with(|| ProjectInfo {
                path: session.project.clone(),
                name: project_name(&session.project),
                agents: Vec::new(),
                prompt_count: 0,
                command_count: 0,
                session_count: 0,
                first_active: session.started_at,
                last_active: session.ended_at,
                has_conversations: true,
            });
        if !info.agents.contains(&session.agent) {
            info.agents.push(session.agent);
        }
        info.session_count += 1;
        info.has_conversations = true;
        if session.started_at > 0 {
            if info.first_active == 0 {
                info.first_active = session.started_at;
            } else {
                info.first_active = info.first_active.min(session.started_at);
            }
        }
        info.last_active = info.last_active.max(session.ended_at);
    }
    let mut values: Vec<ProjectInfo> = projects.into_values().collect();
    for project in &mut values {
        project.agents.sort();
    }
    values.sort_by(|left, right| {
        right
            .last_active
            .cmp(&left.last_active)
            .then_with(|| left.path.cmp(&right.path))
    });
    values
}

// ----------------------------- Statistics -----------------------------

fn in_range(timestamp: i64, range: Option<(i64, i64)>) -> bool {
    range.map_or(true, |(start, end)| timestamp >= start && timestamp <= end)
}

/// Statistics for an arbitrary inclusive millisecond range, computed on demand from the index.
pub fn compute_stats_in_range(
    index: &AppIndex,
    filter: AgentFilter,
    start_ms: i64,
    end_ms: i64,
) -> AppStats {
    compute_stats(
        &index.prompts,
        &index.sessions,
        &index.usage_events,
        filter,
        &index.claude_cli_versions,
        Some((start_ms, end_ms)),
    )
}

fn compute_stats(
    prompts: &[PromptEntry],
    sessions: &[SessionSummary],
    usage_events: &[UsageEntry],
    filter: AgentFilter,
    extra_claude_versions: &[String],
    range: Option<(i64, i64)>,
) -> AppStats {
    let selected_prompts: Vec<&PromptEntry> = prompts
        .iter()
        .filter(|prompt| filter.includes(prompt.agent))
        .filter(|prompt| in_range(prompt.timestamp, range))
        .collect();
    let selected_sessions: Vec<&SessionSummary> = sessions
        .iter()
        .filter(|session| filter.includes(session.agent))
        .filter(|session| in_range(session.started_at, range))
        .collect();
    // Same definition as the project list: the union of non-empty cwd paths.
    let total_projects = selected_prompts
        .iter()
        .map(|prompt| prompt.project.as_str())
        .chain(
            selected_sessions
                .iter()
                .map(|session| session.project.as_str()),
        )
        .filter(|project| !project.is_empty())
        .collect::<HashSet<_>>()
        .len();
    let mut history_prompts = 0usize;
    let mut conversation_prompts = 0usize;
    let mut command_count = 0usize;
    let mut first_use = i64::MAX;
    let mut last_use = i64::MIN;
    let mut by_day = HashMap::new();
    let mut by_hour = [0usize; 24];
    let mut by_weekday = [0usize; 7];
    let mut by_project = HashMap::new();

    for prompt in &selected_prompts {
        match prompt.origin {
            PromptOrigin::History => history_prompts += 1,
            PromptOrigin::Conversation => conversation_prompts += 1,
            PromptOrigin::Both => {
                history_prompts += 1;
                conversation_prompts += 1;
            }
        }
        command_count += usize::from(prompt.is_command);
        first_use = first_use.min(prompt.timestamp);
        last_use = last_use.max(prompt.timestamp);
        if let Some(time) = Local.timestamp_millis_opt(prompt.timestamp).single() {
            *by_day
                .entry(time.format("%Y-%m-%d").to_string())
                .or_insert(0usize) += 1;
            by_hour[time.hour() as usize] += 1;
            by_weekday[time.weekday().num_days_from_monday() as usize] += 1;
        }
        if !prompt.project.is_empty() {
            *by_project.entry(prompt.project.clone()).or_insert(0usize) += 1;
        }
    }
    if first_use == i64::MAX {
        first_use = 0;
    }
    if last_use == i64::MIN {
        last_use = 0;
    }

    let mut by_day: Vec<DayCount> = by_day
        .into_iter()
        .map(|(day, count)| DayCount { day, count })
        .collect();
    by_day.sort_by(|left, right| left.day.cmp(&right.day));
    let by_hour = (0..24)
        .map(|hour| HourCount {
            hour: hour as u8,
            count: by_hour[hour],
        })
        .collect();
    let by_weekday = (0..7)
        .map(|weekday| WeekdayCount {
            weekday: weekday as u8,
            count: by_weekday[weekday],
        })
        .collect();
    let mut top_projects: Vec<ProjectCount> = by_project
        .into_iter()
        .map(|(path, count)| ProjectCount {
            name: project_name(&path),
            path,
            count,
        })
        .collect();
    top_projects.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.path.cmp(&right.path))
    });
    top_projects.truncate(8);

    let mut versions: HashSet<(Agent, String)> = selected_sessions
        .iter()
        .filter_map(|session| {
            session
                .cli_version
                .as_ref()
                .filter(|version| !version.is_empty())
                .map(|version| (session.agent, version.clone()))
        })
        .collect();
    if filter.includes(Agent::Claude) {
        versions.extend(
            extra_claude_versions
                .iter()
                .cloned()
                .map(|version| (Agent::Claude, version)),
        );
    }
    let mut cli_versions: Vec<CliVersionInfo> = versions
        .into_iter()
        .map(|(agent, version)| CliVersionInfo { agent, version })
        .collect();
    cli_versions.sort_by(|left, right| {
        left.agent
            .cmp(&right.agent)
            .then_with(|| version_cmp(&right.version, &left.version))
    });

    AppStats {
        total_prompts: selected_prompts.len(),
        total_projects,
        total_sessions: selected_sessions.len(),
        total_messages: selected_sessions
            .iter()
            .map(|session| session.message_count)
            .sum(),
        history_prompts,
        conversation_prompts,
        command_count,
        first_use,
        last_use,
        by_day,
        by_hour,
        by_weekday,
        top_projects,
        cli_versions,
        usage: compute_usage(usage_events, filter, range),
    }
}

/// Cost of one call: what the session recorded (Grok CLI 1.x), else the price-list estimate.
pub(crate) fn event_cost(event: &UsageEntry) -> Option<f64> {
    event
        .recorded_cost_usd
        .or_else(|| pricing::estimate_cost(event.agent, &event.model, event.usage))
}

/// Whether a priced call's cost rests on an approximate price (Grok Build Auto, fast calls on a
/// model without a fast price).
pub(crate) fn event_price_is_approximate(event: &UsageEntry) -> bool {
    event.recorded_cost_usd.is_none() && pricing::is_approximate_price(event.agent, &event.model)
}

#[derive(Default)]
struct UsageAggregate {
    usage: NormalizedUsage,
    messages: usize,
    cost: f64,
    unknown_tokens: u64,
    estimated_tokens: u64,
    approx_price_tokens: u64,
    agents: HashSet<Agent>,
}

impl UsageAggregate {
    fn add(&mut self, event: &UsageEntry, cost: Option<f64>) {
        let tokens = event.usage.total_tokens_including_cache();
        self.usage.add_assign(event.usage);
        self.messages += 1;
        self.agents.insert(event.agent);
        if event.estimated {
            self.estimated_tokens = self.estimated_tokens.saturating_add(tokens);
        }
        match cost {
            Some(value) => {
                self.cost += value;
                if event_price_is_approximate(event) {
                    self.approx_price_tokens = self.approx_price_tokens.saturating_add(tokens);
                }
            }
            None => self.unknown_tokens = self.unknown_tokens.saturating_add(tokens),
        }
    }

    fn into_session_usage(self) -> SessionUsage {
        SessionUsage {
            uncached_input: self.usage.uncached_input,
            cache_read: self.usage.cache_read,
            cache_creation: self.usage.cache_creation,
            cache_creation_1h: self.usage.cache_creation_1h,
            output: self.usage.output,
            reasoning_output: self.usage.reasoning_output,
            total_tokens_including_cache: self.usage.total_tokens_including_cache(),
            est_cost_usd: self.cost,
            unknown_model_tokens: self.unknown_tokens,
            assistant_messages: self.messages,
            estimated_tokens: self.estimated_tokens,
            approx_price_tokens: self.approx_price_tokens,
        }
    }
}

/// Codex sub-agent rollouts that name only their immediate parent thread, keyed by their own
/// session id. A parent can itself be such a sub-agent.
fn codex_parent_links(conv: &[ConvFileResult]) -> HashMap<&str, &str> {
    conv.iter()
        .filter(|result| result.agent == Agent::Codex && result.is_subagent)
        .filter_map(|result| {
            let parent = result
                .parent_session_id
                .as_deref()
                .filter(|parent| !parent.is_empty())?;
            Some((result.session_id.as_str(), parent))
        })
        .collect()
}

/// Follow Codex parent links from `start` to the root conversation.
fn codex_root_session(links: &HashMap<&str, &str>, start: &str) -> String {
    let mut current = start;
    let mut visited: HashSet<&str> = HashSet::new();
    while let Some(parent) = links.get(current) {
        if !visited.insert(current) {
            break;
        }
        current = parent;
    }
    current.to_string()
}

/// The session that owns a file's usage: Claude sub-agent transcripts live under
/// `<parent session id>/subagents/`, Antigravity / Gemini CLI sub-agent files name their
/// parent, and Codex sub-agents name the root conversation (older rollouts name the immediate
/// parent, followed up to the root), so their calls roll up into that session.
fn owner_session_id(result: &ConvFileResult, codex_links: &HashMap<&str, &str>) -> String {
    if result.is_subagent {
        if let Some(parent) = result
            .parent_session_id
            .as_ref()
            .filter(|parent| !parent.is_empty())
        {
            if result.agent == Agent::Codex {
                return codex_root_session(codex_links, parent);
            }
            return parent.clone();
        }
    }
    if result.agent == Agent::Claude && result.is_subagent {
        let components: Vec<&std::ffi::OsStr> = result
            .path
            .components()
            .map(|component| component.as_os_str())
            .collect();
        if let Some(position) = components
            .iter()
            .position(|component| *component == "subagents")
        {
            if let Some(parent) = position
                .checked_sub(1)
                .and_then(|index| components[index].to_str())
                .filter(|parent| !parent.is_empty())
            {
                return parent.to_string();
            }
        }
    }
    result.session_id.clone()
}

/// Attribute every unique usage event to exactly one session. Files are visited from the
/// earliest session onwards, so events copied into a later fork/resume stay with the original.
/// `events` is the deduplicated list from [`collect_unique_events`]; the returned ownership is
/// parallel to it, so the detail view can list exactly the calls a session's usage sums.
fn attribute_session_usage(
    conv: &[ConvFileResult],
    events: &[UsageEntry],
) -> (HashMap<(Agent, String), SessionUsage>, UsageOwnership) {
    let positions: HashMap<(Agent, &str), usize> = events
        .iter()
        .enumerate()
        .map(|(index, event)| ((event.agent, event.dedup_key.as_str()), index))
        .collect();
    let mut ordered: Vec<&ConvFileResult> = conv.iter().collect();
    ordered.sort_by(|left, right| {
        left.started_at
            .cmp(&right.started_at)
            .then_with(|| left.agent.cmp(&right.agent))
            .then_with(|| left.path.cmp(&right.path))
    });
    let codex_links = codex_parent_links(conv);
    let mut ownership = UsageOwnership::new(events.len());
    let mut aggregates: HashMap<(Agent, String), UsageAggregate> = HashMap::new();
    for result in ordered {
        let owner = owner_session_id(result, &codex_links);
        let slot = ownership.slot(result.agent, &owner);
        let subagent_slot = if result.is_subagent {
            let info = result
                .subagent_info
                .clone()
                .unwrap_or_else(|| SubagentInfo {
                    id: result.session_id.clone(),
                    ..SubagentInfo::default()
                });
            ownership.subagent_slot(result.agent, info)
        } else {
            u32::MAX
        };
        for event in &result.usage_entries {
            let Some(&index) = positions.get(&(event.agent, event.dedup_key.as_str())) else {
                continue;
            };
            if ownership.owner[index] != u32::MAX {
                continue;
            }
            ownership.owner[index] = slot;
            ownership.subagent[index] = subagent_slot;
            let cost = event_cost(event);
            aggregates
                .entry((result.agent, owner.clone()))
                .or_default()
                .add(event, cost);
        }
    }
    let usage = aggregates
        .into_iter()
        .map(|(key, aggregate)| (key, aggregate.into_session_usage()))
        .collect();
    (usage, ownership)
}

/// Every usage event across all files, sorted deterministically and deduplicated by
/// `(agent, dedup_key)` so fork/resume copies count once.
fn collect_unique_events(conv: &[ConvFileResult]) -> Vec<UsageEntry> {
    let mut events: Vec<&UsageEntry> = conv
        .iter()
        .flat_map(|result| result.usage_entries.iter())
        .collect();
    events.sort_by(|left, right| {
        left.agent
            .cmp(&right.agent)
            .then_with(|| left.timestamp.cmp(&right.timestamp))
            .then_with(|| left.dedup_key.cmp(&right.dedup_key))
            .then_with(|| left.project.cmp(&right.project))
    });
    let mut seen: HashSet<(Agent, &str)> = HashSet::new();
    events
        .into_iter()
        .filter(|event| seen.insert((event.agent, event.dedup_key.as_str())))
        .cloned()
        .collect()
}

/// Aggregate already-unique events for one agent filter and optional time range.
fn compute_usage(
    events: &[UsageEntry],
    filter: AgentFilter,
    range: Option<(i64, i64)>,
) -> UsageStats {
    let mut total = UsageAggregate::default();
    let mut by_model: HashMap<(Agent, String), UsageAggregate> = HashMap::new();
    let mut by_day: HashMap<String, UsageAggregate> = HashMap::new();
    let mut by_project: HashMap<String, UsageAggregate> = HashMap::new();

    for event in events
        .iter()
        .filter(|event| filter.includes(event.agent))
        .filter(|event| in_range(event.timestamp, range))
    {
        let cost = event_cost(event);
        total.add(event, cost);
        by_model
            .entry((event.agent, event.model.clone()))
            .or_default()
            .add(event, cost);
        if let Some(time) = Local.timestamp_millis_opt(event.timestamp).single() {
            by_day
                .entry(time.format("%Y-%m-%d").to_string())
                .or_default()
                .add(event, cost);
        }
        if !event.project.is_empty() {
            by_project
                .entry(event.project.clone())
                .or_default()
                .add(event, cost);
        }
    }

    let mut by_model: Vec<ModelUsage> = by_model
        .into_iter()
        .map(|((agent, model), aggregate)| ModelUsage {
            agent,
            model,
            uncached_input: aggregate.usage.uncached_input,
            cache_read: aggregate.usage.cache_read,
            cache_creation: aggregate.usage.cache_creation,
            cache_creation_1h: aggregate.usage.cache_creation_1h,
            output: aggregate.usage.output,
            reasoning_output: aggregate.usage.reasoning_output,
            total_tokens_including_cache: aggregate.usage.total_tokens_including_cache(),
            messages: aggregate.messages,
            est_cost_usd: (aggregate.unknown_tokens == 0).then_some(aggregate.cost),
            unknown_model_tokens: aggregate.unknown_tokens,
            estimated: aggregate.estimated_tokens > 0,
            approx_price: aggregate.approx_price_tokens > 0,
        })
        .collect();
    by_model.sort_by(
        |left, right| match (left.est_cost_usd, right.est_cost_usd) {
            (Some(left_cost), Some(right_cost)) => right_cost
                .partial_cmp(&left_cost)
                .unwrap_or(std::cmp::Ordering::Equal),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => right
                .total_tokens_including_cache
                .cmp(&left.total_tokens_including_cache),
        },
    );

    let mut by_day: Vec<DayUsage> = by_day
        .into_iter()
        .map(|(day, aggregate)| DayUsage {
            day,
            uncached_input: aggregate.usage.uncached_input,
            cache_read: aggregate.usage.cache_read,
            cache_creation: aggregate.usage.cache_creation,
            cache_creation_1h: aggregate.usage.cache_creation_1h,
            output: aggregate.usage.output,
            reasoning_output: aggregate.usage.reasoning_output,
            total_tokens_including_cache: aggregate.usage.total_tokens_including_cache(),
            est_cost_usd: aggregate.cost,
            unknown_model_tokens: aggregate.unknown_tokens,
        })
        .collect();
    by_day.sort_by(|left, right| left.day.cmp(&right.day));

    let mut by_project: Vec<ProjectUsage> = by_project
        .into_iter()
        .map(|(path, aggregate)| {
            let mut agents: Vec<Agent> = aggregate.agents.into_iter().collect();
            agents.sort();
            ProjectUsage {
                name: project_name(&path),
                path,
                agents,
                uncached_input: aggregate.usage.uncached_input,
                cache_read: aggregate.usage.cache_read,
                cache_creation: aggregate.usage.cache_creation,
                cache_creation_1h: aggregate.usage.cache_creation_1h,
                output: aggregate.usage.output,
                reasoning_output: aggregate.usage.reasoning_output,
                total_tokens_including_cache: aggregate.usage.total_tokens_including_cache(),
                est_cost_usd: aggregate.cost,
                unknown_model_tokens: aggregate.unknown_tokens,
            }
        })
        .collect();
    by_project.sort_by(|left, right| {
        right
            .est_cost_usd
            .partial_cmp(&left.est_cost_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                right
                    .total_tokens_including_cache
                    .cmp(&left.total_tokens_including_cache)
            })
    });
    by_project.truncate(8);

    UsageStats {
        uncached_input: total.usage.uncached_input,
        cache_read: total.usage.cache_read,
        cache_creation: total.usage.cache_creation,
        cache_creation_1h: total.usage.cache_creation_1h,
        output: total.usage.output,
        reasoning_output: total.usage.reasoning_output,
        total_tokens_including_cache: total.usage.total_tokens_including_cache(),
        est_cost_usd: total.cost,
        unknown_model_tokens: total.unknown_tokens,
        assistant_messages: total.messages,
        estimated_tokens: total.estimated_tokens,
        approx_price_tokens: total.approx_price_tokens,
        by_model,
        by_day,
        by_project,
    }
}

fn version_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    let parse = |version: &str| {
        version
            .split(|character: char| !character.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parse(left).cmp(&parse(right))
}

fn collect_claude_session_versions(directory: &Path) -> Vec<String> {
    if !directory.is_dir() {
        return Vec::new();
    }
    let mut versions = HashSet::new();
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                continue;
            }
            if let Ok(file) = File::open(path) {
                if let Ok(value) = serde_json::from_reader::<_, serde_json::Value>(file) {
                    if let Some(version) = value
                        .get("version")
                        .and_then(serde_json::Value::as_str)
                        .filter(|version| !version.is_empty())
                    {
                        versions.insert(version.to_string());
                    }
                }
            }
        }
    }
    let mut versions: Vec<String> = versions.into_iter().collect();
    versions.sort_by(|left, right| version_cmp(right, left));
    versions
}

// ----------------------------- Search -----------------------------

pub(crate) fn fold_char(character: char) -> char {
    character.to_lowercase().next().unwrap_or(character)
}

pub fn search(
    prompts: &[PromptEntry],
    query: &str,
    project_filter: Option<&str>,
    include_commands: bool,
    agent_filter: AgentFilter,
) -> Vec<SearchResult> {
    let tokens: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|token| token.chars().map(fold_char).collect())
        .filter(|token: &Vec<char>| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    for prompt in prompts {
        if !agent_filter.includes(prompt.agent)
            || project_filter.is_some_and(|project| prompt.project != project)
            || (!include_commands && prompt.is_command)
        {
            continue;
        }
        let folded: Vec<char> = prompt.text.chars().map(fold_char).collect();
        let mut ranges = Vec::new();
        let mut matched = true;
        for token in &tokens {
            let occurrences = find_all(&folded, token);
            if occurrences.is_empty() {
                matched = false;
                break;
            }
            ranges.extend(
                occurrences
                    .into_iter()
                    .map(|start| [start, start + token.len()]),
            );
        }
        if matched {
            results.push(SearchResult {
                entry: prompt.clone(),
                match_ranges: merge_ranges(ranges),
            });
        }
    }
    results
}

pub(crate) fn find_all(haystack: &[char], needle: &[char]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut index = 0usize;
    while index <= haystack.len() - needle.len() {
        if haystack[index..].starts_with(needle) {
            matches.push(index);
            index += needle.len();
        } else {
            index += 1;
        }
    }
    matches
}

pub(crate) fn merge_ranges(mut ranges: Vec<[usize; 2]>) -> Vec<[usize; 2]> {
    ranges.sort();
    let mut merged: Vec<[usize; 2]> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range[0] <= last[1] {
                last[1] = last[1].max(range[1]);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(agent: Agent, text: &str, project: &str, timestamp: i64, history: bool) -> RawPrompt {
        RawPrompt {
            agent,
            text: text.to_string(),
            project: project.to_string(),
            timestamp,
            session_id: None,
            git_branch: None,
            pasted_count: 0,
            from_history: history,
        }
    }

    fn prompt(agent: Agent, text: &str) -> PromptEntry {
        PromptEntry {
            id: format!("{}:{text}", agent.as_str()),
            agent,
            text: text.to_string(),
            project: "/synthetic/project".to_string(),
            timestamp: 0,
            origin: PromptOrigin::History,
            session_id: None,
            has_conversation: false,
            git_branch: None,
            is_command: false,
            pasted_count: 0,
            char_count: text.chars().count(),
        }
    }

    #[test]
    fn same_prompt_across_agents_is_never_deduplicated() {
        let timestamp = 1_700_000_000_000;
        let prompts = merge_prompts(
            vec![
                raw(Agent::Claude, "same", "/synthetic/project", timestamp, true),
                raw(Agent::Codex, "same", "/synthetic/project", timestamp, true),
            ],
            &[],
        );
        assert_eq!(prompts.len(), 2);
        assert_ne!(prompts[0].id, prompts[1].id);
    }

    #[test]
    fn stable_prompt_id_is_deterministic_and_agent_aware() {
        let first = make_prompt_id(Agent::Claude, "/p", 100, "hello");
        let second = make_prompt_id(Agent::Claude, "/p", 100, "hello");
        let codex = make_prompt_id(Agent::Codex, "/p", 100, "hello");
        assert_eq!(first, second);
        assert_ne!(first, codex);
    }

    #[test]
    fn search_filters_agent_and_merges_ranges() {
        let prompts = vec![
            prompt(Agent::Claude, "foo something bar"),
            prompt(Agent::Codex, "foo something bar"),
        ];
        let results = search(&prompts, "foo bar", None, true, AgentFilter::Codex);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].entry.agent, Agent::Codex);
    }

    fn conv_with_usage(
        session_id: &str,
        path: &str,
        started_at: i64,
        is_subagent: bool,
        keys: &[&str],
    ) -> ConvFileResult {
        ConvFileResult {
            agent: Agent::Claude,
            path: PathBuf::from(path),
            session_id: session_id.to_string(),
            project: Some("/synthetic/project".to_string()),
            git_branch: None,
            version: None,
            source: Some("cli".to_string()),
            models: vec!["claude-sonnet-4-5".to_string()],
            is_subagent,
            parent_session_id: None,
            subagent_info: None,
            project_hash: None,
            child_session_ids: Vec::new(),
            overhead_sample: None,
            started_at,
            ended_at: started_at + 1_000,
            message_count: keys.len(),
            first_prompt: String::new(),
            user_prompts: Vec::new(),
            usage_entries: keys
                .iter()
                .map(|key| UsageEntry {
                    agent: Agent::Claude,
                    dedup_key: (*key).to_string(),
                    model: "claude-sonnet-4-5".to_string(),
                    timestamp: started_at,
                    project: "/synthetic/project".to_string(),
                    usage: NormalizedUsage {
                        uncached_input: 100,
                        cache_read: 50,
                        cache_creation: 10,
                        cache_creation_1h: 0,
                        output: 20,
                        reasoning_output: 0,
                    },
                    effort: None,
                    estimated: false,
                    overhead_missing: false,
                    cache_miss: false,
                    recorded_cost_usd: None,
                })
                .collect(),
        }
    }

    #[test]
    fn session_usage_counts_copied_events_once_and_rolls_subagents_into_parent() {
        let original = conv_with_usage(
            "orig",
            "/synthetic/projects/p/orig.jsonl",
            100,
            false,
            &["k1", "k2"],
        );
        let resumed = conv_with_usage(
            "resumed",
            "/synthetic/projects/p/resumed.jsonl",
            200,
            false,
            &["k1", "k2", "k3"],
        );
        let subagent = conv_with_usage(
            "agent-1",
            "/synthetic/projects/p/orig/subagents/agent-1.jsonl",
            150,
            true,
            &["k4"],
        );
        let conv = vec![resumed, subagent, original];
        let events = collect_unique_events(&conv);
        let (usage, ownership) = attribute_session_usage(&conv, &events);

        let keys = |session: &str| -> Vec<(String, bool)> {
            ownership
                .calls(&events, Agent::Claude, session)
                .into_iter()
                .map(|(event, subagent)| (event.dedup_key.clone(), subagent.is_some()))
                .collect()
        };
        assert_eq!(
            keys("orig"),
            vec![
                ("k1".to_string(), false),
                ("k2".to_string(), false),
                ("k4".to_string(), true)
            ],
            "the original keeps its calls and gains the sub-agent's, flagged"
        );
        assert_eq!(keys("resumed"), vec![("k3".to_string(), false)]);
        assert!(
            keys("agent-1").is_empty(),
            "sub-agents own nothing themselves"
        );
        assert!(keys("missing").is_empty());
        assert_eq!(
            keys("orig").len() + keys("resumed").len(),
            events.len(),
            "every unique event has exactly one owner"
        );

        let orig = &usage[&(Agent::Claude, "orig".to_string())];
        assert_eq!(orig.assistant_messages, 3, "k1, k2 and the sub-agent's k4");
        assert_eq!(orig.total_tokens_including_cache, 3 * 180);
        assert!(orig.est_cost_usd > 0.0);
        assert_eq!(orig.unknown_model_tokens, 0);
        let resumed = &usage[&(Agent::Claude, "resumed".to_string())];
        assert_eq!(resumed.assistant_messages, 1, "only the new k3 call");
        assert!(!usage.contains_key(&(Agent::Claude, "agent-1".to_string())));

        let global = compute_usage(&events, AgentFilter::All, None);
        let session_sum: u64 = usage
            .values()
            .map(|entry| entry.total_tokens_including_cache)
            .sum();
        assert_eq!(session_sum, global.total_tokens_including_cache);
        assert_eq!(
            usage
                .values()
                .map(|entry| entry.assistant_messages)
                .sum::<usize>(),
            global.assistant_messages
        );
    }

    #[test]
    fn range_statistics_only_count_records_inside_the_window() {
        let mut early = prompt(Agent::Claude, "early");
        early.timestamp = 1_000;
        early.project = "/synthetic/early".to_string();
        let mut late = prompt(Agent::Codex, "late");
        late.timestamp = 5_000;
        late.project = "/synthetic/late".to_string();
        let prompts = vec![early, late];
        let events = collect_unique_events(&[
            conv_with_usage(
                "s1",
                "/synthetic/projects/p/s1.jsonl",
                1_000,
                false,
                &["k1"],
            ),
            conv_with_usage(
                "s2",
                "/synthetic/projects/p/s2.jsonl",
                5_000,
                false,
                &["k2"],
            ),
        ]);

        let all = compute_stats(&prompts, &[], &events, AgentFilter::All, &[], None);
        assert_eq!(all.total_prompts, 2);
        assert_eq!(all.total_projects, 2);
        assert_eq!(all.usage.assistant_messages, 2);

        let window = compute_stats(
            &prompts,
            &[],
            &events,
            AgentFilter::All,
            &[],
            Some((4_000, 6_000)),
        );
        assert_eq!(window.total_prompts, 1);
        assert_eq!(window.total_projects, 1);
        assert_eq!(window.first_use, 5_000);
        assert_eq!(window.usage.assistant_messages, 1);
        assert_eq!(window.usage.total_tokens_including_cache, 180);

        let empty = compute_stats(
            &prompts,
            &[],
            &events,
            AgentFilter::All,
            &[],
            Some((10_000, 20_000)),
        );
        assert_eq!(empty.total_prompts, 0);
        assert_eq!(empty.first_use, 0);
        assert!(empty.usage.by_day.is_empty());
    }

    #[test]
    fn project_names_and_directory_encoding_cover_windows_and_unicode() {
        assert_eq!(project_name("/Users/me/proj/"), "proj");
        assert_eq!(project_name("C:\\Users\\me\\proj"), "proj");
        assert_eq!(project_name("/"), "/");
        assert_eq!(
            encode_claude_project_dir("/Users/you/Desktop/我的项目/claude-code"),
            "-Users-you-Desktop------claude-code"
        );
        assert_eq!(encode_claude_project_dir("C:\\work"), "C--work");
    }

    #[test]
    fn all_projects_are_a_cwd_union() {
        let prompts = vec![prompt(Agent::Claude, "one"), prompt(Agent::Codex, "two")];
        let all = aggregate_projects(&prompts, &[], AgentFilter::All);
        let claude = aggregate_projects(&prompts, &[], AgentFilter::Claude);
        let codex = aggregate_projects(&prompts, &[], AgentFilter::Codex);
        assert_eq!(all.len(), 1);
        assert_eq!(claude.len(), 1);
        assert_eq!(codex.len(), 1);
        assert_eq!(all[0].prompt_count, 2);
        assert_eq!(all[0].agents, vec![Agent::Claude, Agent::Codex]);
    }
}
