# Agent Note: 用量明细按子代理拆分

Status: proposed

## Problem

对话详情的 Token 用量明细把子代理的调用算进总量、按模型表和「子代理占 X%」，但只有一个
合计：看不出是哪个子代理、哪次派发花了多少，对话里派出子代理的工具卡片也没有用量。一次
ultracode workflow 可能派出上百个子代理，Codex 的 Ultra 档位也会主动派生，需要知道 Token
花在哪个子代理上。需要决定按什么单位拆分、在哪里显示，以及怎样把子代理对应回派出它的
工具调用。

## Proposal

- 一个子代理文件算一个子代理：Claude Code 的 `subagents/**/agent-<id>.jsonl`、Codex 的
  子代理 rollout、Antigravity / Gemini CLI 的子代理会话。子代理再派出的嵌套子代理也各算
  一个。理由：索引按文件归属用量，文件就是子代理的边界。
- 用量明细在按模型表下方加「按子代理」表，只在会话有子代理调用时出现。每行显示名称、
  类型、调用次数、Token、估算成本和占会话总量的比例，按 Token 从多到少排序，超过 10 行
  时折叠其余。理由：用户确认要这张表；排序与按模型表一致；ultracode 会话的子代理可能
  上百个。
- 名称和类型显示记录里的原值：Claude Code 读子代理旁 `agent-<id>.meta.json` 的
  `description` 与 `agentType`；Codex 读子代理 `session_meta` 的 `agent_nickname` 与
  `agent_role`，`/review` 与自动审查按 `source` 显示；都没有时显示子代理 ID。理由：与
  推理档位一样只显示原值，不翻译、不推测。
- 对话里派出子代理的工具卡片显示这个子代理的 Token 与估算成本，悬停看输入 / 缓存 / 输出
  和调用次数；点击表里的行跳到这张卡片。对应关系：
  - Claude Code 的 Agent / Task 调用：工具结果里的 `agentId`，或 `meta.json` 的 `toolUseId`。
  - Claude Code 的 Workflow 调用：工具结果里的 `runId` 对应 `subagents/workflows/<runId>/`，
    卡片显示这次 run 全部子代理的合计与个数。
  - Codex 的 `spawn_agent`：输出里的 `agent_id`（多代理 V1）对应子代理线程 ID，或
    `task_name`（V2）对应子代理 `session_meta.agent_path`。

  理由：用户确认要卡片用量；这些字段由派发方写下，对应关系是确定的。
- 对不上派发调用的子代理只出现在表里，卡片不显示用量；嵌套子代理也只出现在表里，不计入
  上一级子代理的卡片。理由：不按时间或顺序猜测对应关系。
- 调用图、大纲每轮数字和消息用量标签仍不含子代理；不提供打开子代理自身对话内容的入口。
  理由：不在本次范围内，调用图仍只表示本文件的上下文。
- 索引为每条调用记下它来自哪个子代理文件，缓存 schema 升到 v9，升级后首次启动全量重建
  一次。理由：Codex 子代理与根会话共用会话 ID，只能在索引阶段按文件区分。

## Risks

- Codex 的对应关系只按上游源码核对过，没有真实 rollout 验证。
- 更早的 Claude Code 如果没有 `meta.json`，名称和类型只能显示子代理 ID；Agent / Task 卡片
  仍可按工具结果里的 `agentId` 对应。

## Verification

合成 fixture 锁定：Claude 的 Agent 调用按工具结果的 `agentId` 对应（没有 `meta.json` 时只有
ID）或按 `meta.json` 的 `toolUseId` 对应，一次 Workflow run 的子代理都挂到同一张卡片，Bash
结果里的 `agentId` 不算派发，workflow 的 `journal.jsonl` 不产生行；Codex 的 `spawn_agent` 按
V1 的 `agent_id` 与 V2 的 `task_name` 对应，shell 输出不算派发，`/review` 子代理类型为
`review` 且不挂卡片；两个派发调用对上同一子代理时不挂卡片；有未知定价调用的行成本为空；
各行之和等于子代理调用之和。本机真实 Claude Code 记录中，8 个 web-fetch 子代理各自对上
Agent 卡片，一次 ultracode workflow 的 8 个子代理都对上 Workflow 卡片；前端在浏览器里用这些
记录渲染，核对了浅色 / 深色、1280 / 760 宽度与点击行跳到卡片。Codex 部分没有用真实 rollout
验证。

## Related notes

- [对话详情的 Token 用量明细](../implemented/2026-09-28-conversation-usage-breakdown.md)
- [Codex 子代理的用量并入根会话](./2026-12-01-codex-subagent-usage.md)
