// Popovers from the right capsule (search by meaning, connect an agent) and
// the settings sheet.
import { useEffect, useMemo, useState } from "react";
import {
  api,
  type DocumentInfo,
  type EmbedEvent,
  type EmbeddingStatus,
  type McpInfo,
  type ModelDownloadEvent,
  type Settings,
  type StorageView,
} from "../api";
import { bytes, docTitle, num, plural } from "../format";
import { Icon } from "../icons";
import { displayName } from "./Chrome";
import { VirtualList } from "./VirtualList";
import { checkForUpdate, installUpdate, type Update } from "../updates";

// ---------------------------------------------------------------- search by meaning

export function MeaningPopover({
  status,
  event,
  docsById,
  onStart,
  onStop,
  onSettings,
  onClose,
}: {
  status: EmbeddingStatus | null;
  event: EmbedEvent | null;
  docsById: Map<number, DocumentInfo>;
  onStart: () => void;
  onStop: () => void;
  onSettings: () => void;
  onClose: () => void;
}) {
  const rows = useMemo(
    () => (status?.documents ?? []).filter((d) => docsById.has(d.document_id)),
    [status, docsById],
  );
  if (!status) return null;
  const running = status.running || event?.phase === "embedding" || event?.phase === "downloading";
  const embedded = event?.phase === "embedding" ? Math.max(status.embedded, status.total - event.remaining) : status.embedded;
  const pct = status.total > 0 ? Math.floor((embedded / status.total) * 100) : 0;
  const complete = status.total > 0 && embedded >= status.total;
  return (
    <div
      className="pop pop-right glass-pop"
      style={{ width: 400, padding: 18, gap: 16 }}
      role="dialog"
      aria-label="Search by meaning"
      onKeyDown={(e) => e.key === "Escape" && onClose()}
    >
      <div style={{ display: "flex", gap: 14, alignItems: "flex-start" }}>
        <div className="dial" style={{ background: `conic-gradient(var(--term-3) 0 ${pct}%, var(--rule) ${pct}% 100%)` }}>
          <div className="dial-inner">{pct}%</div>
        </div>
        <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
          <span style={{ fontSize: 17, fontWeight: 600, letterSpacing: "-0.01em" }}>Search by meaning</span>
          <span className="body2" style={{ lineHeight: 1.5 }}>
            Finds passages by meaning, not just matching words.{" "}
            {event?.phase === "downloading"
              ? `Downloading the model… ${event.percent ?? 0}%`
              : running
                ? `Embedding ${num(embedded)} of ${num(status.total)} passages.`
                : complete
                  ? `On for all ${num(status.total)} passages.`
                  : embedded > 0
                    ? `${num(embedded)} of ${num(status.total)} passages ready.`
                    : "Off."}
          </span>
        </div>
      </div>

      {rows.length > 0 && (
        <div style={{ height: Math.min(220, rows.length * 44), display: "flex", flexDirection: "column" }}>
          <VirtualList
            className="tight"
            ariaLabel="Progress per document"
            items={rows}
            getKey={(r) => r.document_id}
            estimate={() => 44}
            render={(r) => {
              const p = r.total_chunks ? Math.floor((r.embedded_chunks / r.total_chunks) * 100) : 0;
              const d = docsById.get(r.document_id);
              return (
                <div style={{ display: "flex", flexDirection: "column", gap: 5, paddingBottom: 10 }}>
                  <div style={{ display: "flex", alignItems: "baseline", gap: 8 }}>
                    <span style={{ fontSize: 13, fontWeight: 500, flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                      {d ? docTitle(d) : `Document ${r.document_id}`}
                    </span>
                    <span className={`tnum ${p === 100 ? "ok-text" : "muted"}`} style={{ fontSize: 12, fontWeight: p === 100 ? 500 : 400 }}>
                      {p === 100 ? "Done" : `${p}%`}
                    </span>
                  </div>
                  <div className="meter wide">
                    <span style={{ width: `${p}%` }} />
                  </div>
                </div>
              );
            }}
          />
        </div>
      )}

      <div className="model-row">
        <Icon name="cpu" />
        <span style={{ flex: 1, display: "flex", flexDirection: "column" }}>
          <span style={{ fontSize: 13, fontWeight: 500 }}>{status.model}</span>
          <span className="muted" style={{ fontSize: 12 }}>
            {`${num(status.model_mb)} MB · ${status.downloaded ? "downloaded" : "downloaded once"} · runs on this computer`}
          </span>
        </span>
        {status.downloaded && (
          <span className="ok-text">
            <Icon name="hard-drive" size={14} />
          </span>
        )}
        <button className="btn btn-light" onClick={onSettings} style={{ flex: "none" }}>
          Change
        </button>
      </div>

      {!status.runtime_found ? (
        <span className="body2">The model runtime (llama.cpp) wasn’t found, so search by meaning is unavailable.</span>
      ) : (
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          {running ? (
            <button className="btn btn-light" onClick={onStop}>
              <Icon name="pause" size={12} /> Pause
            </button>
          ) : !complete ? (
            <button className="btn btn-cobalt" onClick={onStart} disabled={status.total === 0}>
              <Icon name="play" size={12} /> {embedded > 0 ? "Continue" : "Turn on"}
            </button>
          ) : null}
          <span className="muted" style={{ fontSize: 12, lineHeight: 1.45, flex: 1 }}>
            {status.total === 0
              ? "Add documents first."
              : "Keyword search works meanwhile. Large libraries take a while on older computers."}
          </span>
        </div>
      )}
      {event?.phase === "error" && event.error && <span className="miss-text" style={{ fontSize: 12 }}>{event.error}</span>}
    </div>
  );
}

// ---------------------------------------------------------------- connect an agent

type Client = "claude-code" | "claude-desktop" | "cursor" | "codex";
const CLIENTS: { id: Client; label: string }[] = [
  { id: "claude-code", label: "Claude Code" },
  { id: "claude-desktop", label: "Claude Desktop" },
  { id: "cursor", label: "Cursor" },
  { id: "codex", label: "Codex" },
];

function snippets(client: Client, info: McpInfo): { title: string; where: string; code: string }[] {
  const cmd = info.stdio_command ?? "/path/to/agentshelf-mcp";
  const http = info.http;
  const auth = http ? `Bearer ${http.token}` : "Bearer <token>";
  const url = http?.url ?? "http://127.0.0.1:47821/mcp";
  switch (client) {
    case "claude-code":
      return [
        {
          title: "Run on demand: works even when this app is closed",
          where: "Run in a terminal:",
          code: `claude mcp add agentshelf --scope user -- "${cmd}"`,
        },
        {
          title: "Or connect over HTTP while this app is running",
          where: "Run in a terminal:",
          code: `claude mcp add --transport http agentshelf --scope user ${url} --header "Authorization: ${auth}"`,
        },
      ];
    case "claude-desktop":
      return [
        {
          title: "Add to claude_desktop_config.json",
          where: "Claude Desktop → Settings → Developer → Edit Config, then restart Claude Desktop:",
          code: JSON.stringify({ mcpServers: { agentshelf: { command: cmd } } }, null, 2),
        },
      ];
    case "cursor":
      return [
        {
          title: "Run on demand: works even when this app is closed",
          where: "~/.cursor/mcp.json (all projects) or .cursor/mcp.json (one project):",
          code: JSON.stringify({ mcpServers: { agentshelf: { command: cmd } } }, null, 2),
        },
        {
          title: "Or connect over HTTP while this app is running",
          where: "~/.cursor/mcp.json:",
          code: JSON.stringify({ mcpServers: { agentshelf: { url, headers: { Authorization: auth } } } }, null, 2),
        },
      ];
    case "codex":
      return [
        {
          title: "Run on demand: works even when this app is closed",
          where: "~/.codex/config.toml:",
          code: `[mcp_servers.agentshelf]\ncommand = "${cmd.replace(/\\/g, "\\\\")}"\nargs = []`,
        },
      ];
  }
}

export function ConnectPopover({ onCopy, onClose }: { onCopy: (text: string, what: string) => void; onClose: () => void }) {
  const [info, setInfo] = useState<McpInfo | null>(null);
  const [client, setClient] = useState<Client>("claude-code");
  const [showToken, setShowToken] = useState(false);
  const [alt, setAlt] = useState(false);
  useEffect(() => {
    api.mcpInfo().then(setInfo).catch(() => setInfo({ http: null, http_error: "unavailable", stdio_command: null }));
  }, []);
  const list = info ? snippets(client, info) : [];
  const shown = alt ? list : list.slice(0, 1);
  return (
    <div
      className="pop pop-right glass-pop"
      style={{ width: 460, padding: 18, gap: 14 }}
      role="dialog"
      aria-label="Connect an agent"
      onKeyDown={(e) => e.key === "Escape" && onClose()}
    >
      <div className="pop-body" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
          <span style={{ fontSize: 18, fontWeight: 600, letterSpacing: "-0.01em" }}>Connect an agent</span>
          <span className="body2" style={{ lineHeight: 1.5 }}>
            Agents use AgentShelf through MCP to search, read exact passages, grep and verify quotes, always with page
            references.
          </span>
        </div>
        {info && (
          <div className={`endpoint ${info.http ? "" : "bad"}`}>
            <span className={`dot ${info.http ? "ok" : "err"}`} />
            {info.http ? (
              <>
                <span>HTTP endpoint running at</span>
                <span className="mono selectable" style={{ fontSize: 12 }}>
                  {info.http.url.replace(/^https?:\/\//, "")}
                </span>
                <button className="text-btn" style={{ marginLeft: "auto", display: "inline-flex", gap: 4, alignItems: "center" }} onClick={() => setShowToken((s) => !s)} aria-expanded={showToken}>
                  <Icon name={showToken ? "eye-off" : "eye"} size={13} /> Token
                </button>
                {showToken && (
                  <span style={{ display: "flex", gap: 6, alignItems: "center", width: "100%" }}>
                    <code className="mono selectable" style={{ fontSize: 11, wordBreak: "break-all", flex: 1 }}>
                      {info.http.token}
                    </code>
                    <button className="small-chip" onClick={() => onCopy(info.http!.token, "Token copied")}>
                      <Icon name="copy" size={12} /> Copy
                    </button>
                  </span>
                )}
              </>
            ) : (
              <span>HTTP endpoint not running{info.http_error ? `: ${info.http_error}` : ""}</span>
            )}
          </div>
        )}
        {info && !info.stdio_command && (
          <span className="warn" style={{ fontSize: 12 }}>
            The agentshelf-mcp program wasn’t found; build it with cargo build --release -p agentshelf-mcp.
          </span>
        )}
        <div className="tabs" role="tablist">
          {CLIENTS.map((c) => (
            <button key={c.id} role="tab" aria-selected={client === c.id} className={client === c.id ? "on" : ""} onClick={() => setClient(c.id)}>
              {c.label}
            </button>
          ))}
        </div>
        {shown.map((s, i) => (
          <div key={i} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <span style={{ fontSize: 13, fontWeight: 600 }}>{s.title}</span>
            <span className="muted" style={{ fontSize: 12 }}>
              {s.where}
            </span>
            <div className="code-box">
              {s.code}
              <button className="small-chip copy" onClick={() => onCopy(s.code, "Copied")}>
                <Icon name="copy" size={12} /> Copy
              </button>
            </div>
          </div>
        ))}
        {list.length > 1 && !alt && (
          <span className="body2" style={{ fontSize: 12 }}>
            {list[1].title}.{" "}
            <button className="link" onClick={() => setAlt(true)}>
              Show command
            </button>
          </span>
        )}
        <span className="muted" style={{ fontSize: 12, lineHeight: 1.5 }}>
          The HTTP token is private to you; treat it like a password. Everything stays on this computer.
        </span>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- storage

/** Disk space used by the data folder, by part, with unused models removable. */
function UpdatesSection() {
  const [version, setVersion] = useState<string | null>(null);
  const [state, setState] = useState<
    | { kind: "idle" }
    | { kind: "checking" }
    | { kind: "current" }
    | { kind: "available"; update: Update }
    | { kind: "installing"; update: Update; percent: number | null }
    | { kind: "error"; message: string }
  >({ kind: "idle" });

  useEffect(() => {
    api.status().then((s) => setVersion(s.version)).catch(() => {});
  }, []);

  async function runCheck() {
    setState({ kind: "checking" });
    try {
      const update = await checkForUpdate();
      setState(update ? { kind: "available", update } : { kind: "current" });
    } catch (e) {
      setState({ kind: "error", message: `Couldn’t check for updates: ${String(e)}` });
    }
  }

  async function install(update: Update) {
    setState({ kind: "installing", update, percent: 0 });
    try {
      await installUpdate(update, (percent) => setState({ kind: "installing", update, percent }));
    } catch (e) {
      setState({ kind: "error", message: `The update didn’t install: ${String(e)}` });
    }
  }

  return (
    <section className="set-section">
      <span className="label">Updates</span>
      <div className="set-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 10 }}>
        <span style={{ display: "flex", alignItems: "center", gap: 10 }}>
          <span style={{ flex: 1, display: "flex", flexDirection: "column", gap: 2 }}>
            <span style={{ fontSize: 14, fontWeight: 500 }}>AgentShelf {version ?? ""}</span>
            <span className="muted" style={{ fontSize: 12 }}>
              {state.kind === "checking"
                ? "Checking…"
                : state.kind === "current"
                  ? "You have the latest version."
                  : state.kind === "available"
                    ? `Version ${state.update.version} is available.`
                    : state.kind === "installing"
                      ? `Downloading ${state.update.version}… ${state.percent ?? ""}${state.percent != null ? "%" : ""}`
                      : "Updates are signed and come from the project’s GitHub releases."}
            </span>
          </span>
          {state.kind === "available" ? (
            <button className="btn btn-cobalt" onClick={() => install(state.update)}>
              <Icon name="download" size={12} /> Update and restart
            </button>
          ) : (
            <button className="btn btn-light" disabled={state.kind === "checking" || state.kind === "installing"} onClick={runCheck}>
              <Icon name="refresh-cw" size={12} /> Check for updates
            </button>
          )}
        </span>
        {state.kind === "available" && state.update.body && (
          <span className="muted selectable" style={{ fontSize: 12, whiteSpace: "pre-wrap", lineHeight: 1.5 }}>
            {state.update.body}
          </span>
        )}
        {state.kind === "error" && <span className="miss-text" style={{ fontSize: 12 }}>{state.message}</span>}
      </div>
    </section>
  );
}

function StorageSection({ onError }: { onError: (message: string) => void }) {
  const [v, setV] = useState<StorageView | null>(null);
  const [loading, setLoading] = useState(true);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);

  const refresh = () => {
    setLoading(true);
    api
      .storage()
      .then(setV)
      .catch((e) => onError(String(e)))
      .finally(() => setLoading(false));
  };
  useEffect(refresh, []); // eslint-disable-line react-hooks/exhaustive-deps

  async function remove(name: string) {
    setRemoving(name);
    try {
      await api.removeModelFile(name);
      setConfirm(null);
      refresh();
    } catch (e) {
      onError(String(e));
    } finally {
      setRemoving(null);
    }
  }

  if (!v) {
    return (
      <section className="set-section">
        <span className="label">Storage</span>
        <div className="set-row muted">{loading ? "Measuring…" : "Not available"}</div>
      </section>
    );
  }
  const u = v.usage;
  const d = u.database;
  const otherDb = d.ocr_bytes + d.free_bytes + d.wal_bytes;
  const parts = [
    { key: "index", label: "Search indexes", note: "Keyword and exact-match indexes, document structure", bytes: d.index_bytes, color: "var(--cobalt)" },
    { key: "vectors", label: "Meaning vectors", note: "For search by meaning", bytes: d.vector_bytes, color: "var(--term-2)" },
    { key: "text", label: "Extracted text", note: "The text read from your documents", bytes: d.text_bytes, color: "var(--term-1)" },
    {
      key: "models",
      label: "Local models",
      note:
        v.models.length === 0
          ? "None downloaded yet"
          : `${plural(v.models.length, "file")}, ${plural(v.models.filter((m) => m.in_use).length, "in use", "in use")}: listed below`,
      bytes: u.models_bytes,
      color: "var(--term-3)",
    },
    {
      key: "other",
      label: "Other",
      note: [
        d.free_bytes > 0 && `${bytes(d.free_bytes)} free space reused by new indexing`,
        d.wal_bytes > 0 && `${bytes(d.wal_bytes)} recent changes not yet merged`,
        d.ocr_bytes > 0 && `${bytes(d.ocr_bytes)} OCR output`,
        `${bytes(u.logs_bytes)} logs`,
      ]
        .filter(Boolean)
        .join(" · "),
      bytes: otherDb + u.logs_bytes + u.other_bytes,
      color: "var(--ink-3)",
    },
  ];
  const total = Math.max(u.total_bytes, 1);
  const sourceTotal = u.libraries.reduce((a, l) => a + l.source_bytes, 0);

  return (
    <section className="set-section">
      <span className="label" style={{ display: "flex", alignItems: "center" }}>
        Storage
        <button className="small-chip" style={{ marginLeft: "auto" }} onClick={refresh} disabled={loading}>
          {loading ? "Measuring…" : "Refresh"}
        </button>
      </span>
      <div className="set-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 12 }}>
        <span style={{ display: "flex", alignItems: "baseline", gap: 8 }}>
          <span className="tnum" style={{ fontSize: 22, fontWeight: 600, letterSpacing: "-0.02em" }}>
            {bytes(u.total_bytes)}
          </span>
          <span className="muted" style={{ fontSize: 12 }}>
            used by AgentShelf on this computer
          </span>
        </span>
        <div className="storage-bar" role="img" aria-label={parts.map((p) => `${p.label} ${bytes(p.bytes)}`).join(", ")}>
          {parts
            .filter((p) => p.bytes > 0)
            .map((p) => (
              <span key={p.key} style={{ width: `${(100 * p.bytes) / total}%`, background: p.color }} />
            ))}
        </div>
        <div className="storage-legend">
          {parts.map((p) => (
            <span key={p.key} className="storage-part">
              <span className="dot" style={{ background: p.color }} />
              <span style={{ flex: 1, display: "flex", flexDirection: "column", gap: 1 }}>
                <span style={{ fontSize: 13, fontWeight: 500 }}>{p.label}</span>
                <span className="muted" style={{ fontSize: 11.5 }}>{p.note}</span>
              </span>
              <span className="tnum" style={{ fontSize: 13 }}>{bytes(p.bytes)}</span>
            </span>
          ))}
        </div>
        {sourceTotal > 0 && (
          <span className="muted" style={{ fontSize: 12, lineHeight: 1.5 }}>
            Your documents ({bytes(sourceTotal)}) are indexed where they are and not copied; they are not counted here.
          </span>
        )}
      </div>

      {v.models.length > 0 && (
        <div className="set-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 10 }}>
          <span style={{ display: "flex", alignItems: "baseline", gap: 8 }}>
            <span style={{ fontSize: 13, fontWeight: 600, flex: 1 }}>Local models</span>
            <span className="tnum" style={{ fontSize: 13, fontWeight: 600 }}>{bytes(u.models_bytes)}</span>
          </span>
          <span className="muted" style={{ fontSize: 12, lineHeight: 1.45 }}>
            Models that run on this computer.
          </span>
          {v.models.map((m) => (
            <span key={m.name} style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <span style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 1 }}>
                <span style={{ fontSize: 13, fontWeight: 500, overflowWrap: "anywhere" }}>{m.model ?? m.name}</span>
                <span className="muted" style={{ fontSize: 11.5 }}>
                  {m.note}
                  {m.model ? ` · ${m.name}` : ""}
                </span>
              </span>
              <span className="tnum" style={{ fontSize: 13 }}>{bytes(m.bytes)}</span>
              {m.in_use ? (
                <span className="small-chip" aria-disabled="true" style={{ opacity: 0.6 }}>
                  In use
                </span>
              ) : confirm === m.name ? (
                <button className="small-chip danger" disabled={removing === m.name} onClick={() => remove(m.name)}>
                  {removing === m.name ? "Removing…" : `Remove ${bytes(m.bytes)}`}
                </button>
              ) : (
                <button className="small-chip" onClick={() => setConfirm(m.name)}>
                  Remove
                </button>
              )}
            </span>
          ))}
        </div>
      )}

      {u.libraries.length > 0 && (
        <div className="set-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
          <span className="muted" style={{ fontSize: 12 }}>By library (estimated: the search indexes are shared)</span>
          {u.libraries.map((l) => (
            <span key={l.id} style={{ display: "flex", alignItems: "baseline", gap: 8 }}>
              <span style={{ flex: 1, minWidth: 0 }}>
                <span style={{ fontSize: 13, fontWeight: 500 }}>{displayName(l.name)}</span>{" "}
                <span className="muted" style={{ fontSize: 12 }}>
                  {plural(l.documents, "document")} · {bytes(l.source_bytes)} of files
                </span>
              </span>
              <span className="tnum" style={{ fontSize: 13 }}>about {bytes(l.estimated_bytes)}</span>
            </span>
          ))}
        </div>
      )}
    </section>
  );
}

// ---------------------------------------------------------------- settings

export function SettingsSheet({
  onCopy,
  onModelChanged,
  onError,
  onClose,
}: {
  onCopy: (text: string, what: string) => void;
  onModelChanged: () => void;
  onError: (message: string) => void;
  onClose: () => void;
}) {
  const [s, setS] = useState<Settings | null>(null);
  const [mcp, setMcp] = useState<McpInfo | null>(null);
  const [showToken, setShowToken] = useState(false);
  const [dl, setDl] = useState<ModelDownloadEvent | null>(null);

  const refresh = () => api.settings().then(setS).catch((e) => onError(String(e)));
  useEffect(() => {
    refresh();
    api.mcpInfo().then(setMcp).catch(() => {});
    let un: (() => void) | undefined;
    import("@tauri-apps/api/event").then(({ listen }) =>
      listen<ModelDownloadEvent>("model-download", (e) => {
        setDl(e.payload);
        if (e.payload.phase !== "downloading") refresh();
      }).then((f) => (un = f)),
    );
    return () => un?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function chooseModel(id: string) {
    try {
      await api.setEmbeddingModel(id);
      await refresh();
      onModelChanged();
    } catch (e) {
      onError(String(e));
    }
  }

  async function toggleRerank() {
    if (!s) return;
    try {
      await api.setReranking(!s.reranking);
      await refresh();
    } catch (e) {
      onError(String(e));
    }
  }

  return (
    <div className="settings" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        className="settings-panel glass-pop"
        role="dialog"
        aria-modal="true"
        aria-label="Settings"
        onKeyDown={(e) => e.key === "Escape" && onClose()}
      >
        <div className="settings-head">
          <span style={{ fontSize: 20, fontWeight: 600, letterSpacing: "-0.02em" }}>Settings</span>
          <button className="icon-btn" style={{ marginLeft: "auto" }} onClick={onClose} aria-label="Close settings" autoFocus>
            <Icon name="x" />
          </button>
        </div>
        {!s ? (
          <div className="settings-body muted">Loading…</div>
        ) : (
          <div className="settings-body">
            <section className="set-section">
              <span className="label">Search by meaning: embedding model</span>
              {s.embedders.map((m) => (
                <button key={m.id} className={`set-row ${m.selected ? "on" : ""}`} onClick={() => !m.selected && chooseModel(m.id)} aria-pressed={m.selected}>
                  <span className={`radio ${m.selected ? "on" : ""}`} />
                  <span style={{ flex: 1, display: "flex", flexDirection: "column", gap: 2 }}>
                    <span style={{ fontSize: 14, fontWeight: 500 }}>{m.name}</span>
                    <span className="muted" style={{ fontSize: 12 }}>
                      {num(m.size_mb)} MB · {m.downloaded ? "downloaded" : "not downloaded"} · runs on this computer
                      {m.min_profile === s.profile ? " · suited to this computer" : m.min_profile === "standard" ? " · best on Apple Silicon or a GPU" : ""}
                    </span>
                  </span>
                </button>
              ))}
              <span className="muted" style={{ fontSize: 12 }}>
                Each model needs its own embedding pass: after switching, turn search by meaning on again from the
                Meaning control.
              </span>
            </section>

            <section className="set-section">
              <span className="label">Reranking</span>
              <div className="set-row">
                <span style={{ flex: 1, display: "flex", flexDirection: "column", gap: 2 }}>
                  <span style={{ fontSize: 14, fontWeight: 500 }}>Rerank top results with {s.reranker.name}</span>
                  <span className="muted" style={{ fontSize: 12, lineHeight: 1.45 }}>
                    {num(s.reranker.size_mb)} MB{s.reranker.downloaded ? ", downloaded" : ", downloaded when turned on"}. Runs on
                    this computer and slows each search; best on Apple Silicon.
                  </span>
                  {(s.reranker_downloading || dl?.phase === "downloading") && (
                    <span className="muted tnum" style={{ fontSize: 12 }}>
                      Downloading… {dl?.percent ?? 0}%
                    </span>
                  )}
                  {dl?.phase === "error" && <span className="miss-text" style={{ fontSize: 12 }}>{dl.error}</span>}
                </span>
                <button className={`switch lg ${s.reranking ? "on" : ""}`} role="switch" aria-checked={s.reranking} aria-label="Reranking" onClick={toggleRerank} />
              </div>
            </section>

            <UpdatesSection />

            <StorageSection onError={onError} />

            <section className="set-section">
              <span className="label">This computer</span>
              <div className="set-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 10 }}>
                <span style={{ display: "flex", gap: 8 }}>
                  <span className="muted" style={{ width: 120 }}>
                    Hardware profile
                  </span>
                  <span>
                    {s.profile === "standard" ? "Standard (Apple Silicon or a capable GPU)" : "Lite (CPU only: smaller models)"}
                  </span>
                </span>
                <span style={{ display: "flex", gap: 8 }}>
                  <span className="muted" style={{ width: 120 }}>
                    Model runtime
                  </span>
                  <span>{s.runtime_found ? "llama.cpp found" : "llama.cpp not found"}</span>
                </span>
                <span style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
                  <span className="muted" style={{ width: 120, flex: "none" }}>
                    Data folder
                  </span>
                  <span className="mono selectable" style={{ fontSize: 12, wordBreak: "break-all", flex: 1 }}>
                    {s.data_folder}
                  </span>
                  <button className="small-chip" onClick={() => onCopy(s.data_folder, "Path copied")}>
                    <Icon name="copy" size={12} /> Copy
                  </button>
                </span>
              </div>
            </section>

            <section className="set-section">
              <span className="label">Agents (MCP)</span>
              <div className="set-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 10 }}>
                {mcp?.http ? (
                  <>
                    <span style={{ display: "flex", gap: 8, alignItems: "center" }}>
                      <span className="muted" style={{ width: 120 }}>
                        Endpoint
                      </span>
                      <span className="mono selectable" style={{ fontSize: 12, flex: 1 }}>
                        {mcp.http.url}
                      </span>
                      <button className="small-chip" onClick={() => onCopy(mcp.http!.url, "Endpoint copied")}>
                        <Icon name="copy" size={12} /> Copy
                      </button>
                    </span>
                    <span style={{ display: "flex", gap: 8, alignItems: "center" }}>
                      <span className="muted" style={{ width: 120 }}>
                        Token
                      </span>
                      <span className="mono selectable" style={{ fontSize: 12, flex: 1, wordBreak: "break-all" }}>
                        {showToken ? mcp.http.token : "•".repeat(24)}
                      </span>
                      <button className="small-chip" onClick={() => setShowToken((t) => !t)}>
                        <Icon name={showToken ? "eye-off" : "eye"} size={12} /> {showToken ? "Hide" : "Show"}
                      </button>
                      <button className="small-chip" onClick={() => onCopy(mcp.http!.token, "Token copied")}>
                        <Icon name="copy" size={12} /> Copy
                      </button>
                    </span>
                  </>
                ) : (
                  <span className="miss-text">HTTP endpoint not running{mcp?.http_error ? `: ${mcp.http_error}` : ""}</span>
                )}
              </div>
            </section>
          </div>
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- scope picker

export function ScopePicker({
  library,
  docs,
  scopeDoc,
  onPick,
  onClose,
}: {
  library: string;
  docs: DocumentInfo[];
  scopeDoc: number | null;
  onPick: (id: number | null) => void;
  onClose: () => void;
}) {
  const [filter, setFilter] = useState("");
  const list = useMemo(() => {
    const f = filter.trim().toLowerCase();
    return docs.filter((d) => d.status === "indexed" && (!f || docTitle(d).toLowerCase().includes(f) || d.path.toLowerCase().includes(f)));
  }, [docs, filter]);
  return (
    <div
      className="pop glass-pop"
      style={{ bottom: 150, left: "50%", transform: "translateX(-50%)", width: 440, padding: 8, maxHeight: 420 }}
      role="dialog"
      aria-label="Search in"
      onKeyDown={(e) => e.key === "Escape" && onClose()}
    >
      <input className="text-input" placeholder="Filter documents…" value={filter} onChange={(e) => setFilter(e.target.value)} autoFocus aria-label="Filter documents" />
      <button className={`menu-row ${scopeDoc == null ? "on" : ""}`} style={{ marginTop: 6 }} onClick={() => onPick(null)}>
        <Icon name="layers" size={14} />
        <span className="t" style={{ fontSize: 13 }}>
          All {plural(docs.filter((d) => d.status === "indexed").length, "document")} in {library}
        </span>
      </button>
      <div style={{ height: Math.min(300, list.length * 40), display: "flex", flexDirection: "column" }}>
        <VirtualList
          className="tight"
          ariaLabel="Documents"
          items={list}
          getKey={(d) => d.id}
          estimate={() => 40}
          render={(d) => (
            <button className={`menu-row ${d.id === scopeDoc ? "on" : ""}`} data-nav onClick={() => onPick(d.id)} title={d.path}>
              <Icon name="file-text" size={14} />
              <span className="t" style={{ fontSize: 13, fontWeight: 400, flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {docTitle(d)}
              </span>
              {d.page_count != null && <span className="s tnum">{plural(d.page_count, "page")}</span>}
            </button>
          )}
        />
      </div>
    </div>
  );
}
