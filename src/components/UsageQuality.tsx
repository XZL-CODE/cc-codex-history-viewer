// 用量与成本的可信度标记：本机估算的 Token、按近似价格计的成本（目前只有 Grok Build 会出现）。

import { useT } from "@/i18n";
import { formatTokens } from "@/lib/utils";
import { Badge } from "./ui";

/** 行内小标签；两项都为 false 时不渲染 */
export function UsageQualityTags({
  estimated,
  approxPrice,
}: {
  estimated: boolean;
  approxPrice: boolean;
}) {
  const t = useT();
  if (!estimated && !approxPrice) return null;
  return (
    <>
      {estimated && (
        <Badge tone="muted" title={t("estimatedTagTitle")}>
          {t("estimatedTag")}
        </Badge>
      )}
      {approxPrice && (
        <Badge tone="outline" title={t("approxPriceTagTitle")}>
          {t("approxPriceTag")}
        </Badge>
      )}
    </>
  );
}

/** 合计下方的说明行：其中多少 Token 是估算、多少按近似价格计 */
export function UsageQualityNotes({
  estimatedTokens,
  approxPriceTokens,
}: {
  estimatedTokens: number;
  approxPriceTokens: number;
}) {
  const t = useT();
  return (
    <>
      {estimatedTokens > 0 && (
        <p className="text-[11px] text-muted">
          {t("estimatedTokensNote", { value: formatTokens(estimatedTokens) })}
        </p>
      )}
      {approxPriceTokens > 0 && (
        <p className="text-[11px] text-muted">
          {t("approxPriceNote", { value: formatTokens(approxPriceTokens) })}
        </p>
      )}
    </>
  );
}
