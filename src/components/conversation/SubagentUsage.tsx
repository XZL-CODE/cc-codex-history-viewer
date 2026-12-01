import { Bot } from "lucide-react";
import type { CallTokenFields, SubagentUsage } from "@/lib/types";
import { useT } from "@/i18n";
import { formatCost, formatNumber, formatTokens } from "@/lib/utils";

/** 一张工具卡片派出的全部子代理的合计（Workflow 一次 run 可派出多个） */
export interface SubagentCardUsage extends CallTokenFields {
  agents: number;
  calls: number;
  totalTokensIncludingCache: number;
  /** 有子代理无法定价时为 null */
  estCostUsd: number | null;
}

export function subagentCardKey(messageUuid: string, blockIndex: number): string {
  return `${messageUuid}#${blockIndex}`;
}

/** 按卡片汇总「按子代理」表里对上了派发调用的行 */
export function buildSubagentCards(rows: SubagentUsage[]): Map<string, SubagentCardUsage> {
  const cards = new Map<string, SubagentCardUsage>();
  for (const row of rows) {
    if (!row.card) continue;
    const key = subagentCardKey(row.card.messageUuid, row.card.blockIndex);
    const card = cards.get(key) ?? {
      agents: 0,
      calls: 0,
      uncachedInput: 0,
      cacheRead: 0,
      cacheCreation: 0,
      cacheCreation1h: 0,
      output: 0,
      reasoningOutput: 0,
      totalTokensIncludingCache: 0,
      estCostUsd: 0,
    };
    card.agents += 1;
    card.calls += row.calls;
    card.uncachedInput += row.uncachedInput;
    card.cacheRead += row.cacheRead;
    card.cacheCreation += row.cacheCreation;
    card.cacheCreation1h += row.cacheCreation1h;
    card.output += row.output;
    card.reasoningOutput += row.reasoningOutput;
    card.totalTokensIncludingCache += row.totalTokensIncludingCache;
    card.estCostUsd =
      card.estCostUsd === null || row.estCostUsd === null
        ? null
        : card.estCostUsd + row.estCostUsd;
    cards.set(key, card);
  }
  return cards;
}

/** 工具卡片标题行上的子代理用量：Token 与估算成本，悬停看输入 / 缓存 / 输出与调用次数 */
export function SubagentChip({ usage }: { usage: SubagentCardUsage }) {
  const t = useT();
  const cost = formatCost(usage.estCostUsd);
  const tokens = formatTokens(usage.totalTokensIncludingCache);
  const lines = [
    ...(usage.agents > 1
      ? [t("subagentTooltipCount", { count: formatNumber(usage.agents) })]
      : []),
    t("usageCallsCount", { count: formatNumber(usage.calls) }),
    t("usageUncachedLine", { value: formatNumber(usage.uncachedInput) }),
    t("usageCacheReadLine", { value: formatNumber(usage.cacheRead) }),
    usage.cacheCreation1h > 0
      ? t("usageCacheWriteTiersLine", {
          m5: formatNumber(usage.cacheCreation - usage.cacheCreation1h),
          h1: formatNumber(usage.cacheCreation1h),
        })
      : t("usageCacheWriteLine", { value: formatNumber(usage.cacheCreation) }),
    t("usageOutputLine", { value: formatNumber(usage.output) }) +
      (usage.reasoningOutput > 0
        ? ` (${t("reasoningOutputShort", { value: formatNumber(usage.reasoningOutput) })})`
        : ""),
  ];
  return (
    <span
      title={lines.join("\n")}
      className="ml-auto inline-flex min-w-0 shrink-0 items-center gap-1 rounded-md border border-border/70 bg-surface px-1.5 py-0.5 text-[10.5px] font-normal tabular-nums text-muted"
    >
      <Bot size={10} className="shrink-0" />
      <span className="truncate">
        {usage.agents > 1
          ? t("subagentChipMany", { count: formatNumber(usage.agents), tokens, cost })
          : t("subagentChip", { tokens, cost })}
      </span>
    </span>
  );
}
