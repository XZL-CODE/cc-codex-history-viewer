# Agent Note: Codex 子代理的用量并入根会话

Status: proposed

## Problem

Codex 的子代理（Ultra 主动派生、`spawn_agent`、`/review`、自动审查）各写一个 rollout。
对话详情能显示「子代理占 X%」，只因为解析器优先读 `session_meta.session_id`，而 Codex
0.142.0 起这个字段等于根线程 ID，并不是有意设计。全量历史派生会把父会话的 `token_count`
复制进子 rollout 并重写行时间戳，而 Codex 调用指纹含行时间戳，父会话早先的调用因此被
再算一次、标成子代理。需要决定 Codex 子代理的用量归到哪里，以及复制的历史怎样只计一次。

## Proposal

- Codex 子代理的调用与 Claude 一样并入根会话，标为子代理。理由：用户确认；
  `session_meta.session_id` 本身就是根线程 ID，口径与 Claude 子代理并入父会话一致。
- 复制进 fork / 子代理 rollout 的历史调用只计一次，归原会话。`token_count` 同时有 turn id
  与累计 `total_token_usage` 时，指纹由二者加本次用量构成，不含行时间戳与模型；缺字段的
  旧记录保持原指纹。索引缓存 schema 升到 v8。理由：Codex 复制历史时重写时间戳，复制的
  部分可能不带 `turn_context`；累计用量每次调用都增长，能区分同一 turn 里的不同调用。

## Acceptance criteria

- 复制的历史只计一次。
- 没有 `session_id` 的旧版子 rollout 按 `parent_thread_id` 逐级上溯，并入根会话。
- 子 rollout 与根会话共用 ID 时，会话列表与 `history.jsonl` 提示词关联仍以根 rollout 为准。

## Verification

合成 fixture 锁定：时间戳被重写、不带 `turn_context` 的复制与原调用指纹相同；同一 turn
用量相同但累计不同的调用计两次；同一文件累计不变的重发计一次；根会话加全量历史派生
子代理的索引中，根会话明细只把子代理自己的调用标为子代理，全局总量等于会话总量；子代理
比根会话结束得晚时，根会话仍在列表中、`session_files` 指向根 rollout、`history.jsonl`
里只有历史记录的提示词保留；没有 `session_id` 的子代理与孙代理按 `parent_thread_id`
上溯并入根会话，fixture 全部会话之和等于全局总量。未用真实 Codex 数据验证。

随 v0.17.1 发布（2026-12-01 08:10 UTC，macOS universal、Windows NSIS / MSI），`latest.json`
核对通过：版本 0.17.1，7 个平台条目都带签名，`history` 首项为本版。

## Related notes

- [对话详情的 Token 用量明细](../implemented/2026-09-28-conversation-usage-breakdown.md)
- [用量明细按子代理拆分](./2026-12-01-subagent-usage-breakdown.md)
