## v0.17.1 更新内容 / What's new

- **Codex 子代理的用量并入根会话**：Codex 派生的子代理（包括 Ultra 推理档位主动派生的）的调用都计入发起它的根会话，在 Token 用量明细里标为子代理；旧版 Codex 写的子代理记录也能找到根会话。子代理比根会话结束得晚时，根会话不再从会话列表消失，它在 `history.jsonl` 里的提示词也不再丢失。
- **修正 Codex 重复计数**：Codex fork 会话或派生子代理时会把已有历史复制进新文件，这些复制的调用以前会被再算一次并标成子代理。现在只计一次，有 fork 或子代理的 Codex 会话，总量与子代理占比会降到实际值。升级后首次启动会全量重建一次索引。

- **Codex sub-agent usage rolls into the root conversation**: calls made by Codex sub-agents, including those Ultra reasoning effort spawns on its own, count toward the root conversation that started them and are marked as sub-agent calls in the token usage details; sub-agent records written by older Codex versions are linked to their root too. A root conversation no longer disappears from the session list when a sub-agent finishes after it, and its prompts from `history.jsonl` are no longer dropped.
- **Codex double counting fixed**: when Codex forks a conversation or spawns a sub-agent it copies the existing history into the new file, and those copied calls used to be counted again as sub-agent usage. They now count once, so Codex sessions with forks or sub-agents show lower, accurate totals and sub-agent shares. The first launch after upgrading rebuilds the index once.
