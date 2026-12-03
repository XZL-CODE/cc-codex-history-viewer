// 与 Rust src-tauri/src/models.rs 一一对应的类型定义。

/**
 * antigravity = Antigravity CLI 与它接替的 Gemini CLI，两者都存在 ~/.gemini 下；
 * grok = Grok Build（原 Cursor）：TUI、Grok CLI、桌面应用与旧版 Cursor CLI
 */
export type Agent = "claude" | "codex" | "antigravity" | "grok";
export type AgentFilter = Agent | "all";
export type PromptOrigin = "history" | "conversation" | "both";

export interface PromptEntry {
  id: string;
  agent: Agent;
  text: string;
  project: string;
  timestamp: number;
  origin: PromptOrigin;
  sessionId: string | null;
  /** sessionId 对应的会话文件存在于索引中，可以打开详情 */
  hasConversation: boolean;
  gitBranch: string | null;
  isCommand: boolean;
  pastedCount: number;
  charCount: number;
}

export interface ProjectInfo {
  path: string;
  name: string;
  agents: Agent[];
  promptCount: number;
  commandCount: number;
  sessionCount: number;
  firstActive: number;
  lastActive: number;
  hasConversations: boolean;
}

export interface SearchResult {
  entry: PromptEntry;
  matchRanges: [number, number][];
}

/** 全文搜索在会话文件中的一条命中 */
export interface ConversationHit {
  agent: Agent;
  sessionId: string;
  project: string;
  sessionTitle: string;
  sessionStartedAt: number;
  /** 与详情页 ChatMessage.uuid 对应；详情合并掉该消息时按时间戳回退定位 */
  messageUuid: string;
  timestamp: number;
  role: "user" | "assistant";
  kind: "text" | "thinking" | "tool_use";
  toolName: string | null;
  snippet: string;
  matchRanges: [number, number][];
}

export interface ConversationSearchResponse {
  hits: ConversationHit[];
  scannedFiles: number;
  matchedSessions: number;
  truncated: boolean;
  elapsedMs: number;
}

export interface SessionSummary {
  agent: Agent;
  sessionId: string;
  project: string;
  title: string;
  startedAt: number;
  endedAt: number;
  messageCount: number;
  gitBranch: string | null;
  cliVersion: string | null;
  source: string | null;
  models: string[];
  usage: SessionUsage;
}

export type BlockKind =
  | "text"
  | "thinking"
  | "tool_use"
  | "tool_result"
  | "image"
  | "attachment";

/** tool_result 的完整输出被 Claude Code 持久化到 projects 目录下的文件，本机能找到时才带此字段 */
export interface PersistedOutput {
  /** 相对 projects 目录的路径，`/` 分隔；传给 read_persisted_output */
  path: string;
  size: number;
  /** 导出路径下正文已替换为完整内容 */
  inlined: boolean;
}

export interface PersistedOutputText {
  text: string;
  truncated: boolean;
  size: number;
}

export interface ContentBlock {
  kind: BlockKind;
  /** attachment：文件内容 */
  text: string | null;
  /** tool_use / tool_result：工具名；attachment：原始文件路径 */
  toolName: string | null;
  toolInput: unknown | null;
  /** text 已按展示上限截断 */
  truncated: boolean;
  persistedOutput?: PersistedOutput;
}

export interface ChatMessage {
  uuid: string;
  agent: Agent;
  role: "user" | "assistant" | "system";
  timestamp: number;
  isSidechain: boolean;
  blocks: ContentBlock[];
  /** 仅承载 API 调用用量的助手消息带此字段 */
  usage?: MessageUsage;
}

export interface ConversationDetail {
  agent: Agent;
  sessionId: string;
  project: string;
  gitBranch: string | null;
  startedAt: number;
  endedAt: number;
  cliVersion: string | null;
  source: string | null;
  models: string[];
  messages: ChatMessage[];
  usage: SessionUsage;
  usageBreakdown: UsageBreakdown;
}

