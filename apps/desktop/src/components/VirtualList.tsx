// A windowed list for long, variable-height content (results, outlines,
// documents). Only visible rows are in the DOM.
import { useRef, type KeyboardEvent, type ReactNode } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

export function VirtualList<T>({
  items,
  estimate,
  render,
  getKey,
  className = "",
  overscan = 6,
  ariaLabel,
  footer,
}: {
  items: T[];
  estimate: (index: number) => number;
  render: (item: T, index: number) => ReactNode;
  getKey: (item: T, index: number) => string | number;
  className?: string;
  overscan?: number;
  ariaLabel?: string;
  footer?: ReactNode;
}) {
  const parent = useRef<HTMLDivElement>(null);
  const v = useVirtualizer({
    count: items.length,
    getScrollElement: () => parent.current,
    estimateSize: estimate,
    getItemKey: (i) => getKey(items[i], i),
    overscan,
  });

  // Arrow keys move between focusable rows ([data-nav]); the list scrolls
  // to keep the focused row rendered.
  function onKeyDown(e: KeyboardEvent<HTMLDivElement>) {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const root = parent.current;
    if (!root) return;
    const nodes = Array.from(root.querySelectorAll<HTMLElement>("[data-nav]"));
    const i = nodes.indexOf(document.activeElement as HTMLElement);
    const next = nodes[i + (e.key === "ArrowDown" ? 1 : -1)];
    if (next) {
      e.preventDefault();
      next.focus();
      next.scrollIntoView({ block: "nearest" });
    } else if (i === -1 && nodes[0]) {
      e.preventDefault();
      nodes[0].focus();
    }
  }

  return (
    <div ref={parent} className={`evidence-scroll ${className}`} onKeyDown={onKeyDown} role="list" aria-label={ariaLabel}>
      <div style={{ height: v.getTotalSize(), position: "relative", width: "100%" }}>
        {v.getVirtualItems().map((row) => (
          <div
            key={row.key}
            data-index={row.index}
            ref={v.measureElement}
            role="listitem"
            style={{ position: "absolute", top: 0, left: 0, width: "100%", transform: `translateY(${row.start}px)` }}
          >
            {render(items[row.index], row.index)}
          </div>
        ))}
      </div>
      {footer}
    </div>
  );
}
