## v0.18.0 更新内容 / What's new

- **Token 用量明细按子代理拆分**：有子代理的会话，用量明细里多了「按子代理」表，每个子代理一行，显示名称、类型、调用次数、Token、估算成本和占比，按 Token 从多到少排序；点击一行跳到派出它的那次工具调用。Claude Code 的 Agent、Workflow（ultracode）和 Codex 的 spawn_agent 卡片上直接显示所派子代理的 Token 与成本，Workflow 卡片显示这次 run 全部子代理的合计。升级后首次启动会全量重建一次索引。

- **Token usage split by sub-agent**: sessions with sub-agents get a "By sub-agent" table in the token usage details, one row per sub-agent with its name, type, calls, tokens, estimated cost and share, most tokens first; click a row to jump to the tool call that started it. Claude Code Agent and Workflow (ultracode) cards and Codex spawn_agent cards show the tokens and cost of the sub-agents they started, and a Workflow card totals every sub-agent of that run. The first launch after upgrading rebuilds the index once.