export interface DayCount {
  day: string;
  count: number;
}
export interface HourCount {
  hour: number;
  count: number;
}
export interface WeekdayCount {
  weekday: number;
  count: number;
}
export interface ProjectCount {
  path: string;
  name: string;
  count: number;
}

export interface CliVersion {
  agent: Agent;
  version: string;
}

/* ----------------------------- Token 用量统计 ----------------------------- */

/** 一次调用或若干调用之和的归一化 Token（与 Rust NormalizedUsage 平铺后一致） */
export interface CallTokenFields {
  uncachedInput: number;
  cacheRead: number;
  cacheCreation: number;
  /** cacheCreation 中按 1 小时档计费的部分（Claude），其余为 5 分钟档；Codex 恒为 0 */
  cacheCreation1h: number;
  output: number;
  /** output 的子集，仅展示 */
  reasoningOutput: number;
}

export interface TokenUsageFields extends CallTokenFields {
  totalTokensIncludingCache: number;
  estCostUsd: number | null;
  unknownModelTokens: number;
}

export interface ModelUsage extends TokenUsageFields {
  agent: Agent;
  model: string;
  messages: number;
  /** 含本机估算的调用（Grok Build 没有记录用量的会话） */
  estimated: boolean;
  /** 含按近似价格计的调用（Grok Build 的 Auto 等） */
  approxPrice: boolean;
}

export interface DayUsage extends TokenUsageFields {
  day: string;
}

export interface ProjectUsage extends TokenUsageFields {
  path: string;
  name: string;
  agents: Agent[];
}

/** 估算与近似价格所占的 Token；为 0 时不提示 */
export interface UsageQualityFields {
  /** 本机估算的 Token（Grok Build 没有记录用量的会话） */
  estimatedTokens: number;
  /** 成本按近似价格计的 Token */
  approxPriceTokens: number;
}

export interface UsageStats extends TokenUsageFields, UsageQualityFields {
  assistantMessages: number;
  byModel: ModelUsage[];
  byDay: DayUsage[];
  byProject: ProjectUsage[];
}

/** 归属到单个会话的用量；fork/resume 复制的调用只计入最早的会话 */
export interface SessionUsage
  extends Omit<TokenUsageFields, "estCostUsd">,
    UsageQualityFields {
  estCostUsd: number;
  assistantMessages: number;
}

/**
 * 单次 API 调用的用量，挂在承载它的助手消息上：Claude 一次调用按内容块拆成多条记录，只有
 * 首条带用量；Codex 的 token_count 事件归到它前面那条模型输出的消息。
 */
export interface MessageUsage extends CallTokenFields {
  /** 与索引共用的调用指纹 */
  callKey: string;
  model: string;
  /** 记录里的推理档位原值（xhigh、medium…）；记录没有这个字段时为 null */
  effort: string | null;
  /** 未知定价模型为 null */
  estCostUsd: number | null;
  /** false：索引把这次调用归到了别的会话（resume/fork 复制进来的），不计入本会话 */
  attributed: boolean;
  /** 本机估算的用量（Grok Build 没有记录用量的会话） */
  estimated: boolean;
  /** 成本按近似价格计 */
  approxPrice: boolean;
}

/** 索引归属到本会话的一次调用（含 Claude 子代理文件里的调用，它们在本对话里没有消息） */
export interface UsageCall extends CallTokenFields {
  callKey: string;
  timestamp: number;
  model: string;
  /** 记录里的推理档位原值（xhigh、medium…）；记录没有这个字段时为 null */
  effort: string | null;
  estCostUsd: number | null;
  subagent: boolean;
  estimated: boolean;
  approxPrice: boolean;
}

/** 按模型拆分，同一模型再按推理档位分行 */
export interface SessionModelUsage extends CallTokenFields {
  model: string;
  /** 这一行调用共同的推理档位；null 汇总没有记录档位的调用 */
  effort: string | null;
  calls: number;
  totalTokensIncludingCache: number;
  estCostUsd: number | null;
  /** 全部输入按非缓存价计的成本；未知定价为 null */
  estCostNoCacheUsd: number | null;
  estimated: boolean;
  approxPrice: boolean;
}

