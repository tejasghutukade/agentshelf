// The command bar: one field for every kind of question (a leading symbol
// switches the mode), the scope token, and the ⌘K command palette that grows
// out of it.
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { MODE_HINT, MODE_KEY, MODE_LABEL, PALETTE_KEY, parseQuery, queryTerms, withMode, type BarMode } from "../format";
import { Icon, type IconName } from "../icons";

export type PaletteItem = {
  id: string;
  section: "Actions" | "Open document" | "Libraries" | "Recent searches";
  icon: IconName;
  label: string;
  meta?: string;
  keywords?: string;
  run: () => void;
};

const MODES: BarMode[] = ["ranked", "exact", "grep", "verify"];

/** The query, colored: mode prefix, query terms, regex syntax. */
function Mirror({ value }: { value: string }) {
  const p = parseQuery(value);
  const lead = value.length - value.replace(/^\s+/, "").length;
  const body = value.slice(lead);
  const prefixLen = p.mode === "ranked" ? 0 : 1;
  const prefix = body.slice(0, prefixLen);
  const rest = body.slice(prefixLen);
  let content: ReactNode = rest;
  if (p.mode === "ranked") {
    const terms = queryTerms(rest).map((t) => t.toLowerCase());
    content = rest.split(/(\s+)/).map((w, i) => {
      const k = w.replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, "").toLowerCase();
      const idx = terms.indexOf(k);
      return idx >= 0 ? (
        <span key={i} className={idx % 2 === 0 ? "q-term1" : "q-term2"}>
          {w}
        </span>
      ) : (
        w
      );
    });
  } else if (p.mode === "grep") {
    content = rest.split(/(\[[^\]]*\]|\\.|[?*+|(){}^$.])/).map((t, i) =>
      t.startsWith("[") || (t.startsWith("\\") && /\\[dwsDWS]/.test(t)) ? (
        <span key={i} className="rx-class">
          {t}
        </span>
      ) : /^[?*+|(){}^$.]$/.test(t) || t.startsWith("\\") ? (
        <span key={i} className="rx-meta">
          {t}
        </span>
      ) : (
        t
      ),
    );
  }
  return (
    <>
      {value.slice(0, lead)}
      {prefix && <span className="q-prefix">{prefix}</span>}
      {content}
    </>
  );
}

