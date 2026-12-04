# Agent Note: 第四个来源 Grok Build

Status: proposed

## Problem

Cursor 于 2026 年 11 月 30 日改名为 Grok Build：桌面应用改叫 Grok Build 桌面应用；xAI 的终端工具 `grok` 成为配套的
Grok Build TUI，从 2.0.5 起换用 Cursor 的 agent harness，`cursor-agent update --channel grok` 也把 Cursor CLI 换成
同一个程序。用户要求新增一个来源，兼容这一家族在本机留下的全部会话。各处存储互不相同，都没有官方文档：

- Grok Build TUI 2.x（`grok`，以及切换后的 `agent`、`cursor-agent`）：`~/.grok/agent-host/sessions/<会话 ID>/`。
  `meta.json` 有标题、工作目录与起止时间；`usage.json` 有逐轮、分模型的 Token，没有金额；正文在 `session.sqlite` 的
  `agentKv:blob:<sha256>` 里，消息是 JSON（text、reasoning、tool-call、tool-result），顺序记在 protobuf 根节点里。
  Prompt 历史仍写在 `~/.grok/sessions/<编码后的工作目录>/prompt_history.jsonl`。
- Grok CLI 1.x：`~/.grok/sessions/<编码后的工作目录>/<会话 ID>/`，JSONL 与 JSON，带逐轮 Token 与金额；源码公开。
- 桌面应用（原 Cursor）：`<应用数据>/Cursor/User/globalStorage/state.vscdb`。旧会话的消息是 `bubbleId:<会话>:<消息>`
  一条一行的 JSON；新会话只存 `conversationState`，消息在与 2.x 同格式的 `agentKv:blob` 里。`composerData` 在样本里
  有 v10 到 v18 共 8 个版本。
- Cursor CLI（未切换的旧版）：`~/.cursor/chats/<工作目录的 md5>/<会话 ID>/store.db`，同样是 blob 加 protobuf 根节点。
- `~/.cursor/projects/<slug>/agent-transcripts/`：桌面应用与 Cursor CLI 另写的转录，只有文字与工具调用，没有结果、
  时间、模型与 Token；样本里 113 份全部能在桌面应用数据库里按 ID 找到。

需要决定来源名称、覆盖范围、怎么读这些存储。Token 与成本见
[Grok Build 的 Token 与成本](./2026-12-03-grok-build-usage.md)。

## Proposal

- 来源名为 Grok Build，内部 ID 为 `grok`，概览筛选增加这一项。理由：用户确认名称；与 Antigravity 一样用产品名而
  不用模型名，Grok Build 里也能选 Claude、GPT；`grok` 与命令、`~/.grok`、`GROK_HOME` 一致。内部 ID 是稳定 ID、路由
  与缓存键的一部分，以后不改。
- 覆盖上述全部存储。会话的「来源」显示 `grok-tui`（2.x）、`grok-cli`（1.x）、`grok-desktop`、`cursor-cli`，Resume
  命令随之变化，桌面应用的会话不给命令。理由：用户要求全兼容。
- 读 SQLite，只读：以只读方式打开，数据库被锁时改用 immutable 方式；不写入、不整库复制，只读会话正文用到的键，
  不读检查点、代码块 diff 等。protobuf 只解析会话根节点里给出消息顺序的字段。理由：2.x、桌面应用与 Cursor CLI
  的正文只存在 SQLite 里；桌面数据库常见几百 MB 到几十 GB，且正被应用写入。Antigravity 的「不读 SQLite 与
  protobuf」只约束那个来源。
- 2.x、桌面应用的新会话与 Cursor CLI 共用一套 blob 读取：按根节点给出的顺序取 JSON 消息，工具结果按 `toolCallId`
  配对。桌面应用的旧会话按 `fullConversationHeadersOnly` 或 `composerConvHeaders:*` 分块里的顺序读 `bubbleId`，
  没列在顺序里的消息是副本，不读。理由：样本与公开资料都显示两种结构并存。
- 同一会话 ID 只算一次：数据库优先，agent-transcripts 只补数据库里没有、或根节点解析失败的会话。理由：样本里
  转录全是桌面会话的副本，ID 一致。
- 子代理不单独列为会话与 Prompt，并入父会话，与其他来源一致。
- 数据目录：Grok 为设置 `grokDataDir` → `GROK_HOME` → `~/.grok`；Cursor 为 `cursorDataDir` → `~/.cursor`（Linux
  另查 `~/.config/cursor`）；桌面应用为 `cursorAppDataDir` → 各系统应用数据目录下的 `Cursor`。理由：改名后目录名
  未变（3.32.25 样本、论坛工作人员答复）；各项可单独覆盖。

## 待确认

- 桌面应用里 946 个会话既没有消息顺序表也没有内联消息，其中多少是只存 `conversationState` 的新会话、多少是空
  草稿，用真实数据核对。现在的实现：`composerData` 里看不出任何消息的会话不列出，有 `conversationState` 但解析
  不出消息的会话也不列出，由转录补上。
- 2.x 压缩上下文后，最新根节点可能不再列出被压缩的早期消息；是否从检查点里的旧根节点补回，用真实数据核对。现在
  只读最新根节点。
- Grok CLI 1.x 本机没有样本，按公开源码实现，用合成样本测试。

## Risks

- 各种格式都闭源或随版本变化（桌面会话已有 8 个版本），只能事后跟进。
- 只存 `conversationState` 的桌面会话没有逐条消息时间，只能用会话起止时间与转录里精确到分钟的 `<timestamp>`
  标签；这类会话在活跃度日历与小时分布上不准。
- `state.vscdb` 的 `lastUpdatedAt` 自 3.27.14 起只在用户发消息时更新，增量索引要按会话内容判断变化。

## Verification

- `tests/grok_index.rs` 在临时目录里生成全部存储的合成样本（TUI 2.x、Grok CLI 1.x 与其子代理、桌面应用的 bubble
  会话、只存 `conversationState` 的会话、子代理与空草稿、Cursor CLI `store.db`、转录），钉住：每个会话只列一次并
  归到正确的项目，转录只补数据库里没有的会话，Prompt 历史与会话合并，详情按顺序显示消息与工具结果，全文搜索读
  数据库，未变化的会话从缓存读取、改动一个桌面会话只重解析这一个。
- `grok_parser`、`grok_store` 的单元测试钉住 `<user_query>` 提取、`<timestamp>` 解析、桌面会话的虚拟路径、slug 与
  md5 对应工作目录、按 ID 在根节点里找到消息列表。
- 局限：protobuf 根节点与桌面会话的结构按本机样本推断，合成样本按同样的推断构造，还没有用真实数据库跑过完整
  索引。

## Related notes

- [Grok Build 的 Token 与成本](./2026-12-03-grok-build-usage.md)
- [第三个来源 Antigravity](../implemented/2026-11-20-antigravity-source.md)