/** 对话里派出子代理的那张工具卡片：消息 uuid 与卡片在该消息里的块下标 */
export interface SpawnCard {
  messageUuid: string;
  blockIndex: number;
}

/** 一个子代理文件在本会话里的调用合计；名称与类型取记录里的原值 */
export interface SubagentUsage extends CallTokenFields {
  /** Claude 的 agent id、Codex 的线程 id、Antigravity / Gemini CLI 的子会话 id */
  id: string;
  /** Claude meta.json 的 description、Codex 的 agent_nickname；没有时为 null */
  name: string | null;
  /** Claude meta.json 的 agentType、Codex 的 agent_role 或子代理来源（review 等） */
  kind: string | null;
  calls: number;
  totalTokensIncludingCache: number;
  /** 有调用无法定价时为 null */
  estCostUsd: number | null;
  /** 派出它的工具卡片；记录里对不上时为 null */
  card: SpawnCard | null;
}

/** 估算成本按计费类目拆分，四项之和等于估算成本 */
export interface CostParts {
  uncachedInput: number;
  cacheRead: number;
  cacheCreation: number;
  output: number;
}

/** 会话用量明细：calls 与 byModel 的 Token 之和都等于 ConversationDetail.usage */
export interface UsageBreakdown {
  /** 按时间顺序，含子代理调用 */
  calls: UsageCall[];
  /** 按总 Token 降序 */
  byModel: SessionModelUsage[];
  costParts: CostParts;
  /** 已知定价模型完全不用缓存时的成本 */
  estCostNoCacheUsd: number;
  /** 本对话里由 resume/fork 复制进来、已计入原会话的调用数 */
  unattributedCalls: number;
  /** 每个子代理文件一行，按 Token 从多到少 */
  bySubagent: SubagentUsage[];
}

export interface AppStats {
  totalPrompts: number;
  totalProjects: number;
  totalSessions: number;
  totalMessages: number;
  historyPrompts: number;
  conversationPrompts: number;
  commandCount: number;
  firstUse: number;
  lastUse: number;
  byDay: DayCount[];
  byHour: HourCount[];
  byWeekday: WeekdayCount[];
  topProjects: ProjectCount[];
  cliVersions: CliVersion[];
  usage: UsageStats;
}

export interface IndexMeta {
  builtAt: number;
  fromCache: boolean;
  sourceFiles: number;
  reparsedFiles: number;
}

export type IndexPhase = "scanning" | "parsing" | "assembling" | "done";

/** 后端 `index-progress` 事件的载荷 */
export interface IndexProgress {
  phase: IndexPhase;
  done: number;
  total: number;
}

export type SortMode = "newest" | "oldest" | "longest";

export type ExportGroupBy = "project" | "day" | "none";

export interface ExportParams {
  startDate: string; // YYYY-MM-DD
  endDate: string; // YYYY-MM-DD
  project: string | null; // null = 全部文件夹
  includeCommands: boolean;
  groupBy: ExportGroupBy;
  agentFilter: AgentFilter;
  write: boolean;
  lang?: string; // 导出文案语言："zh" | "en"，跟随界面语言
}

export interface ExportResult {
  preview: string;
  path: string | null;
  promptCount: number;
  folderCount: number;
  dayCount: number;
}

/* ----------------------------- 对话导出 ----------------------------- */

export interface ConversationExportResult {
  preview: string;
  path: string | null;
  messageCount: number;
}

/* ----------------------------- 批量会话导出 ----------------------------- */

/** 批量导出的一个目标会话；同一 session ID 可能同时存在于两个产品，必须带 agent */
export interface SessionRef {
  agent: Agent;
  sessionId: string;
}

/** 后端 `export-progress` 事件的载荷：已解析 / 总数 */
export interface ExportProgress {
  done: number;
  total: number;
}

