// The floating control layer: capsules, the library menu and the indexing toast.
import { useState } from "react";
import type { CollectionSummary, DocumentInfo, EmbedEvent, EmbeddingStatus, SourceInfo, SyncItem } from "../api";
import { docTitle, fileName, num, plural } from "../format";
import { Icon } from "../icons";
import { docStatusLine } from "./Evidence";

const isMac = navigator.userAgent.includes("Mac");

export function LeftCapsule({
  library,
  open,
  onToggle,
  onAdd,
  onHome,
}: {
  library: CollectionSummary | null;
  open: boolean;
  onToggle: () => void;
  onAdd: () => void;
  /** Back to the library desk (front page). */
  onHome: () => void;
}) {
  return (
    <div className="capsule capsule-left glass" data-tauri-drag-region>
      {isMac && <span style={{ width: 62 }} aria-hidden="true" data-tauri-drag-region />}
      <button className="brand" onClick={onHome} title="Back to the library desk" aria-label="Back to the library desk">
        <BrandMark />
        AgentShelf
      </button>
      <button className="pill soft" onClick={onToggle} aria-haspopup="menu" aria-expanded={open}>
        <span style={{ maxWidth: 180, overflow: "hidden", textOverflow: "ellipsis" }}>{library ? displayName(library.name) : "Library"}</span>
        <span className="sub tnum">{library ? (library.documents ? plural(library.documents, "doc") : "empty") : ""}</span>
        <Icon name="chevron-down" size={12} />
      </button>
      <button className="round-btn" onClick={onAdd} aria-label="Add files">
        <Icon name="plus" size={15} />
      </button>
    </div>
  );
}

/** The built-in collection is called "default" in the engine. */
export function displayName(name: string): string {
  return name === "default" ? "My library" : name;
}

export function meaningLabel(emb: EmbeddingStatus | null, ev: EmbedEvent | null): { text: string; pct: number } {
  if (!emb) return { text: "Meaning", pct: 0 };
  const pct = emb.total > 0 ? Math.floor((emb.embedded / emb.total) * 100) : 0;
  if (ev?.phase === "downloading") return { text: `Downloading ${ev.percent ?? 0}%`, pct: ev.percent ?? 0 };
  if (emb.running || ev?.phase === "embedding") {
    const done = ev && ev.phase === "embedding" ? emb.total - ev.remaining : emb.embedded;
    const p = emb.total > 0 ? Math.floor((done / emb.total) * 100) : 0;
    return { text: `Meaning ${p}%`, pct: p };
  }
  if (emb.embedded === 0) return { text: "Meaning off", pct: 0 };
  if (emb.embedded >= emb.total) return { text: "Meaning on", pct: 100 };
  return { text: `Meaning ${pct}%`, pct };
}

export function RightCapsule({
  emb,
  embEvent,
  agentsOk,
  open,
  onMeaning,
  onConnect,
  onSettings,
}: {
  emb: EmbeddingStatus | null;
  embEvent: EmbedEvent | null;
  agentsOk: boolean;
  open: "meaning" | "connect" | null;
  onMeaning: () => void;
  onConnect: () => void;
  onSettings: () => void;
}) {
  const m = meaningLabel(emb, embEvent);
  return (
    <div className="capsule capsule-right glass">
      <button className="pill" onClick={onMeaning} aria-haspopup="dialog" aria-expanded={open === "meaning"} title="Search by meaning">
        <Icon name="cpu" size={14} className="" />
        <span className="meter" aria-hidden="true">
          <span style={{ width: `${m.pct}%` }} />
        </span>
        <span className="tnum" style={{ fontSize: 12, color: "var(--ink-2)" }}>
          {m.text}
        </span>
      </button>
      <button className="pill soft" onClick={onConnect} aria-haspopup="dialog" aria-expanded={open === "connect"}>
        <Icon name="link" size={14} />
        <span style={{ fontSize: 12 }}>{agentsOk ? "Connect an agent" : "Agents unavailable"}</span>
      </button>
      <button className="round-btn light" onClick={onSettings} aria-label="Settings" style={{ width: 32, height: 32 }}>
        <Icon name="settings" size={14} />
      </button>
    </div>
  );
}

// ---------------------------------------------------------------- library menu

