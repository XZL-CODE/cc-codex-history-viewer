import { useEffect, useRef, useState } from "react";
import { ListTree } from "lucide-react";
import { useT } from "@/i18n";
import { cn } from "@/lib/utils";

export interface TocItem {
  /** 目标元素的 id */
  id: string;
  label: string;
  /** 1 表示上一项的子节 */
  level?: 0 | 1;
}

/** 区块顶部离滚动区域顶部不超过这个距离时，算作当前区块 */
const ACTIVE_OFFSET = 96;

/**
 * 页内目录：点击平滑滚到对应区块，滚动时高亮当前区块。
 * 放在页面的滚动区域（Layout 的 main）之内，sticky 跟随滚动。
 */
export function PageToc({
  items,
  className,
}: {
  items: TocItem[];
  className?: string;
}) {
  const t = useT();
  const asideRef = useRef<HTMLElement>(null);
  const [active, setActive] = useState<string | null>(null);

  useEffect(() => {
    const scroller = asideRef.current?.closest("main");
    if (!scroller || items.length === 0) return;
    let frame = 0;
    const update = () => {
      frame = 0;
      const top = scroller.getBoundingClientRect().top;
      const scrollable = scroller.scrollHeight > scroller.clientHeight + 4;
      const atBottom =
        scrollable &&
        scroller.scrollTop > 0 &&
        scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 4;
      let current: string | null = null;
      for (const item of items) {
        const element = document.getElementById(item.id);
        if (!element) continue;
        // 滚到底时最后一个区块够不到顶部，也算当前区块
        if (current === null || atBottom) current = item.id;
        else if (element.getBoundingClientRect().top - top <= ACTIVE_OFFSET) {
          current = item.id;
        }
      }
      setActive(current);
    };
    const schedule = () => {
      if (frame === 0) frame = requestAnimationFrame(update);
    };
    update();
    scroller.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    return () => {
      if (frame !== 0) cancelAnimationFrame(frame);
      scroller.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
    };
  }, [items]);

  const jump = (id: string) => {
    const element = document.getElementById(id);
    if (!element) return;
    const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    element.scrollIntoView({ behavior: reduceMotion ? "auto" : "smooth", block: "start" });
    setActive(id);
  };

  return (
    <aside
      ref={asideRef}
      className={cn("sticky top-6 rounded-lg border border-border bg-surface", className)}
    >
      <nav aria-label={t("tocTitle")}>
        <div className="flex items-center gap-1.5 border-b border-border px-3 py-2 text-xs font-semibold text-foreground">
          <ListTree size={13} className="text-muted" />
          {t("tocTitle")}
        </div>
        <ol className="py-1">
          {items.map((item) => (
            <li key={item.id}>
              <button
                type="button"
                onClick={() => jump(item.id)}
                aria-current={active === item.id ? "location" : undefined}
                className={cn(
                  "block w-full py-1.5 pr-3 text-left text-[11.5px] leading-snug transition-colors hover:bg-surface-2/70",
                  item.level === 1 ? "pl-6 text-muted" : "pl-3 text-foreground",
                  active === item.id && "bg-accent/10 font-medium text-accent"
                )}
              >
                {item.label}
              </button>
            </li>
          ))}
        </ol>
      </nav>
    </aside>
  );
}