export interface SessionsExportResult {
  /** 合并模式是 .md 文件路径；多文件模式是文件夹路径（每个会话一份 .md，另附 index.md） */
  path: string;
  merged: boolean;
  sessionCount: number;
  messageCount: number;
  /** 写入的 Markdown 文件数；多文件模式含 index.md */
  fileCount: number;
}

/* ----------------------------- 导入 Claude Code 会话 ----------------------------- */

export interface ImportProject {
  /** zip 内 projects/ 下的目录名 */
  cloudDir: string;
  /** 会话记录里的根工作目录（编码后等于 cloudDir） */
  cloudCwd: string;
  sessionCount: number;
  suggestedLocal: string | null;
  suggestionSource: "remembered" | "name" | null;
}

export interface ImportInspection {
  zipPath: string;
  projects: ImportProject[];
  sessionCount: number;
  skippedEntries: string[];
}

/** localCwd 为空 / null 表示保持原路径 */
export interface ProjectMapping {
  cloudCwd: string;
  localCwd: string | null;
}

export type ImportAction =
  | "add"
  | "update"
  | "skip_identical"
  | "skip_older"
  | "conflict";

export interface SessionSide {
  lines: number;
  /** 最后一条带时间戳记录的毫秒时间；0 表示没有 */
  lastTimestamp: number;
  bytes: number;
}

export interface PlannedSession {
  sessionId: string;
  cloudDir: string;
  cloudCwd: string;
  targetDir: string;
  targetCwd: string;
  title: string;
  action: ImportAction;
  imported: SessionSide;
  local: SessionSide | null;
  sideFiles: number;
  existingElsewhere: string | null;
}

export interface ImportPlanCounts {
  add: number;
  update: number;
  skip: number;
  conflict: number;
}

export interface ImportPlan {
  zipPath: string;
  sessions: PlannedSession[];
  counts: ImportPlanCounts;
  skippedEntries: string[];
}

export interface ConflictDecision {
  cloudDir: string;
  sessionId: string;
  keepLocal: boolean;
}

export interface ImportedProject {
  path: string;
  name: string;
}

export interface ImportResult {
  added: number;
  updated: number;
  skipped: number;
  keptLocal: number;
  overwritten: number;
  filesWritten: number;
  skippedEntries: string[];
  projects: ImportedProject[];
  index: IndexMeta;
}

/* ----------------------------- 外部会话 ----------------------------- */

/** 导入文件落入的槽位：含思考 / 工具调用 / 工具结果 / 附件的是详细版，否则是简洁版 */
export type ExternalVariant = "full" | "brief";

/** 外部会话详情的显示范围：完整 / 只看对话 */
export type ExternalView = "full" | "dialogue";

/** 一条外部会话：同一产品 + 会话 ID 的详细版与简洁版合并为一条 */
export interface ExternalSessionSummary {
  /** 用作 URL 路径段与保留目录名 */
  id: string;
  agent: Agent;
  sessionId: string;
  title: string;
  project: string;
  startedAt: number;
  endedAt: number;
  /** 主版本（有详细版取详细版）解析出的消息数 */
  messageCount: number;
  /** 已保留：原始 Markdown 已复制到应用数据目录，重启后仍在 */
  kept: boolean;
  hasFull: boolean;
  hasBrief: boolean;
  importedAt: number;
  fullFileName: string | null;
  briefFileName: string | null;
  gitBranch: string | null;
  cliVersion: string | null;
  /** 主版本文件头里原会话的 Token（含缓存）与估算成本 */
  tokens: number | null;
  costUsd: number | null;
}

export interface ExternalSessionList {
  /** 按导入时间倒序 */
  sessions: ExternalSessionSummary[];
  /** 已保留目录中无法载入的条目说明 */
  loadErrors: string[];
}

export interface ExternalSessionDetail {
  summary: ExternalSessionSummary;
  /** 实际显示的范围：只导入了简洁版时请求 full 也会返回 dialogue */
  view: ExternalView;
  detail: ConversationDetail;
}

