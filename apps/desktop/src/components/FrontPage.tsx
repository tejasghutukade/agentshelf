// The Library Desk: what the reading desk shows before anything is asked or
// opened. A front page for the library (its real numbers, a shelf of its
// documents, ways to ask) and desk notes that point at the next useful step.
import { useMemo } from "react";
import type { DocumentInfo, EmbeddingStatus } from "../api";
import { docTitle, num, plural } from "../format";
import { Icon, type IconName } from "../icons";

export type RecentRead = { id: number; page: number | null };

const SHELF_MAX = 72;

export function libraryTotals(docs: DocumentInfo[]) {
  const indexed = docs.filter((d) => d.status === "indexed");
  return {
    documents: indexed.length,
    pages: indexed.reduce((n, d) => n + (d.page_count ?? 0), 0),
    passages: indexed.reduce((n, d) => n + (d.chunk_count ?? 0), 0),
    scanPages: indexed.reduce((n, d) => n + (d.pages_without_text ?? 0), 0),
    scanDocs: indexed.filter((d) => (d.pages_without_text ?? 0) > 0),
  };
}

/** The front page shown in the document sheet when nothing is open. */
export function FrontPage({
  library,
  docs,
  recentReads,
  recentSearches,
  onOpen,
  onAsk,
}: {
  library: string;
  docs: DocumentInfo[];
  recentReads: RecentRead[];
  recentSearches: string[];
  onOpen: (d: DocumentInfo, page: number | null) => void;
  onAsk: (query: string) => void;
}) {
  const t = libraryTotals(docs);
  const recentIds = new Set(recentReads.map((r) => r.id));
  const shelf = useMemo(() => {
    const indexed = docs.filter((d) => d.status === "indexed");
    const recent = indexed.filter((d) => recentIds.has(d.id));
    const rest = indexed
      .filter((d) => !recentIds.has(d.id))
      .sort((a, b) => (b.page_count ?? b.chunk_count ?? 0) - (a.page_count ?? a.chunk_count ?? 0));
    return [...recent, ...rest].slice(0, SHELF_MAX);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [docs, recentReads]);
  const tallest = Math.max(1, ...shelf.map((d) => d.page_count ?? d.chunk_count ?? 1));
  const today = new Date().toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" });

  const examples: { key: string; label: string; query: string; hint: string }[] = [];
  for (const r of recentSearches.slice(0, 2)) examples.push({ key: "↺", label: "Again", query: r, hint: "One of your recent searches" });
  const generic = [
    { key: "", label: "Ranked", query: "capital expenditures guidance", hint: "Words, exact codes and meaning, ranked" },
    { key: "=", label: "Exact", query: "=Item 7A", hint: "Exact text: a code, an ID, a heading" },
    { key: "/", label: "Grep", query: "/net (income|loss) of \\$[0-9.,]+/", hint: "Every matching line, as a regular expression" },
    { key: "“", label: "Verify", query: "“", hint: "Paste a quote to check it against the sources" },
  ];
  for (const g of generic) if (examples.length < 4) examples.push(g);

  return (
    <article className="sheet front" aria-label={`${library}: front page`}>
      <div className="running-head">
        <span className="doc">{library}</span>
        <span className="pg">{today}</span>
      </div>

      <header className="masthead">
        <span className="label">The library desk</span>
        <h1 className="front-title">
          {t.pages > 0 ? (
            <>
              {plural(t.documents, "document")}, {num(t.pages)} pages, <em>ready to cite.</em>
            </>
          ) : (
            <>
              {plural(t.documents, "document")}, <em>ready to cite.</em>
            </>
          )}
        </h1>
        <p className="front-lede">
          Ask in the bar below. Every answer comes back with the page it came from and a reference an agent can check.
          {t.passages > 0 ? ` ${num(t.passages)} passages are indexed on this computer.` : ""}
        </p>
      </header>

      {shelf.length > 0 && (
        <section className="shelf-wrap" aria-label="Shelf">
          <div className="shelf" role="list">
            {shelf.map((d) => {
              const pages = d.page_count ?? d.chunk_count ?? 1;
              const h = 26 + Math.sqrt(pages / tallest) * 110;
              const scan = d.page_count ? Math.min(1, (d.pages_without_text ?? 0) / d.page_count) : 0;
              const read = recentIds.has(d.id);
              return (
                <button
                  key={d.id}
                  role="listitem"
                  className={`spine ${read ? "read" : ""}`}
                  style={{ height: h }}
                  title={`${docTitle(d)}${d.page_count ? ` · ${plural(d.page_count, "page")}` : ""}`}
                  aria-label={`Open ${docTitle(d)}`}
                  onClick={() => onOpen(d, recentReads.find((r) => r.id === d.id)?.page ?? null)}
                >
                  {scan > 0 && <span className="spine-scan" style={{ height: `${Math.max(8, scan * 100)}%` }} />}
                </button>
              );
            })}
          </div>
          <div className="shelf-board" />
          <span className="shelf-caption">
            {shelf.length < t.documents
              ? `${recentReads.length ? "Recently read, then the " : "The "}${shelf.length} longest of ${num(t.documents)} documents.`
              : `Every document, ${recentReads.length ? "recently read first, then " : ""}longest first.`}{" "}
            Height is length; amber marks pages that are scans.
          </span>
        </section>
      )}

      <section className="ways" aria-label="Ways to ask">
        <span className="label">Ways to ask</span>
        <div className="ways-grid">
          {examples.map((e) => (
            <button key={e.label + e.query} className="way" onClick={() => onAsk(e.query)}>
              <span className="way-head">
                {e.key && <span className="keycap">{e.key}</span>}
                <span className="way-label">{e.label}</span>
              </span>
              <span className={`way-query ${e.query.startsWith("/") || e.query.startsWith("=") ? "mono" : ""}`}>
                {e.query === "“" ? "“paste a quotation here”" : e.query}
              </span>
              <span className="way-hint">{e.hint}</span>
            </button>
          ))}
        </div>
      </section>
    </article>
  );
}

export type DeskNote = { tone: "cobalt" | "green" | "amber" | ""; label: string; text: string; action?: { label: string; icon: IconName; run: () => void } };

/** Margin notes for the front page: the next useful things to do. */
export function deskNotes({
  docs,
  recentReads,
  emb,
  agentsOk,
  update,
  onOpen,
  onMeaning,
  onHealth,
  onConnect,
  onUpdate,
}: {
  docs: DocumentInfo[];
  recentReads: RecentRead[];
  emb: EmbeddingStatus | null;
  agentsOk: boolean;
  /** A newer AgentShelf, found by the check at start. */
  update: string | null;
  onOpen: (d: DocumentInfo, page: number | null) => void;
  onMeaning: () => void;
  onHealth: (d: DocumentInfo) => void;
  onConnect: () => void;
  onUpdate: () => void;
}): DeskNote[] {
  const notes: DeskNote[] = [];
  if (update)
    notes.push({
      tone: "cobalt",
      label: "Update available",
      text: `AgentShelf ${update} is ready to install.`,
      action: { label: "Update", icon: "download", run: onUpdate },
    });
  const byId = new Map(docs.map((d) => [d.id, d]));
  const last = recentReads.map((r) => ({ r, d: byId.get(r.id) })).find((x) => x.d && x.d.status === "indexed");
  if (last?.d) {
    const d = last.d;
    notes.push({
      tone: "cobalt",
      label: "Continue reading",
      text: `${docTitle(d)}${last.r.page ? `, p. ${last.r.page}` : ""}`,
      action: { label: "Open", icon: "book-open", run: () => onOpen(d, last.r.page) },
    });
  }
  const t = libraryTotals(docs);
  if (emb?.runtime_found && emb.total > 0) {
    const pct = Math.floor((emb.embedded / emb.total) * 100);
    if (emb.embedded === 0)
      notes.push({
        tone: "green",
        label: "Search by meaning is off",
        text: "Finds passages that say it in other words. Runs on this computer.",
        action: { label: "Turn on", icon: "cpu", run: onMeaning },
      });
    else if (pct < 100)
      notes.push({
        tone: "green",
        label: `Meaning ${pct}% ready`,
        text: `${num(emb.embedded)} of ${num(emb.total)} passages can be found by meaning.`,
        action: { label: "Details", icon: "cpu", run: onMeaning },
      });
  }
  if (t.scanPages > 0) {
    const worst = [...t.scanDocs].sort((a, b) => (b.pages_without_text ?? 0) - (a.pages_without_text ?? 0))[0];
    notes.push({
      tone: "amber",
      label: "Pages that are pictures",
      text: `${plural(t.scanPages, "page")} in ${plural(t.scanDocs.length, "document")} have no text layer, so nothing on them can be cited yet.`,
      action: { label: "Review", icon: "eye-off", run: () => onHealth(worst) },
    });
  }
  if (agentsOk)
    notes.push({
      tone: "",
      label: "Agents",
      text: "Claude, Cursor or Codex can search this library and cite its pages.",
      action: { label: "Connect", icon: "link", run: onConnect },
    });
  return notes;
}

export function DeskNotes({ notes }: { notes: DeskNote[] }) {
  return (
    <aside className="margin-notes idle-notes" aria-label="Desk notes">
      {notes.map((n) => (
        <div key={n.label} className={`mnote ${n.tone}`}>
          <span className="label">{n.label}</span>
          <span className="section-path">{n.text}</span>
          {n.action && (
            <button className="small-chip" onClick={n.action.run}>
              <Icon name={n.action.icon} size={12} /> {n.action.label}
            </button>
          )}
        </div>
      ))}
    </aside>
  );
}
