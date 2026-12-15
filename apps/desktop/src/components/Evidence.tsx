// The left column: where results appear, every matching line, a verdict,
// the library, a document's text coverage, or the first-run welcome.
import { useMemo, useState } from "react";
import type { DocumentInfo, GrepMatch, GrepResponse, MatchChannel, PageInfo, SearchHit, VerifyResponse } from "../api";
import {
  CHANNEL_CLASS,
  CHANNEL_LABEL,
  MATCH_KIND_LABEL,
  docTitle,
  fileName,
  kindLabel,
  num,
  isSlides,
  pageLabel,
  plural,
} from "../format";
import { Snippet, snippetText } from "../highlight";
import { Icon } from "../icons";
import { VirtualList } from "./VirtualList";

// ---------------------------------------------------------------- grouping

export type DocGroup = {
  documentId: number;
  title: string;
  path: string;
  kind: string;
  /** Pages (PDF) or bytes (text) along which hits are placed. */
  extent: number;
  byPage: boolean;
  hits: SearchHit[];
};

const BUCKETS = 40;

export function groupHits(hits: SearchHit[], docsById: Map<number, DocumentInfo>): DocGroup[] {
  const groups = new Map<number, DocGroup>();
  for (const h of hits) {
    let g = groups.get(h.document_id);
    if (!g) {
      const d = docsById.get(h.document_id);
      const byPage = h.page_start != null;
      const extent = byPage
        ? (d?.page_count ?? Math.max(...hits.filter((x) => x.document_id === h.document_id).map((x) => x.page_end ?? 1)))
        : (d?.text_bytes ?? Math.max(...hits.filter((x) => x.document_id === h.document_id).map((x) => x.byte_end)));
      g = {
        documentId: h.document_id,
        title: d ? docTitle(d) : (h.title ?? fileName(h.path)),
        path: h.path,
        kind: d?.kind ?? (h.path.toLowerCase().endsWith(".pdf") ? "pdf" : "text"),
        extent: Math.max(1, extent),
        byPage,
        hits: [],
      };
      groups.set(h.document_id, g);
    }
    g.hits.push(h);
  }
  return [...groups.values()];
}

/** Position of a hit along its document, 0..1. */
export function hitPosition(h: { page_start: number | null; byte_start: number }, g: { extent: number; byPage: boolean }) {
  if (g.byPage && h.page_start != null) return g.extent <= 1 ? 0 : (h.page_start - 1) / (g.extent - 1);
  return Math.min(1, h.byte_start / g.extent);
}

const CHANNELS: MatchChannel[] = ["words", "exact", "semantic"];

/** TileBar rows: one per match channel present, cells = hit counts per bucket. */
function tileRows(g: DocGroup): { channel: MatchChannel; cells: number[] }[] {
  return CHANNELS.map((channel) => {
    const cells = new Array<number>(BUCKETS).fill(0);
    for (const h of g.hits) {
      if (!h.matched_by.includes(channel)) continue;
      cells[Math.min(BUCKETS - 1, Math.floor(hitPosition(h, g) * BUCKETS))]++;
    }
    return { channel, cells };
  }).filter((r) => r.cells.some((c) => c > 0));
}

export function channelsIn(hits: SearchHit[]): MatchChannel[] {
  return CHANNELS.filter((c) => hits.some((h) => h.matched_by.includes(c)));
}