/** 导入结果中的一个文件：失败时只有 error，成功时带所属条目与槽位 */
export interface ExternalImportItem {
  path: string;
  fileName: string;
  error: string | null;
  id: string | null;
  variant: ExternalVariant | null;
  /** 替换了同一槽位里先前导入的文件 */
  replaced: boolean;
  /** 所属条目已保留，新文件已同步写入应用数据目录 */
  kept: boolean;
}

export interface ExternalImportResult {
  items: ExternalImportItem[];
}

/* ----------------------------- 设置 ----------------------------- */

export interface SettingsInput {
  claudeDataDir: string;
  codexDataDir: string;
  /** Antigravity CLI 与 Gemini CLI 共用的根目录，留空为 ~/.gemini */
  geminiDataDir: string;
  /** Grok Build TUI 与 Grok CLI 的根目录，留空为 GROK_HOME，再为 ~/.grok */
  grokDataDir: string;
  /** 旧版 Cursor CLI 与 agent-transcripts 的根目录，留空为 ~/.cursor */
  cursorDataDir: string;
  /** 桌面应用的数据目录（仍名为 Cursor），留空为系统应用数据目录下的 Cursor */
  cursorAppDataDir: string;
  historyFile: string;
  projectsDir: string;
  sessionsDir: string;
  /** 导入时记住的云端根目录 → 本机目录 */
  importPathMappings: Record<string, string>;
}

export interface ResolvedClaudePaths {
  history: string;
  projects: string;
  sessions: string;
  historyExists: boolean;
  projectsExists: boolean;
  sessionsExists: boolean;
}

export interface ResolvedCodexPaths {
  root: string;
  history: string;
  sessions: string;
  archivedSessions: string;
  rootExists: boolean;
  historyExists: boolean;
  sessionsExists: boolean;
  archivedSessionsExists: boolean;
}

export interface ResolvedGeminiPaths {
  root: string;
  /** antigravity-cli/brain：每个 Antigravity CLI 会话一个目录 */
  antigravityConversations: string;
  /** tmp：每个项目一个目录，Gemini CLI 会话在其 chats/ 下 */
  geminiCliSessions: string;
  rootExists: boolean;
  antigravityConversationsExists: boolean;
  geminiCliSessionsExists: boolean;
}

export interface ResolvedGrokPaths {
  /** ~/.grok：TUI 2.x 在 agent-host/sessions，Grok CLI 1.x 在 sessions */
  grokRoot: string;
  /** ~/.cursor：旧版 Cursor CLI 与 agent-transcripts */
  cursorRoot: string;
  /** 桌面应用的 User/globalStorage/state.vscdb */
  desktopDb: string;
  grokRootExists: boolean;
  cursorRootExists: boolean;
  desktopDbExists: boolean;
}

export interface ResolvedPaths {
  claude: ResolvedClaudePaths;
  codex: ResolvedCodexPaths;
  gemini: ResolvedGeminiPaths;
  grok: ResolvedGrokPaths;
}

export interface SettingsView extends SettingsInput {
  configPath: string;
  resolved: ResolvedPaths;
}

/* ----------------------------- 应用内更新 ----------------------------- */

/** 检查到的新版本，来自 GitHub Release 上的 latest.json */
export interface UpdateInfo {
  version: string;
  currentVersion: string;
  /** 发布时间（RFC 3339），清单里没有时为 null */
  date: string | null;
  /** 比当前版本新的各版更新说明，新的在前，第一项是最新版；清单没带历史时只有最新版 */
  releases: ReleaseNotes[];
}

/** 一个版本的更新说明，即该版 Release 正文 */
export interface ReleaseNotes {
  version: string;
  /** 发布时间（RFC 3339），没有时为 null */
  date: string | null;
  notes: string | null;
}

/** `update-progress` 事件：下载中汇报字节数，下载完成并核对签名后进入安装 */
export interface UpdateProgress {
  phase: "downloading" | "installing";
  downloaded: number;
  total: number | null;
}