export function CommandBar({
  value,
  onChange,
  onSubmit,
  disabled,
  scopeLabel,
  scopeOff,
  onScope,
  ignoreCase,
  onIgnoreCase,
  palette,
  paletteOpen,
  onPaletteClose,
  inputRef,
}: {
  value: string;
  onChange: (v: string) => void;
  onSubmit: () => void;
  disabled: boolean;
  scopeLabel: string;
  scopeOff: boolean;
  onScope: () => void;
  ignoreCase: boolean;
  onIgnoreCase: (v: boolean) => void;
  palette: PaletteItem[];
  paletteOpen: boolean;
  onPaletteClose: () => void;
  inputRef: React.RefObject<HTMLInputElement | null>;
}) {
  const mode = parseQuery(value).mode;
  const mirror = useRef<HTMLDivElement>(null);
  const [pq, setPq] = useState("");
  const [active, setActive] = useState(0);
  const paletteInput = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (paletteOpen) {
      setPq("");
      setActive(0);
      requestAnimationFrame(() => paletteInput.current?.focus());
    }
  }, [paletteOpen]);

  useEffect(() => {
    if (paletteOpen) document.querySelector(".palette-item.active")?.scrollIntoView({ block: "nearest" });
  }, [active, paletteOpen]);

  const filtered = useMemo(() => {
    const q = pq.trim().toLowerCase();
    const match = (i: PaletteItem) => !q || `${i.label} ${i.keywords ?? ""} ${i.meta ?? ""}`.toLowerCase().includes(q);
    const out: PaletteItem[] = [];
    const counts: Record<string, number> = {};
    for (const i of palette) {
      if (!match(i)) continue;
      const cap = i.section === "Open document" ? (q ? 8 : 3) : i.section === "Recent searches" ? 4 : 50;
      counts[i.section] = (counts[i.section] ?? 0) + 1;
      if (counts[i.section] <= cap) out.push(i);
    }
    return out;
  }, [palette, pq]);

  function syncScroll() {
    if (mirror.current && inputRef.current) mirror.current.scrollLeft = inputRef.current.scrollLeft;
  }

  function onPaletteKey(e: React.KeyboardEvent) {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((a) => Math.min(filtered.length - 1, a + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((a) => Math.max(0, a - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      const item = filtered[active];
      if (item) {
        onPaletteClose();
        item.run();
      } else if (pq.trim()) {
        onPaletteClose();
        onChange(pq);
        setTimeout(onSubmit, 0);
      }
    } else if (e.key === "Escape") {
      e.preventDefault();
      onPaletteClose();
    }
  }

  let lastSection = "";
  return (
    <div className={`omni ${paletteOpen ? "open" : ""}`} role="search">
      {paletteOpen && (
        <div className="palette" role="listbox" aria-label="Commands" id="palette-list">
          {filtered.length === 0 && <span className="muted" style={{ padding: "10px 12px" }}>Press Enter to search for “{pq}”.</span>}
          {filtered.map((item, i) => {
            const head = item.section !== lastSection ? item.section : null;
            lastSection = item.section;
            return (
              <div key={item.id}>
                {head && <div className="label palette-label">{head}</div>}
                <button
                  className={`palette-item ${i === active ? "active" : ""} ${item.section === "Recent searches" ? "recent" : ""}`}
                  role="option"
                  aria-selected={i === active}
                  onMouseEnter={() => setActive(i)}
                  onClick={() => {
                    onPaletteClose();
                    item.run();
                  }}
                >
                  <Icon name={item.icon} />
                  <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{item.label}</span>
                  {item.meta && <span className="meta">{item.meta}</span>}
                </button>
              </div>
            );
          })}
        </div>
      )}
      <form
        className="query-field"
        onSubmit={(e) => {
          e.preventDefault();
          if (!paletteOpen) onSubmit();
        }}
      >
        <Icon name="search" size={18} />
        {paletteOpen ? (
          <div className="query-wrap">
            <input
              ref={paletteInput}
              className="query-input"
              style={{ color: "var(--ink)" }}
              value={pq}
              onChange={(e) => {
                setPq(e.target.value);
                setActive(0);
              }}
              onKeyDown={onPaletteKey}
              placeholder="Type a command, a document or a search…"
              aria-label="Command palette"
              aria-controls="palette-list"
              aria-activedescendant={undefined}
              onBlur={(e) => {
                if (!e.relatedTarget || !(e.relatedTarget as HTMLElement).closest(".omni")) onPaletteClose();
              }}
            />
          </div>
        ) : (
          <div className="query-wrap">
            <div className={`query-mirror ${mode}`} ref={mirror} aria-hidden="true">
              <Mirror value={value} />
            </div>
            <input
              ref={inputRef}
              className={`query-input ${mode}`}
              value={value}
              onChange={(e) => {
                onChange(e.target.value);
                requestAnimationFrame(syncScroll);
              }}
              onKeyUp={syncScroll}
              onSelect={syncScroll}
              placeholder={disabled ? "Add a document, then ask anything about it…" : "Ask your documents, or type = / “ for other modes…"}
              disabled={disabled}
              aria-label={`Search (${MODE_LABEL[mode]})`}
              spellCheck={false}
              autoComplete="off"
            />
          </div>
        )}
        <button type="button" className={`scope-token ${scopeOff ? "off" : ""}`} onClick={onScope} disabled={disabled} aria-label={`Search in: ${scopeLabel}`}>
          @ {scopeLabel}
        </button>
        <button type="submit" className="run-btn" disabled={disabled || (!paletteOpen && !parseQuery(value).text)} aria-label="Run">
          <Icon name="corner-down-left" />
        </button>
      </form>
      <div className="mode-row">
        {paletteOpen ? (
          <>
            <span className="mode-hint" style={{ marginLeft: 4 }}>
              ↑↓ move · ↵ run · esc close
            </span>
            <span className="mode-hint mono">{PALETTE_KEY}</span>
          </>
        ) : (
          <>
            {MODES.map((m) => (
              <button
                key={m}
                className={`mode-chip ${mode === m ? "on" : ""}`}
                onClick={() => {
                  onChange(withMode(value, m));
                  inputRef.current?.focus();
                }}
                aria-pressed={mode === m}
                disabled={disabled}
              >
                {MODE_KEY[m] && <span className="keycap">{MODE_KEY[m]}</span>}
                {MODE_LABEL[m]}
              </button>
            ))}
            {mode === "grep" ? (
              <button className="toggle" style={{ marginLeft: "auto" }} onClick={() => onIgnoreCase(!ignoreCase)} role="switch" aria-checked={ignoreCase}>
                <span className={`switch ${ignoreCase ? "on" : ""}`} />
                Ignore case
              </button>
            ) : (
              <span className="mode-hint">{MODE_HINT[mode]}</span>
            )}
          </>
        )}
      </div>
    </div>
  );
}