function TileBar({ group, onPick }: { group: DocGroup; onPick: (h: SearchHit) => void }) {
  const rows = tileRows(group);
  function pick(bucket: number) {
    const h = group.hits.find((x) => Math.min(BUCKETS - 1, Math.floor(hitPosition(x, group) * BUCKETS)) === bucket);
    if (h) onPick(h);
  }
  return (
    <div className="tilebar" aria-hidden="true">
      {rows.map((r) => (
        <div className="tile-row" key={r.channel}>
          {r.cells.map((n, i) => (
            <span
              key={i}
              className={`tile ${n > 0 ? CHANNEL_CLASS[r.channel] : ""} ${n === 1 ? "l1" : n === 2 ? "l2" : ""}`}
              onClick={n > 0 ? () => pick(i) : undefined}
              style={n > 0 ? { cursor: "pointer" } : undefined}
            />
          ))}
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- search results

export function SearchEvidence({
  groups,
  total,
  ms,
  terms,
  activeRef,
  activeDoc,
  onOpenHit,
}: {
  groups: DocGroup[];
  total: number;
  ms: number;
  terms: string[];
  activeRef: string | null;
  activeDoc: number | null;
  onOpenHit: (h: SearchHit) => void;
}) {
  const [expanded, setExpanded] = useState<Set<number>>(new Set());
  const channels = useMemo(() => channelsIn(groups.flatMap((g) => g.hits)), [groups]);
  return (
    <>
      <div className="col-head">
        <div className="col-title-row">
          <h2 className="col-title">Where it appears</h2>
          <span className="col-sum">
            {plural(total, "passage")} · {plural(groups.length, "document")} · {Math.round(ms)} ms
          </span>
        </div>
        <div className="legend" aria-label="Match types">
          {channels.map((c) => (
            <span className="chip" key={c}>
              <span className={`swatch ${CHANNEL_CLASS[c]}`} />
              {CHANNEL_LABEL[c]}
            </span>
          ))}
        </div>
      </div>
      <VirtualList
        ariaLabel="Results by document"
        items={groups}
        getKey={(g) => g.documentId}
        estimate={(i) => (groups[i].documentId === activeDoc ? 300 : 96)}
        render={(g) => {
          const active = g.documentId === activeDoc;
          const all = expanded.has(g.documentId);
          const shown = active ? (all ? g.hits : g.hits.slice(0, 5)) : [];
          return (
            <div className="list-gap">
              <div className={`card ${active ? "active" : ""}`}>
                <button className="card-head" data-nav onClick={() => onOpenHit(g.hits[0])} style={{ textAlign: "left" }}>
                  <span className="card-title">{g.title}</span>
                  <span className="card-meta">{g.byPage ? plural(g.extent, "page") : kindLabel(g.kind)}</span>
                  <span className="card-count tnum" aria-label={`${g.hits.length} passages`}>
                    {g.hits.length}
                  </span>
                </button>
                <TileBar group={g} onPick={onOpenHit} />
                {active && (
                  <div className="passages">
                    {shown.map((h) => (
                      <button
                        key={h.ref}
                        className={`passage ${h.ref === activeRef ? "on" : ""}`}
                        data-nav
                        onClick={() => onOpenHit(h)}
                        aria-current={h.ref === activeRef}
                      >
                        <span className="passage-page">{pageLabel(h.page_start, h.page_end, isSlides(h.path)) || "—"}</span>
                        <span className="passage-body">
                          {sectionLabel(h.section, g.title) && <span className="passage-section">{sectionLabel(h.section, g.title)}</span>}
                          <span className="passage-quote">
                            <Snippet text={h.snippet} terms={terms} />
                          </span>
                        </span>
                      </button>
                    ))}
                    {g.hits.length > 5 && (
                      <button
                        className="more-row link"
                        onClick={() =>
                          setExpanded((s) => {
                            const n = new Set(s);
                            if (all) n.delete(g.documentId);
                            else n.add(g.documentId);
                            return n;
                          })
                        }
                      >
                        {all ? "Show fewer" : `Show all ${g.hits.length} passages`}
                      </button>
                    )}
                  </div>
                )}
              </div>
            </div>
          );
        }}
      />
    </>
  );
}

/** The section of a hit, or nothing when the header only names the document. */
export function sectionLabel(section: string, docTitle: string): string | null {
  const last = lastSection(section);
  const stem = (s: string) => s.replace(/\s*\(.*\)\s*$/, "").toLowerCase();
  return stem(last) === stem(docTitle) || section.split(" › ").length === 1 ? null : last;
}

/** The innermost part of a contextual header ("Title › Section › Sub"). */
export function lastSection(section: string): string {
  const parts = section.split(" › ");
  return parts[parts.length - 1] || section;
}

// ---------------------------------------------------------------- grep

type GrepRow = { kind: "head"; title: string; count: number; key: string } | { kind: "match"; m: GrepMatch; index: number };

/** Mark the match in a grep line, when the pattern is also valid JavaScript regex. */
function GrepLine({ line, re }: { line: string; re: RegExp | null }) {
  const m = re ? re.exec(line) : null;
  if (!m || m[0].length === 0) return <>{line}</>;
  return (
    <>
      {line.slice(0, m.index)}
      <mark className="mark-term1" style={{ fontWeight: 600, borderRadius: 3 }}>
        {m[0]}
      </mark>
      {line.slice(m.index + m[0].length)}
    </>
  );
}

export function GrepEvidence({
  data,
  pattern,
  ignoreCase,
  docsById,
  activeIndex,
  onOpen,
}: {
  pattern: string;
  ignoreCase: boolean;
  data: GrepResponse;
  docsById: Map<number, DocumentInfo>;
  activeIndex: number | null;
  onOpen: (index: number) => void;
}) {
  const rows = useMemo(() => {
    const out: GrepRow[] = [];
    const counts = new Map<number, number>();
    for (const m of data.matches) counts.set(m.document_id, (counts.get(m.document_id) ?? 0) + 1);
    let last = -1;
    data.matches.forEach((m, index) => {
      if (m.document_id !== last) {
        const d = docsById.get(m.document_id);
        out.push({ kind: "head", title: d ? docTitle(d) : fileName(m.path), count: counts.get(m.document_id) ?? 0, key: `h${index}` });
        last = m.document_id;
      }
      out.push({ kind: "match", m, index });
    });
    return out;
  }, [data, docsById]);
  const docCount = new Set(data.matches.map((m) => m.document_id)).size;
  const re = useMemo(() => {
    try {
      return new RegExp(pattern, ignoreCase ? "i" : "");
    } catch {
      return null;
    }
  }, [pattern, ignoreCase]);
  return (
    <>
      <div className="col-head">
        <div className="col-title-row">
          <h2 className="col-title">Every matching line</h2>
          <span className="col-sum">
            {num(data.matches.length)}
            {data.truncated ? "+" : ""} lines · {plural(docCount, "document")}
          </span>
        </div>
        <span className="body2">
          In document order, with a line of context either side.
          {data.truncated ? " Showing the first matches; narrow the pattern to see the rest." : ""}
        </span>
      </div>
      <VirtualList
        ariaLabel="Matching lines"
        items={rows}
        getKey={(r) => (r.kind === "head" ? r.key : r.m.ref + r.index)}
        estimate={(i) => (rows[i].kind === "head" ? 36 : 96)}
        render={(r) =>
          r.kind === "head" ? (
            <div className="grep-group-head">
              <span className="t">{r.title}</span>
              <span className="col-sum">{plural(r.count, "line")}</span>
            </div>
          ) : (
            <div className="list-gap" style={{ paddingBottom: 8 }}>
              <button
                className={`grep-card ${r.index === activeIndex ? "active" : ""}`}
                data-nav
                onClick={() => onOpen(r.index)}
              >
                <span className="grep-meta">
                  {r.m.page != null ? `p. ${r.m.page} · ` : ""}line {num(r.m.line_number)}
                </span>
                <span className="grep-text">
                  {r.m.before.slice(-1).map((b, i) => (
                    <span key={`b${i}`} className="ctx">
                      {b || " "}
                    </span>
                  ))}
                  <span className="hit">
                    <GrepLine line={r.m.line} re={re} />
                  </span>
                  {r.m.after.slice(0, 1).map((a, i) => (
                    <span key={`a${i}`} className="ctx">
                      {a || " "}
                    </span>
                  ))}
                </span>
              </button>
            </div>
          )
        }
      />
    </>
  );
}

// ---------------------------------------------------------------- verify

export function VerifyEvidence({
  data,
  ms,
  docsById,
  activeIndex,
  onOpen,
}: {
  data: VerifyResponse;
  ms: number;
  docsById: Map<number, DocumentInfo>;
  activeIndex: number | null;
  onOpen: (index: number) => void;
}) {
  return (
    <div className="evidence-scroll" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
      <div className={`verdict ${data.found ? "" : "miss"}`} role="status">
        <div className="verdict-head">
          <div className={`seal ${data.found ? "" : "miss"}`}>
            <Icon name={data.found ? "check" : "x"} />
          </div>
          <div>
            <div className="verdict-title">{data.found ? "Found in the source" : "Not found"}</div>
            <div className="verdict-kind">
              {data.found && data.match_kind
                ? MATCH_KIND_LABEL[data.match_kind]
                : "The quote may be paraphrased, or come from another source."}
            </div>
          </div>
        </div>
        <span className="muted tnum" style={{ fontSize: 12 }}>
          Checked {plural(data.documents_checked, "document")} · {plural(data.locations.length, "location")} ·{" "}
          {Math.round(ms)} ms
        </span>
      </div>
      {data.locations.length > 0 && <span className="label" style={{ paddingTop: 6 }}>Where it appears</span>}
      {data.locations.map((l, i) => {
        const d = docsById.get(l.document_id);
        return (
          <button
            key={l.ref}
            className={`location ${i === activeIndex ? "active" : ""}`}
            data-nav
            onClick={() => onOpen(i)}
          >
            <span className="card-head">
              <span className="card-title">{d ? docTitle(d) : fileName(l.path)}</span>
              <span className="mono ok-text" style={{ marginLeft: "auto", fontSize: 12, fontWeight: 600 }}>
                {pageLabel(l.page_start, l.page_end, isSlides(l.path))}
              </span>
            </span>
            <span className="location-quote">“{l.text}”</span>
          </button>
        );
      })}
    </div>
  );
}

// ---------------------------------------------------------------- no results

export type Suggestion = { icon: "search" | "cpu" | "hash" | "globe"; title: string; detail: string; run: () => void };

export function NoResults({ query, lede, suggestions }: { query: string; lede: string; suggestions: Suggestion[] }) {
  return (
    <div className="evidence-scroll" style={{ display: "flex", flexDirection: "column", gap: 18 }}>
      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        <h2 className="empty-title">No passage matches “{query}”</h2>
        <p className="empty-lede">{lede}</p>
      </div>
      {suggestions.length > 0 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <span className="label">Try instead</span>
          {suggestions.map((s) => (
            <button key={s.title} className="suggestion" data-nav onClick={s.run}>
              <span className={`sugg-icon ${s.icon === "cpu" ? "green" : ""}`}>
                <Icon name={s.icon} size={14} />
              </span>
              <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                <span className={`sugg-q ${s.icon === "hash" ? "mono" : ""}`}>{s.title}</span>
                <span className="muted" style={{ fontSize: 12 }}>
                  {s.detail}
                </span>
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- library browse

export function docStatusLine(d: DocumentInfo): { text: string; tone: "ok" | "warn" | "busy" | "err" | "idle" } {
  if (d.status === "pending") return { text: "Waiting to be indexed", tone: "busy" };
  if (d.status === "error") return { text: d.error ?? "Could not be indexed", tone: "err" };
  if (d.status === "missing") return { text: "File is missing", tone: "idle" };
  if (d.pages_without_text)
    return { text: `${plural(d.pages_without_text, "page has", "pages have")} no text layer`, tone: "warn" };
  const parts = [];
  if (d.page_count != null) parts.push(plural(d.page_count, "page"));
  parts.push(plural(d.chunk_count ?? 0, "passage"));
  if (d.notice) return { text: `${parts.join(" · ")} · ${d.notice}`, tone: "warn" };
  return { text: parts.join(" · "), tone: "ok" };
}

type ShelfRow =
  | { kind: "head"; key: string; label: string; meta?: string; sort?: boolean }
  | { kind: "doc"; key: string; d: DocumentInfo; page: number | null; reading: boolean };

type ShelfSort = "az" | "longest" | "recent";
const SORT_LABEL: Record<ShelfSort, string> = { az: "A–Z", longest: "Longest", recent: "Recent" };
const RULER = 32;

/** "3 days ago" style age of an ISO timestamp. */
function ago(iso: string | null): string | null {
  if (!iso) return null;
  const s = (Date.now() - new Date(iso).getTime()) / 1000;
  if (!Number.isFinite(s)) return null;
  if (s < 90) return "just now";
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  const d = Math.round(s / 86400);
  return d < 60 ? `${d} day${d === 1 ? "" : "s"} ago` : new Date(iso).toLocaleDateString();
}

function DocCard({
  d,
  longest,
  active,
  page,
  reading,
  onClick,
}: {
  d: DocumentInfo;
  longest: number;
  active: boolean;
  page: number | null;
  reading: boolean;
  onClick: () => void;
}) {
  const pages = d.page_count ?? 0;
  const scans = d.pages_without_text ?? 0;
  const kind = kindLabel(d.kind);
  // The ruler: length relative to the longest document, scanned share in amber.
  const filled = pages ? Math.max(1, Math.round((pages / longest) * RULER)) : Math.max(1, Math.round(((d.chunk_count ?? 1) / 40) * RULER));
  const scanCells = pages && scans ? Math.max(1, Math.round((scans / pages) * filled)) : 0;
  const age = ago(d.indexed_at);
  return (
    <button className={`doc-card ${active ? "on" : ""} ${d.status === "missing" ? "gone" : ""}`} data-nav onClick={onClick} title={d.path}>
      <span className={`doc-thumb ${kind.toLowerCase()}`} aria-hidden="true">
        {pages ? (
          <>
            <span className="doc-thumb-n tnum">{pages >= 1000 ? `${Math.round(pages / 100) / 10}k` : pages}</span>
            <span className="doc-thumb-u">pp</span>
          </>
        ) : (
          <span className="doc-thumb-k">{kind}</span>
        )}
      </span>
      <span className="doc-card-body">
        <span className="doc-card-title">{docTitle(d)}</span>
        <span className="doc-card-meta tnum">
          {kind}
          {d.chunk_count ? ` · ${plural(d.chunk_count, "passage")}` : ""}
          {age && d.status === "indexed" ? ` · indexed ${age}` : ""}
        </span>
        {(d.status !== "indexed" || scans > 0) && (
          <span className="doc-chips">
            {d.status === "pending" && <span className="doc-chip busy">Indexing</span>}
            {d.status === "error" && <span className="doc-chip err">{d.error ? "Couldn’t index" : "Error"}</span>}
            {d.status === "missing" && <span className="doc-chip idle">File missing</span>}
            {scans > 0 && <span className="doc-chip warn">{plural(scans, "scanned page")}</span>}
          </span>
        )}
        {reading && pages > 0 ? (
          <span className="doc-progress" aria-label={`Read to page ${page ?? 1} of ${pages}`}>
            <span className="doc-progress-track">
              <span style={{ width: `${Math.max(2, ((page ?? 1) / pages) * 100)}%` }} />
            </span>
            <span className="doc-progress-label tnum">
              p. {page ?? 1} of {num(pages)}
            </span>
          </span>
        ) : (
          <span className="ruler" aria-hidden="true">
            {Array.from({ length: RULER }, (_, i) => (
              <span key={i} className={i >= filled ? "" : i >= filled - scanCells ? "scan" : "on"} />
            ))}
          </span>
        )}
      </span>
    </button>
  );
}

export function LibraryBrowse({
  name,
  docs,
  activeDoc,
  recentReads,
  onOpen,
  onHealth,
}: {
  name: string;
  docs: DocumentInfo[];
  activeDoc: number | null;
  recentReads: { id: number; page: number | null }[];
  onOpen: (d: DocumentInfo, page: number | null) => void;
  onHealth: (d: DocumentInfo) => void;
}) {
  const [filter, setFilter] = useState("");
  const [sort, setSort] = useState<ShelfSort>("az");
  const indexed = docs.filter((d) => d.status === "indexed").length;
  const longest = useMemo(() => Math.max(1, ...docs.map((d) => d.page_count ?? 0)), [docs]);
  const rows = useMemo(() => {
    const f = filter.trim().toLowerCase();
    const match = (d: DocumentInfo) => !f || docTitle(d).toLowerCase().includes(f) || d.path.toLowerCase().includes(f);
    const byId = new Map(docs.map((d) => [d.id, d]));
    const out: ShelfRow[] = [];
    const recent = f ? [] : recentReads.map((r) => ({ r, d: byId.get(r.id) })).filter((x) => x.d).slice(0, 3);
    if (recent.length) {
      out.push({ kind: "head", key: "h-recent", label: "Continue reading" });
      for (const { r, d } of recent) out.push({ kind: "doc", key: `r${d!.id}`, d: d!, page: r.page, reading: true });
    }
    const all = docs.filter(match);
    if (sort === "longest") all.sort((a, b) => (b.page_count ?? 0) - (a.page_count ?? 0));
    else if (sort === "recent") all.sort((a, b) => (b.indexed_at ?? "").localeCompare(a.indexed_at ?? ""));
    else all.sort((a, b) => docTitle(a).localeCompare(docTitle(b), undefined, { numeric: true, sensitivity: "base" }));
    out.push({ kind: "head", key: "h-all", label: f ? "Matching documents" : "All documents", meta: num(all.length), sort: true });
    for (const d of all) out.push({ kind: "doc", key: `d${d.id}`, d, page: null, reading: false });
    return out;
  }, [docs, filter, recentReads, sort]);
  return (
    <>
      <div className="col-head">
        <div className="col-title-row">
          <h2 className="col-title" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {name}
          </h2>
          <span className="col-sum">
            {plural(indexed, "document")}
            {indexed !== docs.length ? ` of ${num(docs.length)}` : ""}
          </span>
        </div>
        <label className="filter-field">
          <Icon name="search" size={14} />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder={`Find a document in ${name}…`}
            aria-label="Filter documents"
            spellCheck={false}
          />
          {filter && (
            <button className="icon-btn" onClick={() => setFilter("")} aria-label="Clear filter" style={{ width: 22, height: 22 }}>
              <Icon name="x" size={12} />
            </button>
          )}
        </label>
      </div>
      <VirtualList
        ariaLabel="Documents"
        items={rows}
        getKey={(r) => r.key}
        estimate={(i) => (rows[i].kind === "head" ? 40 : 96)}
        render={(r) => {
          if (r.kind === "head")
            return (
              <div className="shelf-head">
                <span className="label">{r.label}</span>
                {r.meta && <span className="shelf-count tnum">{r.meta}</span>}
                {r.sort && (
                  <span className="sort-chips" role="group" aria-label="Sort">
                    {(Object.keys(SORT_LABEL) as ShelfSort[]).map((k) => (
                      <button key={k} className={sort === k ? "on" : ""} onClick={() => setSort(k)} aria-pressed={sort === k}>
                        {SORT_LABEL[k]}
                      </button>
                    ))}
                  </span>
                )}
              </div>
            );
          const d = r.d;
          const s = docStatusLine(d);
          return (
            <div className="list-gap" style={{ paddingBottom: 8 }}>
              <DocCard
                d={d}
                longest={longest}
                active={d.id === activeDoc}
                page={r.page}
                reading={r.reading}
                onClick={() => (s.tone === "warn" && !r.reading ? onHealth(d) : onOpen(d, r.page))}
              />
            </div>
          );
        }}
      />
    </>
  );
}

// ---------------------------------------------------------------- document health (scanned pages)

export function needsOcr(p: PageInfo): boolean {
  return p.has_images && !p.has_text && !p.ocr;
}

export function DocHealth({
  doc,
  pages,
  currentPage,
  onPage,
  onBack,
}: {
  doc: DocumentInfo;
  pages: PageInfo[];
  currentPage: number | null;
  onPage: (page: number) => void;
  onBack: { label: string; run: () => void } | null;
}) {
  const scans = pages.filter(needsOcr);
  const ocrd = pages.filter((p) => p.ocr);
  const searchable = pages.filter((p) => p.has_text || p.ocr).length;
  // Very long documents: one tile per bucket of pages.
  const per = Math.max(1, Math.ceil(pages.length / 500));
  const tiles = [];
  for (let i = 0; i < pages.length; i += per) {
    const slice = pages.slice(i, i + per);
    tiles.push({
      first: slice[0].page_no,
      scan: slice.some(needsOcr),
      ocr: !slice.some(needsOcr) && slice.some((p) => p.ocr),
      cur: currentPage != null && slice.some((p) => p.page_no === currentPage),
    });
  }
  return (
    <div className="evidence-scroll" style={{ display: "flex", flexDirection: "column", gap: 16 }}>
      {onBack && (
        <button className="link" onClick={onBack.run} style={{ alignSelf: "flex-start", fontSize: 12 }}>
          ← {onBack.label}
        </button>
      )}
      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
        <h2 className="col-title">{docTitle(doc)}</h2>
        <span className="muted tnum">
          {plural(pages.length, "page")} · {plural(doc.chunk_count ?? 0, "passage")}
          {doc.indexed_at ? ` · indexed ${new Date(doc.indexed_at).toLocaleString()}` : ""}
        </span>
      </div>
      <div className="card solid">
        <div className="card-head">
          <span className="card-title" style={{ fontSize: 13 }}>
            Text coverage
          </span>
          <span className={`card-count ${scans.length ? "warn" : "ok-text"}`}>
            {num(searchable)} of {num(pages.length)} pages
          </span>
        </div>
        <div className="coverage">
          {tiles.map((t) => (
            <button
              key={t.first}
              className={`tile ${t.scan ? "scan" : t.ocr ? "ocr" : ""} ${t.cur ? "cur" : ""}`}
              onClick={() => onPage(t.first)}
              aria-label={`Page ${t.first}${t.scan ? ", no text layer" : t.ocr ? ", text from OCR" : ""}`}
            />
          ))}
        </div>
        <div className="doc-meta" style={{ gap: 14 }}>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            <span className="swatch c-rule" /> Searchable
          </span>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            <span className="swatch c-term1" /> Image only, invisible to search
          </span>
          {ocrd.length > 0 && (
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <span className="swatch c-term3" /> Text from OCR
            </span>
          )}
        </div>
      </div>
      {scans.length > 0 && (
        <div style={{ display: "flex", flexDirection: "column" }}>
          {scans.slice(0, 300).map((p) => (
            <button
              key={p.page_no}
              className={`menu-row ${p.page_no === currentPage ? "on" : ""}`}
              data-nav
              onClick={() => onPage(p.page_no)}
            >
              <span className="mono" style={{ width: 52, fontSize: 12, color: p.page_no === currentPage ? "var(--cobalt)" : "var(--ink-3)" }}>
                p. {p.page_no}
              </span>
              <span className="t" style={{ fontSize: 13, fontWeight: 400 }}>
                No text layer
              </span>
            </button>
          ))}
          {scans.length > 300 && <span className="muted" style={{ padding: "8px 12px" }}>and {num(scans.length - 300)} more pages</span>}
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- first run

export function Welcome() {
  const steps = [
    ["Add documents", "Drop PDFs, Markdown or text. They stay where they are."],
    ["Ask in the bar", "Words, exact codes, regex or a quote to check."],
    ["Read the evidence", "See where it appears, then copy a citation an agent can verify."],
  ];
  return (
    <div className="evidence-scroll" style={{ display: "flex", flexDirection: "column", gap: 22 }}>
      <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
        <h1 className="welcome-title">Every answer, traced to its page</h1>
        <p className="empty-lede" style={{ fontSize: 15 }}>
          AgentShelf indexes your documents on this computer and returns exact passages with page references, for you
          and for your agents.
        </p>
      </div>
      <div className="steps">
        {steps.map(([t, d], i) => (
          <div className="step" key={t}>
            <span className="step-n">{i + 1}</span>
            <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
              <span className="step-t">{t}</span>
              <span className="step-d">{d}</span>
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}

export function snippetPlain(h: SearchHit) {
  return snippetText(h.snippet);
}
