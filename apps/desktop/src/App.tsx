// AgentShelf desktop: the Evidence Desk.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  api,
  parseRef,
  type CollectionSummary,
  type DocumentInfo,
  type EmbedEvent,
  type EmbeddingStatus,
  type GrepResponse,
  type OcrEvent,
  type OcrStatus,
  type PageInfo,
  type SearchHit,
  type SearchResponse,
  type SourceInfo,
  type Status,
  type SyncDone,
  type SyncItem,
  type VerifyResponse,
} from "./api";
import { CHANNEL_CLASS, docTitle, engineMode, num, pageLabel, parseQuery, plural, queryTerms } from "./format";
import { snippetText } from "./highlight";
import { Icon } from "./icons";
import { evictPdf } from "./PdfPage";
import { CommandBar, type PaletteItem } from "./components/CommandBar";
import { IndexingToast, LeftCapsule, LibraryMenu, RightCapsule, displayName, type SyncProgress } from "./components/Chrome";
import {
  DocHealth,
  GrepEvidence,
  LibraryBrowse,
  NoResults,
  SearchEvidence,
  VerifyEvidence,
  Welcome,
  groupHits,
  needsOcr,
  sectionLabel,
  type Suggestion,
} from "./components/Evidence";
import { DeskNotes, FrontPage, deskNotes, type RecentRead } from "./components/FrontPage";
import { ConnectPopover, MeaningPopover, ScopePicker, SettingsSheet } from "./components/Popovers";
import { Reader, clearReaderCache, type NoteHead, type RailMark, type ReaderTarget } from "./components/Reader";
import { checkForUpdate } from "./updates";

type Results =
  | { kind: "search"; text: string; data: SearchResponse; ms: number; meaningOnly: boolean; everywhere: boolean }
  | { kind: "grep"; text: string; data: GrepResponse; ms: number; ignoreCase: boolean }
  | { kind: "verify"; text: string; data: VerifyResponse; ms: number };

type Pop = "library" | "meaning" | "connect" | "settings" | "scope" | null;

const LIB_KEY = "agentshelf.library";
const RECENT_KEY = "agentshelf.recent";
const READS_KEY = "agentshelf.reads";

function load<T>(key: string, fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return v ? (JSON.parse(v) as T) : fallback;
  } catch {
    return fallback;
  }
}

function save(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* storage unavailable */
  }
}

const EMPTY_SYNC: SyncProgress = { running: false, checked: 0, changed: 0, lastPath: null, failures: [], summary: null };

