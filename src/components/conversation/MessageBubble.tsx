import { memo } from "react";
import { Brain, Check, Copy, Gauge } from "lucide-react";
import type { ChatMessage, ContentBlock, MessageUsage } from "@/lib/types";
import { useCopy } from "@/hooks/useCopy";
import { useT } from "@/i18n";
import {
  absoluteTime,
  cacheHitRate,
  cn,
  formatCost,
  formatNumber,
  formatPercent,
  formatTokens,
  usageContext,
} from "@/lib/utils";
import { clipChars, plainSummary } from "@/lib/plainText";
import { Badge } from "@/components/ui";
import { AgentBadge } from "@/components/AgentBadge";
import { Collapsible } from "./Collapsible";
import { Markdown } from "./Markdown";
import { MarkText } from "./MarkText";
import { AttachmentBlock, ToolResultBlock, ToolUseBlock } from "./ToolBlock";
import { subagentCardKey, type SubagentCardUsage } from "./SubagentUsage";

export type RenderMode = "rendered" | "raw";

function TextBlock({
  block,
  markdown,
  regex,
}: {
  block: ContentBlock;
  markdown: boolean;
  regex: RegExp | null;
}) {
  const t = useT();
  const text = block.text ?? "";
  return (
    <div>
      {markdown ? (
        <Markdown text={text} regex={regex} />
      ) : (
        <div className="whitespace-pre-wrap break-words text-sm leading-relaxed text-foreground">
          <MarkText text={text} regex={regex} />
        </div>
      )}
      {block.truncated && (
        <p className="mt-1 text-[11px] text-warning">{t("blockTruncatedNote")}</p>
      )}
    </div>
  );
}

function ThinkingBlock({
  block,
  markdown,
  regex,
}: {
  block: ContentBlock;
  markdown: boolean;
  regex: RegExp | null;
}) {
  const t = useT();
  const text = block.text ?? "";
  // Codex 的思考摘要以「**标题**」开头：折叠时只显示去掉标记的首行
  const firstLine = text.split("\n").find((line) => line.trim() !== "") ?? "";
  const preview = clipChars(plainSummary(firstLine), 90);
  return (
    <Collapsible
      summary={
        <>
          <Brain size={12} className="shrink-0 text-muted" />
          <span className="text-foreground">{t("thinkingLabel")}</span>
          <span className="min-w-0 truncate font-normal text-muted">
            <MarkText text={preview} regex={regex} />
          </span>
        </>
      }
    >
      <div className="px-3 py-2 text-muted">
        {markdown ? (
          <Markdown text={text} regex={regex} />
        ) : (
          <pre className="whitespace-pre-wrap break-words font-sans text-[12.5px] leading-relaxed">
            <MarkText text={text} regex={regex} />
          </pre>
        )}
      </div>
      {block.truncated && (
        <p className="px-3 pb-2 text-[11px] text-warning">{t("blockTruncatedNote")}</p>
      )}
    </Collapsible>
  );
}

function BlockView({
  block,
  markdown,
  toolMarkdown,
  regex,
  subagentUsage,
}: {
  block: ContentBlock;
  markdown: boolean;
  /** 工具块里模型写的 Markdown（子代理报告、计划）是否渲染；只跟随开关，不看消息角色 */
  toolMarkdown: boolean;
  regex: RegExp | null;
  /** 工具卡片派出的子代理的用量 */
  subagentUsage?: SubagentCardUsage;
}) {
  const t = useT();
  switch (block.kind) {
    case "text":
      return <TextBlock block={block} markdown={markdown} regex={regex} />;
    case "thinking":
      return <ThinkingBlock block={block} markdown={markdown} regex={regex} />;
    case "tool_use":
      return (
        <ToolUseBlock
          block={block}
          markdown={toolMarkdown}
          regex={regex}
          subagentUsage={subagentUsage}
        />
      );
    case "tool_result":
      return <ToolResultBlock block={block} markdown={toolMarkdown} regex={regex} />;
    case "attachment":
      return <AttachmentBlock block={block} regex={regex} />;
    case "image":
      return (
        <div className="text-xs text-muted">🖼 {block.text ?? t("imageFallback")}</div>
      );
    default:
      return null;
  }
}