export function LibraryMenu({
  libraries,
  currentId,
  sources,
  docs,
  syncing,
  onSwitch,
  onCreate,
  onRename,
  onDelete,
  onUnlink,
  onRescan,
  onAddFiles,
  onAddFolder,
  onHealth,
  onClose,
}: {
  libraries: CollectionSummary[];
  currentId: number | null;
  sources: SourceInfo[];
  docs: DocumentInfo[];
  syncing: boolean;
  onSwitch: (id: number) => void;
  onCreate: (name: string) => void;
  onRename: (id: number, name: string) => void;
  onDelete: (id: number) => void;
  onUnlink: (path: string) => void;
  onRescan: () => void;
  onAddFiles: () => void;
  onAddFolder: () => void;
  onHealth: (d: DocumentInfo) => void;
  onClose: () => void;
}) {
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState<number | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<number | null>(null);
  const [name, setName] = useState("");
  const current = libraries.find((l) => l.id === currentId) ?? null;
  const byPath = new Map(docs.map((d) => [d.path, d]));

  return (
    <div
      className="pop pop-left glass-pop"
      style={{ width: 400, padding: 8 }}
      role="dialog"
      aria-label="Libraries"
      onKeyDown={(e) => e.key === "Escape" && onClose()}
    >
      <div className="pop-body">
        <div className="label" style={{ padding: "8px 12px 6px" }}>
          Libraries
        </div>
        {libraries.map((l) =>
          editing === l.id ? (
            <form
              key={l.id}
              style={{ display: "flex", gap: 6, padding: "6px 12px" }}
              onSubmit={(e) => {
                e.preventDefault();
                onRename(l.id, name);
                setEditing(null);
              }}
            >
              <input className="text-input" value={name} onChange={(e) => setName(e.target.value)} autoFocus aria-label="Library name" />
              <button className="btn btn-dark btn-sm" type="submit" disabled={!name.trim()}>
                Save
              </button>
              <button className="btn btn-ghost btn-sm" type="button" onClick={() => setEditing(null)}>
                Cancel
              </button>
            </form>
          ) : confirmDelete === l.id ? (
            <div key={l.id} className="menu-row on" style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
              <span className="t" style={{ fontSize: 13 }}>
                Delete “{displayName(l.name)}”? Its links and index are removed; your files are not touched.
              </span>
              <span style={{ display: "flex", gap: 6 }}>
                <button
                  className="btn btn-sm"
                  style={{ background: "var(--miss)", color: "var(--paper)" }}
                  onClick={() => {
                    onDelete(l.id);
                    setConfirmDelete(null);
                  }}
                >
                  Delete library
                </button>
                <button className="btn btn-ghost btn-sm" onClick={() => setConfirmDelete(null)}>
                  Keep it
                </button>
              </span>
            </div>
          ) : (
            <div key={l.id} className={`menu-row ${l.id === currentId ? "on" : ""}`} style={{ padding: 0 }}>
              <button className="menu-row" style={{ flex: 1, background: "transparent" }} onClick={() => onSwitch(l.id)} aria-current={l.id === currentId}>
                <Icon name="folder" size={16} className={l.id === currentId ? "" : ""} />
                <span style={{ display: "flex", flexDirection: "column", flex: 1, minWidth: 0 }}>
                  <span className="t" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    {displayName(l.name)}
                  </span>
                  <span className="s tnum">
                    {plural(l.documents, "document")}
                    {l.pages ? ` · ${plural(l.pages, "page")}` : ""}
                  </span>
                </span>
                {l.id === currentId && <Icon name="check" size={16} />}
              </button>
              <button
                className="icon-btn"
                aria-label={`Rename ${displayName(l.name)}`}
                onClick={() => {
                  setName(displayName(l.name));
                  setEditing(l.id);
                }}
              >
                <Icon name="edit-2" size={13} />
              </button>
              <button
                className="icon-btn"
                style={{ marginRight: 6 }}
                aria-label={`Delete ${displayName(l.name)}`}
                disabled={libraries.length <= 1}
                onClick={() => setConfirmDelete(l.id)}
              >
                <Icon name="trash-2" size={13} />
              </button>
            </div>
          ),
        )}
        {creating ? (
          <form
            style={{ display: "flex", gap: 6, padding: "6px 12px" }}
            onSubmit={(e) => {
              e.preventDefault();
              onCreate(name);
              setCreating(false);
            }}
          >
            <input className="text-input" value={name} onChange={(e) => setName(e.target.value)} placeholder="Library name" autoFocus aria-label="New library name" />
            <button className="btn btn-dark btn-sm" type="submit" disabled={!name.trim()}>
              Create
            </button>
          </form>
        ) : (
          <button
            className="menu-row"
            style={{ color: "var(--ink-2)" }}
            onClick={() => {
              setName("");
              setCreating(true);
            }}
          >
            <Icon name="plus" size={16} />
            <span style={{ fontSize: 13, fontWeight: 500 }}>New library</span>
          </button>
        )}

        <div className="menu-divider" />
        <div style={{ display: "flex", alignItems: "center", padding: "4px 12px 6px" }}>
          <span className="label" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            In {current ? displayName(current.name) : "this library"}
          </span>
          <button className="text-btn" style={{ marginLeft: "auto", display: "inline-flex", alignItems: "center", gap: 5 }} onClick={onRescan} disabled={syncing}>
            <Icon name="refresh-cw" size={12} /> {syncing ? "Scanning…" : "Rescan"}
          </button>
        </div>
        {sources.length === 0 && (
          <span className="muted" style={{ display: "block", padding: "6px 12px 10px" }}>
            Nothing linked yet.
          </span>
        )}
        {sources.map((s) => {
          const d = s.kind === "file" ? byPath.get(s.path) : undefined;
          const inside = s.kind === "folder" ? docs.filter((x) => x.path.startsWith(s.path)) : [];
          const status = d ? docStatusLine(d) : null;
          const tone =
            s.kind === "folder"
              ? inside.some((x) => x.status === "pending")
                ? "busy"
                : inside.some((x) => x.status === "error")
                  ? "err"
                  : inside.some((x) => x.pages_without_text)
                    ? "warn"
                    : "idle"
              : (status?.tone ?? "busy");
          return (
            <div className="src-row" key={s.id} title={s.path}>
              <div className="src-top">
                <span className={`dot ${tone}`} />
                <span style={{ flex: 1, minWidth: 0, fontSize: 13, fontWeight: 500, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {s.kind === "folder" ? s.path.replace(/^\/Users\/[^/]+/, "~") : d ? docTitle(d) : fileName(s.path)}
                </span>
                <button className="text-btn" onClick={() => onUnlink(s.path)} aria-label={`Unlink ${fileName(s.path)}`}>
                  Unlink
                </button>
              </div>
              {s.kind === "folder" ? (
                <span className="muted tnum" style={{ paddingLeft: 15, fontSize: 12 }}>
                  Folder · {plural(inside.length, "document")}
                  {inside.some((x) => x.pages_without_text) ? " · some pages have no text layer" : ""} · watched for changes
                </span>
              ) : status ? (
                <button
                  className={`tnum ${status.tone === "warn" ? "warn" : status.tone === "err" ? "miss-text" : "muted"}`}
                  style={{ paddingLeft: 15, fontSize: 12, textAlign: "left", cursor: status.tone === "warn" ? "pointer" : "default" }}
                  onClick={() => d && status.tone === "warn" && onHealth(d)}
                  tabIndex={status.tone === "warn" ? 0 : -1}
                >
                  {status.text}
                </button>
              ) : (
                <span className="muted" style={{ paddingLeft: 15, fontSize: 12 }}>
                  Waiting to be indexed
                </span>
              )}
            </div>
          );
        })}
      </div>
      <div style={{ display: "flex", gap: 8, padding: "10px 6px 4px" }}>
        <button className="btn btn-dark" style={{ flex: 1 }} onClick={onAddFiles}>
          <Icon name="file-plus" size={14} /> Add files
        </button>
        <button className="btn btn-light" style={{ flex: 1 }} onClick={onAddFolder}>
          <Icon name="folder-plus" size={14} /> Add folder
        </button>
      </div>
      <span className="muted" style={{ padding: "6px 12px 6px", fontSize: 12 }}>
        Files stay where they are; nothing is copied. Linked folders are re-indexed when files change.
      </span>
    </div>
  );
}

// ---------------------------------------------------------------- indexing toast

export type SyncProgress = {
  running: boolean;
  checked: number;
  changed: number;
  lastPath: string | null;
  failures: SyncItem[];
  summary: string | null;
};

export function IndexingToast({ sync, onRetry, onDismiss }: { sync: SyncProgress; onRetry: () => void; onDismiss: () => void }) {
  const failure = sync.failures[sync.failures.length - 1];
  return (
    <div className="toast glass-pop" role="status" aria-live="polite">
      {sync.running && (
        <div className="toast-row">
          <span className="spinner" aria-hidden="true" />
          <span style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column" }}>
            <span style={{ fontSize: 13, fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {sync.changed > 0 && sync.lastPath ? `Indexing ${fileName(sync.lastPath)}` : "Checking linked files"}
            </span>
            <span className="muted tnum" style={{ fontSize: 12 }}>
              {num(sync.checked)} checked{sync.changed ? ` · ${num(sync.changed)} indexed` : ""}
            </span>
          </span>
        </div>
      )}
      {failure && (
        <div className="toast-row fail">
          <span style={{ color: "var(--miss)" }}>
            <Icon name="alert-circle" />
          </span>
          <span style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column" }}>
            <span style={{ fontSize: 13, fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              Couldn’t index {fileName(failure.path)}
              {sync.failures.length > 1 ? ` and ${sync.failures.length - 1} more` : ""}
            </span>
            <span className="body2" style={{ fontSize: 12 }}>
              {failure.detail ?? "The file could not be read."}
            </span>
          </span>
          <button className="btn btn-light btn-sm" onClick={onRetry}>
            Retry
          </button>
          <button className="icon-btn" onClick={onDismiss} aria-label="Dismiss">
            <Icon name="x" size={14} />
          </button>
        </div>
      )}
      {sync.summary && <span className="muted tnum" style={{ padding: "8px 12px 6px", fontSize: 12 }}>{sync.summary}</span>}
    </div>
  );
}

/** The app icon's mark, small: a page with its cited line and the agent's badge. */
function BrandMark() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true" style={{ flex: "none" }}>
      <rect x="4" y="2.5" width="12.5" height="17" rx="2" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <path d="M7 6.5h6.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
      <path d="M7 10.5h6.5" stroke="var(--cobalt)" strokeWidth="2.2" strokeLinecap="round" />
      <path d="M7 14h4" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" opacity="0.4" />
      <circle cx="17.5" cy="17.5" r="4.6" fill="var(--cobalt)" stroke="var(--paper)" strokeWidth="1.4" />
      <path d="M15.6 17.5h3.4m-1.4-1.5 1.5 1.5-1.5 1.5" stroke="#fff" strokeWidth="1.3" fill="none" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}