export default function App() {
  const [status, setStatus] = useState<Status | null>(null);
  const [libraries, setLibraries] = useState<CollectionSummary[]>([]);
  const [libId, setLibId] = useState<number | null>(() => load<number | null>(LIB_KEY, null));
  const [docs, setDocs] = useState<DocumentInfo[]>([]);
  const [otherDocs, setOtherDocs] = useState<DocumentInfo[]>([]);
  const [sources, setSources] = useState<SourceInfo[]>([]);
  const [loaded, setLoaded] = useState(false);

  const [query, setQuery] = useState("");
  const [ignoreCase, setIgnoreCase] = useState(true);
  const [scopeDoc, setScopeDoc] = useState<number | null>(null);
  const [results, setResults] = useState<Results | null>(null);
  const [busy, setBusy] = useState(false);
  const [panel, setPanel] = useState<"results" | "browse" | "health">("browse");
  const [healthDoc, setHealthDoc] = useState<number | null>(null);
  const [healthPages, setHealthPages] = useState<PageInfo[]>([]);
  const [target, setTarget] = useState<ReaderTarget | null>(null);
  const [activeIndex, setActiveIndex] = useState<number | null>(null);

  const [pop, setPop] = useState<Pop>(null);
  // A quiet check a few seconds after start; failures (offline, dev builds) stay quiet.
  const [updateVersion, setUpdateVersion] = useState<string | null>(null);
  useEffect(() => {
    const t = setTimeout(() => {
      checkForUpdate()
        .then((u) => setUpdateVersion(u?.version ?? null))
        .catch(() => {});
    }, 5000);
    return () => clearTimeout(t);
  }, []);
  const [palette, setPalette] = useState(false);
  const [emb, setEmb] = useState<EmbeddingStatus | null>(null);
  const [embEvent, setEmbEvent] = useState<EmbedEvent | null>(null);
  const [ocr, setOcr] = useState<OcrStatus | null>(null);
  const [ocrEvent, setOcrEvent] = useState<OcrEvent | null>(null);
  const [agentsOk, setAgentsOk] = useState(true);
  const [sync, setSync] = useState<SyncProgress>(EMPTY_SYNC);
  const [toast, setToast] = useState(false);
  const [dragging, setDragging] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [recent, setRecent] = useState<string[]>(() => load<string[]>(RECENT_KEY, []));
  const [reads, setReads] = useState<RecentRead[]>(() => load<RecentRead[]>(READS_KEY, []));

  const input = useRef<HTMLInputElement>(null);
  const syncStart = useRef<number>(0);
  const libRef = useRef(libId);
  libRef.current = libId;
  const docIds = useRef<number[]>([]);

  const library = libraries.find((l) => l.id === libId) ?? null;
  const docsById = useMemo(() => new Map([...otherDocs, ...docs].map((d) => [d.id, d])), [docs, otherDocs]);
  docIds.current = [...docsById.keys()];

  // ---------------------------------------------------------------- loading

  const refreshLibrary = useCallback(async () => {
    try {
      const libs = await api.collections();
      setLibraries(libs);
      let id = libRef.current;
      if (id == null || !libs.some((l) => l.id === id)) {
        id = (libs.find((l) => l.name === "default") ?? libs[0])?.id ?? null;
        libRef.current = id;
        setLibId(id);
      }
      const [d, s] = await Promise.all([api.documents(id), api.sources(id)]);
      setDocs(d);
      setSources(s);
      setLoaded(true);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const refreshModels = useCallback(() => {
    api.embeddingStatus().then(setEmb).catch(() => {});
    api.ocrStatus().then(setOcr).catch(() => {});
  }, []);

  useEffect(() => save(LIB_KEY, libId), [libId]);

  // Remember what was read last, for "Continue reading".
  useEffect(() => {
    if (!target) return;
    setReads((r) => {
      const next = [{ id: target.documentId, page: target.page }, ...r.filter((x) => x.id !== target.documentId)].slice(0, 8);
      save(READS_KEY, next);
      return next;
    });
  }, [target]);

  useEffect(() => {
    api.status().then(setStatus).catch((e) => setError(String(e)));
    api.mcpInfo().then((m) => setAgentsOk(m.http != null || m.stdio_command != null)).catch(() => {});
    refreshLibrary();
    refreshModels();
    const un = [
      listen<SyncItem>("sync-item", (e) => {
        const it = e.payload;
        setSync((s) => {
          const fresh = !s.running || s.summary != null;
          if (fresh) syncStart.current = Date.now();
          const base = fresh ? { ...EMPTY_SYNC, failures: s.failures } : s;
          const changed = it.outcome === "added" || it.outcome === "updated";
          return {
            ...base,
            running: true,
            summary: null,
            checked: base.checked + 1,
            changed: base.changed + (changed ? 1 : 0),
            lastPath: changed ? it.path : base.lastPath,
            failures: it.outcome === "failed" ? [...base.failures, it] : base.failures,
          };
        });
        if (it.outcome !== "unchanged" || Date.now() - syncStart.current > 1200) setToast(true);
      }),
      listen<SyncDone>("sync-done", (e) => {
        const d = e.payload;
        const parts: string[] = [];
        if (d.added) parts.push(`${num(d.added)} added`);
        if (d.updated) parts.push(`${num(d.updated)} updated`);
        if (d.missing) parts.push(`${num(d.missing)} missing`);
        if (d.failed) parts.push(`${num(d.failed)} failed`);
        setSync((s) => ({
          ...s,
          running: false,
          summary: parts.length ? `This run: ${parts.join(" · ")} · search keeps working while indexing` : null,
        }));
        if (d.error) setError(d.error);
        if (d.added || d.updated || d.missing) {
          clearReaderCache();
          // Changed files are read from disk again the next time they are shown.
          for (const id of docIds.current) evictPdf(id);
          setTarget((t) => (t ? { ...t } : t));
        }
        refreshLibrary();
        refreshModels();
        if (!d.failed) {
          if (parts.length) window.setTimeout(() => setToast(false), 4000);
          else setToast(false);
        }
      }),
      listen<EmbedEvent>("embed-progress", (e) => {
        setEmbEvent(e.payload);
        if (e.payload.phase === "done" || e.payload.phase === "error") {
          if (e.payload.error) setError(e.payload.error);
          api.embeddingStatus().then(setEmb).catch(() => {});
        }
      }),
      listen<OcrEvent>("ocr-progress", (e) => {
        setOcrEvent(e.payload);
        if (e.payload.phase === "done" || e.payload.phase === "error") {
          if (e.payload.error) setError(e.payload.error);
          clearReaderCache();
          refreshLibrary();
          refreshModels();
          setTarget((t) => (t ? { ...t } : t));
          setHealthDoc((h) => {
            if (h != null) api.pages(h).then(setHealthPages).catch(() => {});
            return h;
          });
        }
      }),
      getCurrentWebview().onDragDropEvent((e) => {
        const p = e.payload;
        if (p.type === "enter") setDragging(p.paths.length || 1);
        else if (p.type === "leave") setDragging(null);
        else if (p.type === "drop") {
          setDragging(null);
          addPaths(p.paths);
        }
      }),
    ];
    return () => {
      un.forEach((u) => u.then((f) => f()));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Switching libraries starts over.
  const firstLib = useRef(true);
  useEffect(() => {
    if (firstLib.current) {
      firstLib.current = false;
      return;
    }
    setResults(null);
    setTarget(null);
    setScopeDoc(null);
    setPanel("browse");
    setOtherDocs([]);
    Promise.all([api.documents(libId), api.sources(libId)])
      .then(([d, s]) => {
        setDocs(d);
        setSources(s);
      })
      .catch((e) => setError(String(e)));
  }, [libId]);

  useEffect(() => {
    if (!notice) return;
    const t = window.setTimeout(() => setNotice(null), 1800);
    return () => window.clearTimeout(t);
  }, [notice]);

  // ---------------------------------------------------------------- actions

  async function addPaths(paths: string[]) {
    if (paths.length === 0) return;
    setError(null);
    setPop(null);
    try {
      await api.addPaths(paths, libRef.current);
      setToast(true);
      setSync((s) => ({ ...EMPTY_SYNC, failures: s.failures, running: true }));
      refreshLibrary();
    } catch (e) {
      setError(String(e));
    }
  }

  async function pickFiles(directory: boolean) {
    setPop(null);
    const picked = await openDialog({
      multiple: !directory,
      directory,
      filters: directory ? undefined : [{ name: "Documents", extensions: ["pdf", "docx", "docm", "dotx", "dotm", "pptx", "pptm", "ppsx", "ppsm", "xlsx", "xlsm", "xlsb", "xls", "ods", "csv", "tsv", "html", "htm", "xhtml", "md", "markdown", "txt", "text"] }],
    });
    if (picked) addPaths(Array.isArray(picked) ? picked : [picked]);
  }

  function copy(text: string, what: string) {
    navigator.clipboard
      .writeText(text)
      .then(() => setNotice(what))
      .catch(() => setError("Could not copy to the clipboard"));
  }

  function remember(raw: string) {
    setRecent((r) => {
      const next = [raw, ...r.filter((x) => x !== raw)].slice(0, 12);
      save(RECENT_KEY, next);
      return next;
    });
  }

  async function run(opts: { raw?: string; meaningOnly?: boolean; everywhere?: boolean; scope?: number | null } = {}) {
    const raw = opts.raw ?? query;
    const p = parseQuery(raw);
    if (!p.text) return;
    if (opts.raw != null) setQuery(raw);
    const scope = opts.scope !== undefined ? opts.scope : scopeDoc;
    const collection = opts.everywhere ? null : libId;
    setBusy(true);
    setError(null);
    setPop(null);
    remember(raw);
    const t0 = performance.now();
    try {
      if (opts.everywhere) api.documents(null).then(setOtherDocs).catch(() => {});
      if (p.mode === "grep") {
        const ic = ignoreCase || p.ignoreCaseFlag;
        const data = await api.grep(p.text, ic, false, collection, scope);
        setResults({ kind: "grep", text: p.text, data, ms: performance.now() - t0, ignoreCase: ic });
        if (data.matches.length) openGrep(data, 0);
      } else if (p.mode === "verify") {
        const data = await api.verify(p.text, collection, scope);
        setResults({ kind: "verify", text: p.text, data, ms: performance.now() - t0 });
        if (data.locations.length) openVerify(data, 0);
      } else {
        const meaningOnly = !!opts.meaningOnly;
        const data = await api.search(p.text, engineMode(p.mode, meaningOnly), collection, scope, 100);
        setResults({ kind: "search", text: p.text, data, ms: performance.now() - t0, meaningOnly, everywhere: !!opts.everywhere });
        setActiveIndex(null);
        if (data.hits.length) openHit(data.hits[0]);
      }
      setPanel("results");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  function openHit(h: SearchHit) {
    setTarget({
      documentId: h.document_id,
      page: h.page_start,
      span: { start: h.byte_start, end: h.byte_end, ref: h.ref, tone: "cited", channels: h.matched_by },
    });
  }

  function openGrep(data: GrepResponse, i: number) {
    const m = data.matches[i];
    const r = m && parseRef(m.ref);
    if (!m || !r) return;
    setActiveIndex(i);
    setTarget({ documentId: m.document_id, page: m.page, span: { start: r.start, end: r.end, ref: m.ref, tone: "grep" } });
  }

  function openVerify(data: VerifyResponse, i: number) {
    const l = data.locations[i];
    if (!l) return;
    setActiveIndex(i);
    setTarget({
      documentId: l.document_id,
      page: l.page_start,
      span: { start: l.byte_start, end: l.byte_end, ref: l.ref, tone: "verified" },
    });
  }

  function openDoc(d: DocumentInfo, page: number | null = null) {
    const paged = d.kind === "pdf" || d.kind === "presentation";
    setTarget({ documentId: d.id, page: paged ? (page ?? 1) : null, span: null, textStart: 0 });
  }

  async function openHealth(d: DocumentInfo) {
    setPop(null);
    setHealthDoc(d.id);
    setPanel("health");
    try {
      const pages = await api.pages(d.id);
      setHealthPages(pages);
      const first = pages.find(needsOcr)?.page_no ?? 1;
      setTarget({ documentId: d.id, page: first, span: null });
    } catch (e) {
      setError(String(e));
    }
  }

  async function createLibrary(name: string) {
    try {
      const c = await api.createCollection(name);
      await refreshLibrary();
      setLibId(c.id);
    } catch (e) {
      setError(String(e));
    }
  }

  async function renameLibrary(id: number, name: string) {
    try {
      await api.renameCollection(id, name);
      refreshLibrary();
    } catch (e) {
      setError(String(e));
    }
  }

  async function deleteLibrary(id: number) {
    try {
      await api.deleteCollection(id);
      if (id === libId) {
        const next = libraries.find((l) => l.id !== id)?.id ?? null;
        libRef.current = next;
        setLibId(next);
      }
      refreshLibrary();
    } catch (e) {
      setError(String(e));
    }
  }

  async function unlink(path: string) {
    try {
      await api.removeSource(path, libId);
      if (target && docsById.get(target.documentId)?.path.startsWith(path)) setTarget(null);
      refreshLibrary();
    } catch (e) {
      setError(String(e));
    }
  }

  const embRunning = !!emb && (emb.running || embEvent?.phase === "embedding" || embEvent?.phase === "downloading");

  function toggleMeaning() {
    if (!emb) return;
    if (embRunning) api.stopEmbedding();
    else {
      setEmbEvent({ phase: "embedding", done: 0, remaining: emb.total - emb.embedded, percent: null, error: null });
      api.embedNow();
    }
  }

  // ---------------------------------------------------------------- keyboard

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPop(null);
        setPalette((p) => !p);
        return;
      }
      if (e.key === "Escape") {
        if (palette) setPalette(false);
        else if (pop) setPop(null);
        return;
      }
      const el = document.activeElement as HTMLElement | null;
      const typing = el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable);
      if (!typing && !mod && e.key === "/") {
        e.preventDefault();
        input.current?.focus();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [palette, pop]);

  // ---------------------------------------------------------------- derived view state

  const firstRun = loaded && sources.length === 0 && docs.length === 0;
  const terms = results?.kind === "search" && !results.meaningOnly ? queryTerms(results.text) : [];
  const groups = useMemo(
    () => (results?.kind === "search" ? groupHits(results.data.hits, docsById) : []),
    [results, docsById],
  );

  const readerDoc = target ? (docsById.get(target.documentId) ?? null) : null;
  const libReads = reads.filter((r) => docs.some((d) => d.id === r.id));

  const marks: RailMark[] = useMemo(() => {
    if (!target || !results) return [];
    const id = target.documentId;
    if (results.kind === "search")
      return results.data.hits
        .filter((h) => h.document_id === id)
        .map((h) => ({ page: h.page_start, byte: h.byte_start, cls: CHANNEL_CLASS[h.matched_by[0] ?? "words"] }));
    if (results.kind === "grep")
      return results.data.matches
        .filter((m) => m.document_id === id)
        .map((m) => ({ page: m.page, byte: parseRef(m.ref)?.start ?? 0, cls: "c-cobalt" }));
    return results.data.locations
      .filter((l) => l.document_id === id)
      .map((l) => ({ page: l.page_start, byte: l.byte_start, cls: "c-term3" }));
  }, [target, results]);

  let head: NoteHead | null = null;
  let alsoIn: { label: string; open: () => void }[] = [];
  if (target?.span && results) {
    if (results.kind === "search") {
      head = { label: "Cited" };
      alsoIn = results.data.hits
        .filter((h) => h.document_id === target.documentId && h.ref !== target.span?.ref)
        .slice(0, 4)
        .map((h) => {
          const sec = sectionLabel(h.section, readerDoc ? docTitle(readerDoc) : "");
          const label = [pageLabel(h.page_start, h.page_end), sec].filter(Boolean).join(" · ") || snippetText(h.snippet).slice(0, 48) + "…";
          return { label, open: () => openHit(h) };
        });
    } else if (results.kind === "grep" && activeIndex != null) {
      const n = results.data.matches.length;
      const data = results.data;
      head = {
        label: `Match ${num(activeIndex + 1)} of ${num(n)}${data.truncated ? "+" : ""}`,
        stepper: {
          prev: activeIndex > 0 ? () => openGrep(data, activeIndex - 1) : null,
          next: activeIndex < n - 1 ? () => openGrep(data, activeIndex + 1) : null,
        },
      };
    } else if (results.kind === "verify") {
      head = { label: "Verified" };
      const data = results.data;
      alsoIn = data.locations
        .map((l, i) => ({ l, i }))
        .filter(({ l, i }) => l.document_id === target.documentId && i !== activeIndex)
        .map(({ l, i }) => ({ label: pageLabel(l.page_start, l.page_end) || "Another location", open: () => openVerify(data, i) }));
    }
  } else if (target?.span) {
    head = { label: "Cited" };
  }

  const noResults =
    !!results &&
    ((results.kind === "search" && results.data.hits.length === 0) || (results.kind === "grep" && results.data.matches.length === 0));
  const scopeName = scopeDoc != null ? docsById.get(scopeDoc) : null;
  const libName = library ? displayName(library.name) : "this library";
  const indexedCount = docs.filter((d) => d.status === "indexed").length;
  const scopeLabel = scopeName ? docTitle(scopeName) : firstRun ? "no documents yet" : `all ${plural(indexedCount, "document")}`;

  function suggestions(): Suggestion[] {
    if (!results) return [];
    const out: Suggestion[] = [];
    const text = results.text;
    if (results.kind === "search") {
      const ready = !!emb && emb.embedded > 0;
      if (!results.meaningOnly && ready)
        out.push({
          icon: "cpu",
          title: "Search by meaning",
          detail: `Finds passages that say it in other words · ${Math.floor((emb!.embedded / Math.max(1, emb!.total)) * 100)}% of passages ready`,
          run: () => run({ raw: text, meaningOnly: true }),
        });
      else if (!ready && emb?.runtime_found)
        out.push({ icon: "cpu", title: "Turn on search by meaning", detail: "Finds passages that say it in other words", run: () => setPop("meaning") });
      out.push({ icon: "search", title: `=${text}`, detail: "Exact text: codes, IDs and partial words", run: () => run({ raw: `=${text}` }) });
    } else if (results.kind === "grep") {
      if (!results.ignoreCase)
        out.push({ icon: "hash", title: `/${text}/i`, detail: "The same pattern, ignoring letter case", run: () => run({ raw: `/${text}/i` }) });
      out.push({ icon: "search", title: text, detail: "A ranked search for these words", run: () => run({ raw: text }) });
    }
    if (scopeDoc != null)
      out.push({
        icon: "search",
        title: `All documents in ${libName}`,
        detail: "Search beyond the one document",
        run: () => {
          setScopeDoc(null);
          run({ raw: query, scope: null });
        },
      });
    if (libraries.length > 1 && !(results.kind === "search" && results.everywhere))
      out.push({ icon: "globe", title: "Every library", detail: `Search all ${libraries.length} libraries`, run: () => run({ raw: query, everywhere: true }) });
    return out;
  }

  const paletteItems: PaletteItem[] = [];
  if (target?.span) {
    const ref = target.span.ref;
    paletteItems.push({ id: "copy-ref", section: "Actions", icon: "copy", label: "Copy reference for this passage", run: () => copy(ref, "Reference copied") });
  }
  paletteItems.push({ id: "rescan", section: "Actions", icon: "refresh-cw", label: "Rescan linked files and folders", run: () => api.resync() });
  if (emb?.runtime_found && emb.total > 0 && (embRunning || emb.embedded < emb.total))
    paletteItems.push({
      id: "meaning",
      section: "Actions",
      icon: embRunning ? "pause" : "cpu",
      label: embRunning ? "Pause search by meaning" : "Turn on search by meaning",
      run: toggleMeaning,
    });
  paletteItems.push({ id: "connect", section: "Actions", icon: "link", label: "Connect an agent", run: () => setPop("connect") });
  paletteItems.push({ id: "files", section: "Actions", icon: "file-plus", label: "Add files…", run: () => pickFiles(false) });
  paletteItems.push({ id: "folder", section: "Actions", icon: "folder-plus", label: "Add folder…", run: () => pickFiles(true) });
  paletteItems.push({ id: "libs", section: "Actions", icon: "folder", label: "Manage libraries…", keywords: "new rename delete collection", run: () => setPop("library") });
  paletteItems.push({ id: "settings", section: "Actions", icon: "settings", label: "Settings", keywords: "model reranking data folder token", run: () => setPop("settings") });
  for (const l of libraries)
    if (l.id !== libId)
      paletteItems.push({ id: `lib${l.id}`, section: "Libraries", icon: "folder", label: `Switch to ${displayName(l.name)}`, meta: plural(l.documents, "doc"), run: () => setLibId(l.id) });
  for (const d of docs)
    if (d.status === "indexed")
      paletteItems.push({
        id: `doc${d.id}`,
        section: "Open document",
        icon: "file-text",
        label: docTitle(d),
        keywords: d.path,
        meta: d.page_count != null ? plural(d.page_count, "page") : undefined,
        run: () => openDoc(d),
      });
  for (const r of recent) paletteItems.push({ id: `r${r}`, section: "Recent searches", icon: "clock", label: r, run: () => run({ raw: r }) });

  // ---------------------------------------------------------------- render

  let evidence;
  if (firstRun) evidence = <Welcome />;
  else if (panel === "health" && healthDoc != null && docsById.get(healthDoc))
    evidence = (
      <DocHealth
        doc={docsById.get(healthDoc)!}
        pages={healthPages}
        currentPage={target?.documentId === healthDoc ? target.page : null}
        onPage={(p) => setTarget({ documentId: healthDoc, page: p, span: null })}
        onBack={{ label: results ? "Back to results" : `Back to ${libName}`, run: () => setPanel(results ? "results" : "browse") }}
      />
    );
  else if (results && panel === "results" && noResults)
    evidence = (
      <NoResults
        query={results.text}
        lede={
          results.kind === "grep"
            ? `No line in ${plural(results.data.documents_searched, "document")} matches this pattern.`
            : results.kind === "search" && results.meaningOnly
              ? "Nothing close in meaning either. The library may not cover this."
              : "Keyword search looks for the words the documents use. Try their wording, or search by meaning."
        }
        suggestions={suggestions()}
      />
    );
  else if (results?.kind === "search" && panel === "results")
    evidence = (
      <SearchEvidence
        groups={groups}
        total={results.data.hits.length}
        ms={results.ms}
        terms={terms}
        activeRef={target?.span?.ref ?? null}
        activeDoc={target?.documentId ?? null}
        onOpenHit={openHit}
      />
    );
  else if (results?.kind === "grep" && panel === "results")
    evidence = <GrepEvidence data={results.data} pattern={results.text} ignoreCase={results.ignoreCase} docsById={docsById} activeIndex={activeIndex} onOpen={(i) => openGrep(results.data, i)} />;
  else if (results?.kind === "verify" && panel === "results")
    evidence = (
      <VerifyEvidence data={results.data} ms={results.ms} docsById={docsById} activeIndex={activeIndex} onOpen={(i) => openVerify(results.data, i)} />
    );
  else evidence = (
      <LibraryBrowse
        name={libName}
        docs={docs}
        activeDoc={target?.documentId ?? null}
        recentReads={libReads}
        onOpen={(d, page) => openDoc(d, page)}
        onHealth={openHealth}
      />
    );

  return (
    <div className="desk">
      <div className="drag-region" data-tauri-drag-region />
      <div className="content">
        <section className="evidence" aria-label="Evidence" aria-busy={busy}>
          {results && panel === "browse" && (
            <button className="link" style={{ alignSelf: "flex-start", fontSize: 12 }} onClick={() => setPanel("results")}>
              ← Back to results
            </button>
          )}
          {evidence}
          {results && panel === "results" && (
            <button
              className="text-btn"
              style={{ alignSelf: "flex-start", marginTop: -6 }}
              onClick={() => {
                setResults(null);
                setPanel("browse");
              }}
            >
              Clear results · browse {libName}
            </button>
          )}
        </section>
        {firstRun ? (
          <div className="drop-stage">
            <div className={`drop-sheet ${dragging ? "over" : ""}`}>
              <div className="file-stack" aria-hidden="true">
                {[
                  { left: 0, top: 18, rot: -8 },
                  { left: 70, top: 10, rot: 6 },
                  { left: 34, top: 0, rot: -1 },
                ].map((f, i) => (
                  <div key={i} className="ghost-file" style={{ left: f.left, top: f.top, transform: `rotate(${f.rot}deg)` }}>
                    <Icon name="file-text" size={22} />
                    <span>
                      <span className="ghost-line" />
                      <span className="ghost-line" style={{ width: "80%" }} />
                      <span className="ghost-line" style={{ width: "60%" }} />
                    </span>
                  </div>
                ))}
                {dragging && <span className="count-badge">{dragging}</span>}
              </div>
              <h2 className="drop-title">{dragging ? "Drop to link and index" : "Drop files here to link and index"}</h2>
              <p className="empty-lede" style={{ maxWidth: 440 }}>
                PDFs with a text layer, Markdown and plain text. They’re indexed in place on this computer and never
                copied.
              </p>
              <div style={{ display: "flex", gap: 8 }}>
                <button className="btn btn-dark" onClick={() => pickFiles(false)}>
                  <Icon name="file-plus" size={14} /> Choose files
                </button>
                <button className="btn btn-light" onClick={() => pickFiles(true)}>
                  <Icon name="folder-plus" size={14} /> Link a folder
                </button>
              </div>
              {status && !status.pdf_support && <span className="warn">PDF support is unavailable: the PDFium library was not found.</span>}
            </div>
          </div>
        ) : (
          <Reader
            target={target}
            doc={readerDoc}
            terms={terms}
            marks={marks}
            head={head}
            alsoIn={alsoIn}
            ocrStatus={ocr}
            ocrEvent={ocrEvent}
            dim={noResults}
            onNavigate={setTarget}
            onPageSeen={(id, page) =>
              setReads((r) => {
                if (r[0]?.id === id && r[0]?.page === page) return r;
                const next = [{ id, page }, ...r.filter((x) => x.id !== id)].slice(0, 8);
                save(READS_KEY, next);
                return next;
              })
            }
            onCopy={copy}
            onRunOcr={(id) => {
              setOcrEvent({ phase: "reading", pages_done: 0, pages_remaining: docsById.get(id)?.pages_without_text ?? 0, percent: null, error: null });
              api.ocrNow(id);
              api.ocrStatus().then(setOcr).catch(() => {});
            }}
            onStopOcr={() => api.stopOcr()}
            onError={setError}
            idle={
              <FrontPage
                library={libName}
                docs={docs}
                recentReads={libReads}
                recentSearches={recent}
                onOpen={(d, page) => openDoc(d, page)}
                onAsk={(q) => {
                  setQuery(q);
                  requestAnimationFrame(() => input.current?.focus());
                }}
              />
            }
            idleNotes={
              <DeskNotes
                notes={deskNotes({
                  docs,
                  recentReads: libReads,
                  emb,
                  agentsOk,
                  update: updateVersion,
                  onOpen: (d, page) => openDoc(d, page),
                  onMeaning: () => setPop("meaning"),
                  onHealth: openHealth,
                  onConnect: () => setPop("connect"),
                  onUpdate: () => setPop("settings"),
                })}
              />
            }
          />
        )}
      </div>

      {palette && <div className="scrim" onClick={() => setPalette(false)} />}

      <LeftCapsule library={library} open={pop === "library"} onToggle={() => setPop((p) => (p === "library" ? null : "library"))} onAdd={() => pickFiles(false)}
        onHome={() => {
          setPop(null);
          setResults(null);
          setTarget(null);
          setPanel("browse");
        }}
      />
      <RightCapsule
        emb={emb}
        embEvent={embEvent}
        agentsOk={agentsOk}
        open={pop === "meaning" || pop === "connect" ? pop : null}
        onMeaning={() => setPop((p) => (p === "meaning" ? null : "meaning"))}
        onConnect={() => setPop((p) => (p === "connect" ? null : "connect"))}
        onSettings={() => setPop("settings")}
      />

      {toast && (sync.running || sync.failures.length > 0 || sync.summary) && (
        <IndexingToast
          sync={sync}
          onRetry={() => {
            setSync((s) => ({ ...s, failures: [] }));
            api.resync();
          }}
          onDismiss={() => {
            setSync((s) => ({ ...s, failures: [], summary: null }));
            if (!sync.running) setToast(false);
          }}
        />
      )}

      {pop && pop !== "settings" && <div style={{ position: "absolute", inset: 0, zIndex: 39 }} onMouseDown={() => setPop(null)} aria-hidden="true" />}

      <CommandBar
        value={query}
        onChange={setQuery}
        onSubmit={() => run()}
        disabled={firstRun}
        scopeLabel={scopeLabel}
        scopeOff={firstRun}
        onScope={() => setPop((p) => (p === "scope" ? null : "scope"))}
        ignoreCase={ignoreCase}
        onIgnoreCase={setIgnoreCase}
        palette={paletteItems}
        paletteOpen={palette}
        onPaletteClose={() => setPalette(false)}
        inputRef={input}
      />

      {pop === "library" && (
        <LibraryMenu
          libraries={libraries}
          currentId={libId}
          sources={sources}
          docs={docs}
          syncing={sync.running}
          onSwitch={(id) => {
            setLibId(id);
            setPop(null);
          }}
          onCreate={createLibrary}
          onRename={renameLibrary}
          onDelete={deleteLibrary}
          onUnlink={unlink}
          onRescan={() => api.resync()}
          onAddFiles={() => pickFiles(false)}
          onAddFolder={() => pickFiles(true)}
          onHealth={openHealth}
          onClose={() => setPop(null)}
        />
      )}
      {pop === "meaning" && (
        <MeaningPopover status={emb} event={embEvent} docsById={docsById} onStart={toggleMeaning} onStop={() => api.stopEmbedding()} onSettings={() => setPop("settings")} onClose={() => setPop(null)} />
      )}
      {pop === "connect" && <ConnectPopover onCopy={copy} onClose={() => setPop(null)} />}
      {pop === "scope" && (
        <ScopePicker
          library={libName}
          docs={docs}
          scopeDoc={scopeDoc}
          onPick={(id) => {
            setScopeDoc(id);
            setPop(null);
            input.current?.focus();
          }}
          onClose={() => setPop(null)}
        />
      )}
      {pop === "settings" && (
        <SettingsSheet
          onCopy={copy}
          onModelChanged={refreshModels}
          onError={setError}
          onClose={() => setPop(null)}
        />
      )}

      {error && (
        <div className="error-banner" role="alert">
          <span style={{ color: "var(--miss)" }}>
            <Icon name="alert-circle" />
          </span>
          <span className="selectable" style={{ flex: 1 }}>
            {error}
          </span>
          <button className="icon-btn" onClick={() => setError(null)} aria-label="Dismiss error">
            <Icon name="x" size={14} />
          </button>
        </div>
      )}
      {notice && !error && (
        <div className="error-banner" role="status" style={{ boxShadow: "var(--shadow-pop)" }}>
          <span className="ok-text">
            <Icon name="check" />
          </span>
          {notice}
        </div>
      )}
      {dragging && !firstRun && (
        <div className="drag-overlay">
          <div className="drag-card glass-pop">
            <Icon name="download" size={22} />
            Drop to link {plural(dragging, "item")} into {libName}
          </div>
        </div>
      )}
    </div>
  );
}