/** 单次调用的用量小标签：上下文 / 输出 / 成本，悬停看完整拆分；复制自其他会话的调用灰显 */
function UsageChip({ usage }: { usage: MessageUsage }) {
  const t = useT();
  const cost = usage.estCostUsd === null ? "—" : formatCost(usage.estCostUsd);
  const cacheWrite =
    usage.cacheCreation1h > 0
      ? t("usageCacheWriteTiersLine", {
          m5: formatNumber(usage.cacheCreation - usage.cacheCreation1h),
          h1: formatNumber(usage.cacheCreation1h),
        })
      : t("usageCacheWriteLine", { value: formatNumber(usage.cacheCreation) });
  const output =
    t("usageOutputLine", { value: formatNumber(usage.output) }) +
    (usage.reasoningOutput > 0
      ? ` (${t("reasoningOutputShort", { value: formatNumber(usage.reasoningOutput) })})`
      : "");
  const lines = [
    t("msgUsageTooltipModel", { model: usage.model }),
    ...(usage.effort ? [t("usageEffortLine", { value: usage.effort })] : []),
    t("usageUncachedLine", { value: formatNumber(usage.uncachedInput) }),
    t("usageCacheReadLine", { value: formatNumber(usage.cacheRead) }),
    cacheWrite,
    output,
    t("msgUsageHitRate", { value: formatPercent(cacheHitRate(usage)) }),
  ];
  if (usage.estimated) lines.push(t("estimatedTagTitle"));
  if (usage.approxPrice) lines.push(t("approxPriceTagTitle"));
  if (!usage.attributed) lines.push(t("msgUsageForeignNote"));
  return (
    <span
      title={lines.join("\n")}
      className={cn(
        "inline-flex min-w-0 items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10.5px] tabular-nums",
        usage.attributed
          ? "border-border/70 bg-background text-muted"
          : "border-dashed border-border text-muted/80"
      )}
    >
      <Gauge size={10} className="shrink-0" />
      <span className="truncate">
        {t("msgUsageChip", {
          context: formatTokens(usageContext(usage)),
          output: formatTokens(usage.output),
          cost,
        })}
        {usage.estimated && ` · ${t("estimatedTag")}`}
        {!usage.attributed && ` · ${t("msgUsageForeign")}`}
      </span>
    </span>
  );
}

function messagePlainText(message: ChatMessage): string {
  return message.blocks
    .filter((block) => block.kind === "text" && block.text)
    .map((block) => block.text as string)
    .join("\n\n");
}

export const MessageBubble = memo(function MessageBubble({
  message,
  highlighted,
  renderMode,
  regex,
  subagentCards,
}: {
  message: ChatMessage;
  highlighted: boolean;
  renderMode: RenderMode;
  regex: RegExp | null;
  /** 工具卡片键 → 这次调用派出的子代理用量（只在对话详情页有） */
  subagentCards?: Map<string, SubagentCardUsage>;
}) {
  const t = useT();
  const { copied, copy } = useCopy();
  const isUser = message.role === "user";
  // system = 斜杠命令的调用标记（如 /btw）；侧问命令的回复 CC 不持久化
  const isSystem = message.role === "system";
  // 用户输入保持原文；助手回复与思考按 Markdown 渲染
  const markdown = renderMode === "rendered" && !isUser && !isSystem;
  const copyable = messagePlainText(message);

  return (
    <div
      className={cn(
        "group rounded-lg border border-border bg-surface p-4 transition-shadow duration-500",
        isSystem && "border-dashed bg-surface/60",
        highlighted && "ring-2 ring-accent shadow-lg"
      )}
    >
      <div className="mb-2.5 flex flex-wrap items-center gap-2">
        <AgentBadge agent={message.agent} />
        {(isUser || isSystem) && (
          <Badge tone={isUser ? "accent" : "warning"}>
            {isUser ? t("roleUser") : t("commandBadge")}
          </Badge>
        )}
        {message.isSidechain && <Badge tone="muted">{t("sidechainBadge")}</Badge>}
        <span className="text-[11px] text-muted">
          {absoluteTime(message.timestamp)}
        </span>
        {message.usage && <UsageChip usage={message.usage} />}
        {copyable && (
          <button
            type="button"
            onClick={() => copy(copyable)}
            title={t("copyMessage")}
            className={cn(
              "ml-auto flex h-6 w-6 items-center justify-center rounded-md opacity-0 transition-opacity hover:bg-surface-2 group-hover:opacity-100 focus-visible:opacity-100",
              copied ? "text-success opacity-100" : "text-muted hover:text-accent"
            )}
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
          </button>
        )}
      </div>
      <div className="space-y-2">
        {message.blocks.map((block, index) => (
          <BlockView
            key={index}
            block={block}
            markdown={markdown}
            toolMarkdown={renderMode === "rendered"}
            regex={regex}
            subagentUsage={subagentCards?.get(subagentCardKey(message.uuid, index))}
          />
        ))}
      </div>
      {isSystem && message.agent === "claude" && (
        <p className="mt-2 text-[11px] text-muted">{t("commandReplyNote")}</p>
      )}
    </div>
  );
});
