# Agent Note: Grok Build 的 Token 与成本

Status: proposed

## Problem

用户要求 Grok Build 来源里价格页上的模型都能算出成本。本机记录里：Grok Build TUI 2.x 的 `usage.json` 有逐轮、分模型的
Token，没有金额；Grok CLI 1.x 有 Token 与金额（`costUsdTicks`）；桌面应用 3.x 的 `tokenCount` 在样本里只有 3% 的
回复不为 0，含义不明；Cursor CLI 与转录没有 Token。桌面应用另有记录的上下文大小：约一半用户消息带
`contextWindowStatusAtCreation.tokensUsed`，部分会话带 `promptTokenBreakdown`（系统提示、工具定义等各项的 Token
估算）。用户在「从账户拉官方用量」与「本机估算」之间选择本机估算。

## Proposal

- 有记录用记录：2.x 用 `usage.json` 的 Token；1.x 用 Token 与记录金额（`costUsdTicks`，1e10 = 1 美元）。其余按下面
  的规则估算。界面上估算值一律标「估算」，概览合计含估算时也标出。理由：用户要求都能算出成本；估算与记录不加区分
  会被当成真实值。
- 2.x 与 1.x 的 Token 归一：`inputTokens` 含缓存读写，非缓存输入 = `inputTokens − cachedReadTokens −
  cacheCreationTokens`，缓存读 = `cachedReadTokens`，缓存写 = `cacheCreationTokens`，输出 = `outputTokens`（已含
  推理），推理输出 = `reasoningTokens`。用量只有逐轮数，详情页的逐次柱图与每条助手消息的用量标签改按轮显示。
  理由：1.x 源码里 prompt = input + cache_read + cache_creation、output 含 reasoning；2.x 字段同名同结构，本机 22 轮
  记录里缓存读写之和从未超过 `inputTokens`、推理从未超过输出，缓存读约占输入的 86%；逐次调用的用量不落盘。
- 估算（桌面应用、Cursor CLI、只剩转录的会话）：每段以工具调用或回复结束的助手输出算一次模型调用。输入 = 本轮
  开始时的上下文 + 本轮此前各步新增的内容；轮首上下文优先用记录的 `tokensUsed`，没有时用系统提示与工具定义的
  开销（取 `promptTokenBreakdown`，没有则取同来源会话的中位数）加上历史消息的估算。输出 = 回复、可见思考与工具
  调用参数的估算。文字按字符折算 Token（中日韩字符约 1 个 1 Token，其他约 4 个字符 1 Token），有
  `promptTokenBreakdown` 时用其中的字符数与 Token 数校准。理由：上下文大小是记录值，决定成本的输入大头因此不靠猜；
  不引入分词器依赖。
- 估算的缓存按前缀缓存推断：每次调用里上一次调用已有的部分记为缓存读，新增部分记为缓存写（模型有缓存写价时）
  或非缓存输入；与上一次调用相隔超过 5 分钟的整段按未命中。理由：缓存命中对金额影响可达十倍，不推断会严重高估。
- 价格取 Grok Build 官方「Models & pricing」页的每百万 Token 价格（输入 / 缓存写 / 缓存读 / 输出），写在
  `pricing.rs` 里，覆盖页上的内含模型（Composer、Grok）与当前、旧的第三方模型；Fast 变体按页上的 (Fast) 行，模型名
  先去掉推理档位与 thinking 后缀。不计 Teams 的 Token Rate、数据驻留加价与 Max Mode 加价。金额是 API 等价估算，不
  代表订阅的实际扣费，界面说明写明。理由：这是 Grok Build 自己公布的计费价；与其他来源一样硬编码，可审查、可测试。
- Auto（`default`）在记录里看得出实际模型时按实际模型计，看不出时按 Composer 2.5 计，并标「价格近似」；Fast 调用
  遇到页上没有 (Fast) 行的模型按普通行计，同样标「价格近似」。页上没有的其他模型（旧版 Composer、GPT-5 系列、
  Qwen3 Max 等较早的模型）不计价，与其他来源的未知模型一样显示为未知价格。理由：个人版 Auto 只有 Cost 模式，
  按内含模型计费；用户只要求价格页上的 Grok、Composer 与较新的主流模型算出成本。

## Alternatives considered

- 从账户拉官方用量：每次请求的 Token 与金额都带会话 ID，可以精确对应；但要读本机登录凭证并访问未公开接口，
  用户选择不采用。
- 估算不计入、显示「未记录」：用户要求都能算出成本，不采用。

## Risks

- 估算看不到服务端注入的内容与被隐藏的思考，缓存命中也是推断，单个会话的误差可能达数倍；记录了上下文大小的
  会话误差较小。
- 价格页没有日期，改价要发版更新；套餐内抵扣与限时价不反映在金额里。
- 不为 0 的 `tokenCount` 含义不明，不使用。

## Verification

- `tests/grok_index.rs` 的 `recorded_usage_is_kept_and_the_rest_is_estimated` 钉住：2.x 与 1.x 的记录 Token 与 1.x
  记录金额原样计入，1.x 子代理不重复计；桌面会话按记录的 `tokensUsed` 估算；没有开销样本的会话取同来源中位数，
  Auto 按 Composer 2.5 计并标价格近似；页上没有的模型不计价。
- `grok_usage` 的单元测试钉住字符折算与校准、前缀缓存读、超过 5 分钟按未命中、无缓存写价的模型按输入计、同一段的
  多个工具调用算一次调用、记录的上下文优先、开销只在未命中时计入新增部分。
- `pricing` 的 `grok_build_*` 测试钉住模型名归一（档位、thinking、日期、`[fast=…]` 参数、Claude 名称顺序）、价格页
  上的模型与 Fast 行、Auto 与 Fast 回落的近似标记、缓存写价。
- 局限：估算规则只在合成数据上验证，与官方用量的偏差未用真实会话核对。

## Related notes

- [第四个来源 Grok Build](./2026-12-03-grok-build-source.md)
- [Antigravity 按 API 原价估算成本](./2026-11-26-gemini-pricing.md)
