// The reading desk: the document sheet (rendered PDF page or extracted text)
// with the cited span marked, the citation lens, margin notes and the page
// rail with its outline peek.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  api,
  type Citation,
  type DocumentInfo,
  type MatchChannel,
  type OcrEvent,
  type OcrStatus,
  type OutlineEntry,
  type OutlineResponse,
  type PageInfo,
  type ReadResponse,
} from "../api";
import { channelBadge, clamp, docTitle, fileName, num, plural } from "../format";
import { Highlighted, byteToIndex, type SpanKind } from "../highlight";
import { Icon } from "../icons";
import { PdfPage, type BoxRect } from "../PdfPage";
import { needsOcr } from "./Evidence";
import { VirtualList } from "./VirtualList";

export type ReaderSpan = {
  start: number;
  end: number;
  ref: string;
  tone: SpanKind;
  channels?: MatchChannel[];
};

export type ReaderTarget = {
  documentId: number;
  /** PDF page to show (defaults to the span's page). */
  page: number | null;
  span: ReaderSpan | null;
  /** Text documents without a span: where to start reading. */
  textStart?: number;
};

/** A position along the document for the rail: a page (PDF) or a byte offset. */
export type RailMark = { page: number | null; byte: number; cls: string };

export type NoteHead = { label: string; stepper?: { prev: (() => void) | null; next: (() => void) | null } };

// Per-document data that rarely changes; cleared after a sync.
const pagesCache = new Map<number, Promise<PageInfo[]>>();
const outlineCache = new Map<number, Promise<OutlineResponse>>();

export function clearReaderCache() {
  pagesCache.clear();
  outlineCache.clear();
}

function cached<T>(map: Map<number, Promise<T>>, id: number, load: () => Promise<T>): Promise<T> {
  let p = map.get(id);
  if (!p) {
    p = load();
    p.catch(() => map.delete(id));
    map.set(id, p);
  }
  return p;
}

/** Zoom steps for the buttons and keys; pinch zoom moves freely in between. */
const ZOOM_STEPS = [0.5, 0.67, 0.8, 1, 1.25, 1.5, 1.75, 2, 2.5, 3];
const ZOOM_MIN = ZOOM_STEPS[0];
const ZOOM_MAX = ZOOM_STEPS[ZOOM_STEPS.length - 1];
const ZOOM_KEY = "agentshelf.zoom";

function storedZoom(): number {
  const z = Number(localStorage.getItem(ZOOM_KEY));
  return z >= ZOOM_MIN && z <= ZOOM_MAX ? z : 1;
}

function stepZoom(z: number, dir: 1 | -1): number {
  const next = dir > 0 ? ZOOM_STEPS.find((s) => s > z + 0.01) : [...ZOOM_STEPS].reverse().find((s) => s < z - 0.01);
  return next ?? z;
}

export function Reader({
  target,
  doc,
  terms,
  marks,
  head,
  alsoIn,
  ocrStatus,
  ocrEvent,
  dim,
  onNavigate,
  onCopy,
  onRunOcr,
  onStopOcr,
  onError,
  onPageSeen,
  idle,
  idleNotes,
}: {
  /** The front page and desk notes shown when nothing is open. */
  idle?: React.ReactNode;
  idleNotes?: React.ReactNode;
  target: ReaderTarget | null;
  doc: DocumentInfo | null;
  terms: string[];
  marks: RailMark[];
  head: NoteHead | null;
  alsoIn: { label: string; open: () => void }[];
  ocrStatus: OcrStatus | null;
  ocrEvent: OcrEvent | null;
  dim: boolean;
  onNavigate: (t: ReaderTarget) => void;
  onCopy: (text: string, what: string) => void;
  onRunOcr: (documentId: number) => void;
  onStopOcr: () => void;
  onError: (message: string) => void;
  /** The page on screen while scrolling a PDF (for "Continue reading"). */
  onPageSeen?: (documentId: number, page: number) => void;
}) {
  const [pages, setPages] = useState<PageInfo[]>([]);
  const [outline, setOutline] = useState<OutlineEntry[]>([]);
  const [cite, setCite] = useState<Citation | null>(null);
  const [text, setText] = useState<ReadResponse | null>(null);
  const [prefView, setPrefView] = useState<"page" | "text">("page");
  const [pdfError, setPdfError] = useState<string | null>(null);
  const pdfFailed = pdfError != null;
  const [rects, setRects] = useState<BoxRect[]>([]);
  const [lens, setLens] = useState<{ top: number; left: number } | null>(null);
  // 1 = the page fits the reader's width; the Text view scales its type.
  const [zoom, setZoomState] = useState(storedZoom);
  const setZoom = (z: number) => {
    const v = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, Math.round(z * 100) / 100));
    setZoomState(v);
    localStorage.setItem(ZOOM_KEY, String(v));
  };
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;
  const zoomBox = useRef<HTMLDivElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const pdfBox = useRef<HTMLDivElement>(null);
  // Continuous reading: every page of a PDF is a frame sized from its page
  // dimensions, and only frames near the screen draw their page. `page` stays
  // the anchor (what was opened or cited); `shown` follows the scroll.
  const stackRef = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState<Set<number>>(() => new Set());
  const [shown, setShown] = useState<number | null>(null);

  const docId = target?.documentId ?? null;
  const kind = doc?.kind ?? text?.document.kind ?? cite?.document.kind;
  const isPdf = kind === "pdf";
  // Documents with pages: PDFs (drawn) and presentations (one slide per page, read as text).
  const isPaged = isPdf || kind === "presentation";
  const pageWord = kind === "presentation" ? "slide" : "p.";

  // Pages and outline of the document.
  useEffect(() => {
    setPages([]);
    setOutline([]);
    setPdfError(null);
    if (docId == null) return;
    let live = true;
    cached(pagesCache, docId, () => api.pages(docId))
      .then((p) => live && setPages(p))
      .catch(() => {});
    cached(outlineCache, docId, () => api.outline(docId))
      .then((o) => live && setOutline(o.sections))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [docId]);

  // Provenance of the span.
  useEffect(() => {
    setCite(null);
    if (!target?.span) return;
    let live = true;
    api
      .citation(target.documentId, target.span.start, target.span.end)
      .then((c) => live && setCite(c))
      .catch((e) => onError(String(e)));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target?.documentId, target?.span?.start, target?.span?.end]);

  const page = target ? (target.page ?? cite?.pages[0]?.page_no ?? (target.span ? null : isPaged ? 1 : null)) : null;
  const pageInfo = page != null ? (pages.find((p) => p.page_no === page) ?? cite?.pages.find((p) => p.page_no === page) ?? null) : null;

  // The text shown: the whole page (PDF), or the span with context (text).
  useEffect(() => {
    setText(null);
    if (!target) return;
    if (target.span && target.page == null && isPaged && cite == null) return; // wait for the page
    let live = true;
    const req =
      isPaged && page != null
        ? api.read({ by: "pages", document_id: target.documentId, first: page, last: page }, 0, 60000)
        : target.span
          ? api.read(
              { by: "bytes", document_id: target.documentId, start: Math.max(0, target.span.start - 2500), end: target.span.end + 2500 },
              0,
              60000,
            )
          : api.read({ by: "bytes", document_id: target.documentId, start: target.textStart ?? 0, end: null }, 0, 30000);
    req.then((r) => live && setText(r)).catch((e) => onError(String(e)));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target, page, isPaged, cite == null]);


  const scan = pageInfo != null && needsOcr(pageInfo);
  const canRender = isPdf && page != null && !pdfFailed;
  // OCR'd pages read better as text; scans can only be seen as the page.
  const view: "page" | "text" = !canRender ? "text" : scan ? "page" : pageInfo?.ocr && prefView === "page" ? "text" : prefView;
  const stack = view === "page" && isPdf && pages.length > 0 && !pdfFailed;

  function frameOf(p: number): HTMLElement | null {
    return stackRef.current?.querySelector<HTMLElement>(`[data-page="${p}"]`) ?? null;
  }
  function scrollToPage(p: number, behavior: ScrollBehavior = "auto") {
    const sc = scroller.current;
    const f = frameOf(p);
    if (!sc || !f) return;
    const head = sheet.current?.querySelector<HTMLElement>(".running-head")?.offsetHeight ?? 0;
    sc.scrollTo({ top: sc.scrollTop + f.getBoundingClientRect().top - sc.getBoundingClientRect().top - head - 12, behavior });
    setShown(p);
  }

  // Opening a document, a page or a citation: show its page (a cited span then
  // scrolls to the span itself). Outside the page stack, start at the top.
  useLayoutEffect(() => {
    if (stack && page != null) scrollToPage(page);
    else if (!target?.span) scroller.current?.scrollTo({ top: 0 });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target?.documentId, page, target?.span, stack, pages.length]);

  // Frames near the screen (1.5 screens either way) draw their page.
  useEffect(() => {
    const root = scroller.current;
    const box = stackRef.current;
    if (!stack || !root || !box) return;
    const io = new IntersectionObserver(
      (entries) =>
        setNear((old) => {
          const next = new Set(old);
          for (const e of entries) {
            const n = Number((e.target as HTMLElement).dataset.page);
            if (e.isIntersecting) next.add(n);
            else next.delete(n);
          }
          return next;
        }),
      { root, rootMargin: "150% 0px" },
    );
    box.querySelectorAll("[data-page]").forEach((el) => io.observe(el));
    return () => {
      io.disconnect();
      setNear(new Set());
    };
  }, [stack, docId, pages]);

  // The page on screen: the frame under a line a third of the way down.
  useEffect(() => {
    const sc = scroller.current;
    if (!stack || !sc) return;
    let raf = 0;
    const onScroll = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        const probe = sc.getBoundingClientRect().top + sc.clientHeight * 0.35;
        for (const n of near) {
          const r = frameOf(n)?.getBoundingClientRect();
          if (r && r.top <= probe && r.bottom >= probe) {
            setShown(n);
            break;
          }
        }
      });
    };
    sc.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      sc.removeEventListener("scroll", onScroll);
      cancelAnimationFrame(raf);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stack, near]);

  // Remember the page being read once scrolling settles.
  useEffect(() => {
    if (!stack || shown == null || docId == null) return;
    const t = setTimeout(() => onPageSeen?.(docId, shown), 600);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stack, shown, docId]);

  // The span within the text shown, as UTF-16 indices.
  const localSpans = useMemo<[number, number][]>(() => {
    if (!text || !target?.span) return [];
    const { start, end } = target.span;
    if (end <= text.byte_start || start >= text.byte_end) return [];
    return [
      [
        byteToIndex(text.text, Math.max(0, start - text.byte_start)),
        byteToIndex(text.text, Math.min(text.byte_end, end) - text.byte_start),
      ],
    ];
  }, [text, target?.span]);

  // Scroll the span into view and place the lens under it.
  useLayoutEffect(() => {
    setLens(null);
    const root = sheet.current;
    if (!root || !target?.span) return;
    let anchor: { top: number; bottom: number; left: number } | null = null;
    if (view === "text") {
      const mark = root.querySelector<HTMLElement>("[data-cited]");
      if (mark) {
        const r = mark.getBoundingClientRect();
        const s = root.getBoundingClientRect();
        anchor = { top: r.top - s.top, bottom: r.bottom - s.top, left: r.left - s.left };
      }
    } else if (rects.length > 0 && pdfBox.current) {
      const w = pdfBox.current;
      const s = root.getBoundingClientRect();
      const b = w.getBoundingClientRect();
      const r = rects[0];
      anchor = {
        top: b.top - s.top + (r.top / 100) * b.height,
        bottom: b.top - s.top + ((r.top + r.height) / 100) * b.height,
        left: b.left - s.left + (r.left / 100) * b.width,
      };
    }
    if (!anchor) return;
    // Under the span, or above it when the span is tall (a whole chunk).
    const tall = anchor.bottom - anchor.top > 220;
    setLens({ top: tall ? Math.max(8, anchor.top - 48) : anchor.bottom + 8, left: clamp(anchor.left, 24, root.clientWidth - 380) });
    const sc = scroller.current;
    if (sc) sc.scrollTo({ top: Math.max(0, anchor.top - sc.clientHeight / 3), behavior: "smooth" });
    // Zoomed past the reader's width: bring the span's left edge into view too.
    const zb = zoomBox.current;
    if (zb && view === "page" && rects.length > 0 && pdfBox.current) {
      const left = (rects[0].left / 100) * pdfBox.current.offsetWidth;
      zb.scrollTo({ left: Math.max(0, left - zb.clientWidth / 6), behavior: "smooth" });
    }
  }, [text, view, rects, target?.span, zoom]);

  // Zoomed in: drag the page to move around it (both directions).
  const pan = useRef<{ x: number; y: number; left: number; top: number } | null>(null);
  const [panning, setPanning] = useState(false);
  function startPan(e: React.PointerEvent<HTMLDivElement>) {
    const zb = zoomBox.current;
    const sc = scroller.current;
    if (zoom <= 1 || e.button !== 0 || !zb || !sc || (e.target as HTMLElement).closest("button, a, input")) return;
    pan.current = { x: e.clientX, y: e.clientY, left: zb.scrollLeft, top: sc.scrollTop };
    e.currentTarget.setPointerCapture(e.pointerId);
    setPanning(true);
  }
  function movePan(e: React.PointerEvent<HTMLDivElement>) {
    const p = pan.current;
    if (!p) return;
    zoomBox.current?.scrollTo({ left: p.left - (e.clientX - p.x) });
    scroller.current?.scrollTo({ top: p.top - (e.clientY - p.y) });
  }
  function endPan() {
    pan.current = null;
    setPanning(false);
  }

  // ⌘/Ctrl with + / − / 0, and pinch (or Ctrl + scroll wheel) over the sheet.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
      if (e.key === "=" || e.key === "+") setZoom(stepZoom(zoomRef.current, 1));
      else if (e.key === "-" || e.key === "_") setZoom(stepZoom(zoomRef.current, -1));
      else if (e.key === "0") setZoom(1);
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey) return; // trackpad pinches arrive as ctrl + wheel
      e.preventDefault();
      setZoom(zoomRef.current * Math.exp(-e.deltaY * 0.01));
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [docId]);

  if (!target || !doc) {
    return (
      <div className="desk-reading">
        <div className="sheet-scroll">
          {idle ?? (
            <div className="sheet">
              <div className="sheet-empty">
                <Icon name="book-open" size={22} />
                <span>Search, or open a document, to read it here with the evidence marked.</span>
              </div>
            </div>
          )}
        </div>
        {idleNotes ?? <div />}
        <div />
      </div>
    );
  }

  const title = docTitle(doc);
  const pageCount = doc.page_count ?? pages.length;
  const sectionPath = cite?.section_path ?? [];
  const spanText = text && localSpans[0] ? text.text.slice(localSpans[0][0], localSpans[0][1]) : "";
  const pageLabelText = page != null ? `${pageWord} ${page}` : "";
  const citationText = target.span
    ? `“${spanText.trim().replace(/\s+/g, " ")}” (${title}${pageLabelText ? `, ${pageLabelText}` : ""}) ${target.span.ref}`
    : "";
  const tone = target.span?.tone === "verified" ? "verified" : "cited";

  /** Show page `p`: scroll to it in the page stack, else open it. */
  function goPage(p: number) {
    if (!target) return;
    if (stack) return scrollToPage(clamp(p, 1, Math.max(1, pageCount)), "smooth");
    onNavigate({ documentId: target.documentId, page: clamp(p, 1, Math.max(1, pageCount)), span: target.span && p === (cite?.pages[0]?.page_no ?? -1) ? target.span : null });
  }

  const current = stack ? (shown ?? page) : page;
  function showText() {
    // The Text view shows one page: the one being read.
    if (stack && target && shown != null && shown !== page) onNavigate({ documentId: target.documentId, page: shown, span: null });
    setPrefView("text");
  }

  return (
    <div className="desk-reading">
      <div className="sheet-scroll" ref={scroller}>
        <article className={`sheet ${dim ? "dim" : ""}`} ref={sheet} aria-label={`${title}${pageLabelText ? `, ${pageLabelText}` : ""}`}>
          <div className="running-head">
            <span className="doc" title={doc.path}>
              {title}
            </span>
            {canRender && !scan && (
              <span className="seg" role="group" aria-label="View">
                <button className={view === "page" ? "on" : ""} onClick={() => setPrefView("page")} aria-pressed={view === "page"}>
                  Page
                </button>
                <button className={view === "text" ? "on" : ""} onClick={showText} aria-pressed={view === "text"}>
                  Text
                </button>
              </span>
            )}
            <span className="zoom-ctl" role="group" aria-label="Zoom">
              <button className="icon-btn" onClick={() => setZoom(stepZoom(zoom, -1))} disabled={zoom <= ZOOM_MIN} aria-label="Zoom out" title="Zoom out">
                −
              </button>
              <button
                className="zoom-level tnum"
                onClick={() => setZoom(1)}
                title={view === "page" ? "Fit width" : "Actual size"}
                aria-label={`Zoom ${Math.round(zoom * 100)}%; reset`}
              >
                {Math.round(zoom * 100)}%
              </button>
              <button className="icon-btn" onClick={() => setZoom(stepZoom(zoom, 1))} disabled={zoom >= ZOOM_MAX} aria-label="Zoom in" title="Zoom in">
                +
              </button>
            </span>
            {isPaged && page != null ? (
              <span className="pg" style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
                <button className="icon-btn" onClick={() => goPage((current ?? 1) - 1)} disabled={(current ?? 1) <= 1} aria-label="Previous page">
                  <Icon name="chevron-left" size={14} />
                </button>
                <span className="tnum">
                  {current} / {num(pageCount)}
                </span>
                <button className="icon-btn" onClick={() => goPage((current ?? 1) + 1)} disabled={(current ?? 1) >= pageCount} aria-label="Next page">
                  <Icon name="chevron-right" size={14} />
                </button>
              </span>
            ) : (
              <span className="pg">{fileName(doc.path)}</span>
            )}
          </div>

          {pdfError && isPdf && (
            <div className="note-box" role="status" style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
              <Icon name="alert-circle" size={14} />
              <span style={{ flex: 1 }}>
                The page image couldn’t be shown ({pdfError}), so this is the document’s extracted text.
              </span>
              <button className="small-chip" onClick={() => setPdfError(null)}>
                <Icon name="refresh-cw" size={12} /> Try again
              </button>
            </div>
          )}

          {sectionPath.length > 0 && view === "text" && (
            <div>
              <h2 className="sheet-title">{sectionPath[sectionPath.length - 1]}</h2>
              {sectionPath.length > 1 && <p className="sheet-sub">{sectionPath.slice(0, -1).join(" · ")}</p>}
            </div>
          )}

          {view === "page" && page != null ? (
            <div
              className={`pdf-zoom ${zoom > 1 ? (panning ? "panning" : "pannable") : ""}`}
              ref={zoomBox}
              onPointerDown={startPan}
              onPointerMove={movePan}
              onPointerUp={endPan}
              onPointerCancel={endPan}
            >
            {stack ? (
              <div ref={stackRef} className="pdf-stack" style={{ width: `${zoom * 100}%`, margin: zoom < 1 ? "0 auto" : undefined }}>
                {pages.map((p) => {
                  const anchor = p.page_no === page;
                  const draw = anchor || near.has(p.page_no);
                  return (
                    <div
                      key={p.page_no}
                      data-page={p.page_no}
                      ref={anchor ? pdfBox : undefined}
                      className="pdf-frame"
                      style={{ aspectRatio: p.width && p.height ? `${p.width} / ${p.height}` : "1 / 1.294" }}
                    >
                      {draw && (
                        <PdfPage
                          documentId={target.documentId}
                          page={p.page_no}
                          boxes={cite && target.span ? cite.boxes : undefined}
                          tone={tone}
                          onRendered={anchor ? setRects : undefined}
                          onError={(m) => setPdfError(m)}
                        />
                      )}
                      {draw && needsOcr(p) && (
                        <ScanCard doc={doc} status={ocrStatus} event={ocrEvent} onRun={() => onRunOcr(doc.id)} onStop={onStopOcr} />
                      )}
                    </div>
                  );
                })}
              </div>
            ) : (
            <div ref={pdfBox} style={{ position: "relative", width: `${zoom * 100}%`, margin: zoom < 1 ? "0 auto" : undefined }}>
              <PdfPage
                documentId={target.documentId}
                page={page}
                boxes={cite && target.span && cite.pages.some((p) => p.page_no === page) ? cite.boxes : undefined}
                tone={tone}
                onRendered={setRects}
                onError={(m) => setPdfError(m)}
              />
              {scan && (
                <ScanCard
                  doc={doc}
                  status={ocrStatus}
                  event={ocrEvent}
                  onRun={() => onRunOcr(doc.id)}
                  onStop={onStopOcr}
                />
              )}
            </div>
            )}
            </div>
          ) : text ? (
            <p className="sheet-text" style={zoom !== 1 ? { fontSize: `${17 * zoom}px` } : undefined}>
              {scan ? (
                <span className="muted">This page has no text layer.</span>
              ) : text.text.trim() === "" ? (
                <span className="muted">This {kind === "presentation" ? "slide" : "page"} has no text.</span>
              ) : (
                <Highlighted text={text.text} spans={localSpans} terms={terms} spanKind={target.span?.tone ?? "cited"} />
              )}
            </p>
          ) : (
            <div className="sheet-empty">Loading…</div>
          )}

          {!isPaged && text && (text.byte_start > 0 || text.next) && (
            <div className="sheet-actions">
              {text.byte_start > 0 && (
                <button
                  className="btn btn-light btn-sm"
                  onClick={() => onNavigate({ documentId: target.documentId, page: null, span: null, textStart: Math.max(0, text.byte_start - 30000) })}
                >
                  Earlier text
                </button>
              )}
              {text.next && (
                <button
                  className="btn btn-light btn-sm"
                  onClick={() => onNavigate({ documentId: target.documentId, page: null, span: null, textStart: text.byte_end })}
                >
                  Continue <Icon name="arrow-right" size={13} />
                </button>
              )}
            </div>
          )}

          {target.span && lens && spanText && (
            <div className="lens" style={{ top: lens.top, left: lens.left }} role="toolbar" aria-label="Citation">
              <button className="primary" onClick={() => onCopy(citationText, "Citation copied")}>
                <Icon name="copy" size={14} /> Copy citation
              </button>
              <button onClick={() => onCopy(spanText, "Passage copied")}>
                <Icon name="file-text" size={14} /> Copy text
              </button>
              {view === "page" && (
                <button onClick={showText}>
                  <Icon name="maximize-2" size={14} /> Read as text
                </button>
              )}
            </div>
          )}
        </article>
      </div>

      <MarginNotes
        target={target}
        head={head}
        cite={cite}
        pageInfo={pageInfo}
        alsoIn={alsoIn}
        onCopy={onCopy}
      />

      <PageRail
        isPdf={isPaged}
        extent={isPaged ? Math.max(1, pageCount) : Math.max(1, doc.text_bytes ?? text?.document.text_bytes ?? 1)}
        current={isPaged ? current : (target.span?.start ?? text?.byte_start ?? 0)}
        currentEnd={isPaged ? current : (target.span?.end ?? text?.byte_end ?? 0)}
        marks={marks}
        scans={pages.filter(needsOcr).map((p) => p.page_no)}
        outline={outline}
        onJump={(pos) =>
          stack
            ? scrollToPage(pos, "smooth")
            : isPaged
              ? onNavigate({ documentId: target.documentId, page: pos, span: null })
              : onNavigate({ documentId: target.documentId, page: null, span: null, textStart: pos })
        }
        onSection={(s) =>
          stack && s.page_start != null
            ? scrollToPage(s.page_start, "smooth")
            : isPaged && s.page_start != null
              ? onNavigate({ documentId: target.documentId, page: s.page_start, span: null })
            : onNavigate({ documentId: target.documentId, page: null, span: null, textStart: s.byte_start })
        }
        onStart={() => onNavigate({ documentId: target.documentId, page: isPaged ? 1 : null, span: null, textStart: 0 })}
      />
    </div>
  );
}

// ---------------------------------------------------------------- scanned page card

function ScanCard({
  doc,
  status,
  event,
  onRun,
  onStop,
}: {
  doc: DocumentInfo;
  status: OcrStatus | null;
  event: OcrEvent | null;
  onRun: () => void;
  onStop: () => void;
}) {
  const n = doc.pages_without_text ?? 0;
  const running = status?.running || event?.phase === "downloading" || event?.phase === "reading";
  return (
    <div className="scan-card glass-pop">
      <div style={{ display: "flex", gap: 12, alignItems: "flex-start" }}>
        <span className="warn-icon">
          <Icon name="eye-off" size={17} />
        </span>
        <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
          <span style={{ fontSize: 17, fontWeight: 600, letterSpacing: "-0.01em" }}>This page is a picture of text</span>
          <span className="body2">
            It has no text layer, so search, grep and agents can’t see it.
            {n > 1 ? ` ${plural(n, "page")} in this document are like this.` : ""}
          </span>
        </div>
      </div>
      {!status ? null : !status.runtime_found ? (
        <span className="body2">The model runtime (llama.cpp) wasn’t found, so OCR is unavailable.</span>
      ) : running ? (
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <div className="meter wide cobalt">
            <span
              style={{
                width: `${
                  event?.phase === "downloading"
                    ? (event.percent ?? 0)
                    : event && event.pages_done + event.pages_remaining > 0
                      ? (event.pages_done / (event.pages_done + event.pages_remaining)) * 100
                      : 0
                }%`,
              }}
            />
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <span className="body2 tnum" style={{ flex: 1 }}>
              {event?.phase === "downloading"
                ? `Downloading ${status.model} (${num(status.model_mb)} MB)… ${event.percent ?? 0}%`
                : `Reading pages… ${event ? `${num(event.pages_done)} done, ${num(event.pages_remaining)} to go` : ""}`}
            </span>
            <button className="btn btn-light btn-sm" onClick={onStop}>
              <Icon name="pause" size={12} /> Pause
            </button>
          </div>
        </div>
      ) : (
        <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
          <button className="btn btn-cobalt" onClick={onRun}>
            Read {n > 1 ? plural(n, "page") : "this page"} with OCR
          </button>
          <span className="muted" style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12 }}>
            {!status.downloaded && <Icon name="download" size={13} />}
            {status.model} · {status.downloaded ? "downloaded" : `${(status.model_mb / 1000).toFixed(1)} GB, downloaded once`}
          </span>
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- margin notes

function MarginNotes({
  target,
  head,
  cite,
  pageInfo,
  alsoIn,
  onCopy,
}: {
  target: ReaderTarget;
  head: NoteHead | null;
  cite: Citation | null;
  pageInfo: PageInfo | null;
  alsoIn: { label: string; open: () => void }[];
  onCopy: (text: string, what: string) => void;
}) {
  const span = target.span;
  const tone = span?.tone === "verified" ? "green" : "cobalt";
  const [docPart, spanPart] = span ? splitRef(span.ref) : ["", ""];
  const scan = pageInfo != null && needsOcr(pageInfo);
  return (
    <aside className="margin-notes" aria-label="Citation details">
      {span && (
        <div className={`mnote ${tone}`}>
          <span className="label">{head?.label ?? "Cited"}</span>
          <span className="ref-text">
            <span>{docPart}</span>
            <span className="span">{spanPart}</span>
          </span>
          {span.tone === "verified" ? (
            <span className="badge-dot ok-text">Verified against the source</span>
          ) : span.channels ? (
            <span className={`badge-dot ${span.channels.includes("exact") ? "ok-text" : "body2"}`}>{channelBadge(span.channels)}</span>
          ) : null}
          {cite && cite.section_path.length > 0 && <span className="section-path">{cite.section_path.join(" › ")}</span>}
          <button className="small-chip" onClick={() => onCopy(span.ref, "Reference copied")}>
            <Icon name="copy" size={12} /> Copy reference
          </button>
          {head?.stepper && (
            <div className="stepper">
              <button className="round-btn light" disabled={!head.stepper.prev} onClick={() => head.stepper?.prev?.()} aria-label="Previous match">
                <Icon name="chevron-up" size={14} />
              </button>
              <button className="round-btn light" disabled={!head.stepper.next} onClick={() => head.stepper?.next?.()} aria-label="Next match">
                <Icon name="chevron-down" size={14} />
              </button>
            </div>
          )}
        </div>
      )}
      {(cite?.ocr || pageInfo?.ocr) && (
        <div className="mnote amber">
          <span className="label">Text from OCR</span>
          <span className="section-path">
            This page was a scan; its text was recognized by the OCR model. Check the page image for exact wording.
          </span>
        </div>
      )}
      {scan && (
        <div className="mnote amber">
          <span className="label">No text layer</span>
          <span className="section-path">Shown as scanned. Nothing on this page can be cited yet.</span>
        </div>
      )}
      {alsoIn.length > 0 && (
        <div className="mnote">
          <span className="label">Also in this document</span>
          {alsoIn.map((a, i) => (
            <button key={i} className="also-link" onClick={a.open}>
              {a.label}
            </button>
          ))}
        </div>
      )}
    </aside>
  );
}

function splitRef(ref: string): [string, string] {
  const i = ref.indexOf("#");
  return i < 0 ? [ref, ""] : [ref.slice(0, i), ref.slice(i)];
}

// ---------------------------------------------------------------- page rail + outline peek

function PageRail({
  isPdf,
  extent,
  current,
  currentEnd,
  marks,
  scans,
  outline,
  onJump,
  onSection,
  onStart,
}: {
  isPdf: boolean;
  extent: number;
  current: number | null;
  currentEnd: number | null;
  marks: RailMark[];
  scans: number[];
  outline: OutlineEntry[];
  onJump: (pos: number) => void;
  onSection: (s: OutlineEntry) => void;
  onStart: () => void;
}) {
  const [peek, setPeek] = useState(false);
  const timer = useRef<number | null>(null);
  const frac = (pos: number) => (isPdf ? (extent <= 1 ? 0 : (pos - 1) / (extent - 1)) : pos / extent);
  const thumbTop = current != null ? frac(current) : null;
  const thumbH = isPdf ? Math.max(1 / extent, 0.02) : current != null && currentEnd != null ? Math.max((currentEnd - current) / extent, 0.02) : 0.02;

  function open() {
    if (timer.current) window.clearTimeout(timer.current);
    setPeek(true);
  }
  function close() {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setPeek(false), 250);
  }

  function onClick(e: React.MouseEvent<HTMLDivElement>) {
    const r = e.currentTarget.getBoundingClientRect();
    const f = clamp((e.clientY - r.top) / r.height, 0, 1);
    onJump(isPdf ? Math.round(f * (extent - 1)) + 1 : Math.floor(f * extent));
  }

  return (
    <div className="rail" onMouseEnter={open} onMouseLeave={close}>
      <span className="rail-num">{isPdf ? 1 : "0%"}</span>
      <div className="rail-track" onClick={onClick} role="presentation">
        {marks.map((m, i) => {
          const pos = isPdf && m.page != null ? frac(m.page) : m.byte / extent;
          return <span key={i} className={`rail-mark ${m.cls}`} style={{ top: `calc(${clamp(pos, 0, 1) * 100}% - 1px)` }} />;
        })}
        {isPdf &&
          scans.map((p) => (
            <span key={`s${p}`} className="rail-mark c-term1" style={{ top: `calc(${frac(p) * 100}% - 1px)`, opacity: 0.85 }} />
          ))}
        {thumbTop != null && (
          <span className="rail-thumb" style={{ top: `calc(${clamp(thumbTop, 0, 1) * 100}% - 7px)`, height: `max(14px, ${thumbH * 100}%)` }} />
        )}
      </div>
      <span className="rail-num">{isPdf ? num(extent) : "100%"}</span>
      <button className="icon-btn" aria-label="Outline" aria-expanded={peek} onClick={() => setPeek((p) => !p)} onFocus={open}>
        <Icon name="book-open" size={14} />
      </button>
      {peek && (
        <OutlinePeek
          outline={outline}
          marks={marks}
          current={current}
          isPdf={isPdf}
          onSection={(s) => {
            setPeek(false);
            onSection(s);
          }}
          onStart={() => {
            setPeek(false);
            onStart();
          }}
          onEnter={open}
          onLeave={close}
        />
      )}
    </div>
  );
}

function OutlinePeek({
  outline,
  marks,
  current,
  isPdf,
  onSection,
  onStart,
  onEnter,
  onLeave,
}: {
  outline: OutlineEntry[];
  marks: RailMark[];
  current: number | null;
  isPdf: boolean;
  onSection: (s: OutlineEntry) => void;
  onStart: () => void;
  onEnter: () => void;
  onLeave: () => void;
}) {
  const counts = useMemo(
    () => outline.map((s) => marks.filter((m) => m.byte >= s.byte_start && m.byte < s.byte_end).length),
    [outline, marks],
  );
  // The innermost section containing the current position.
  let cur = -1;
  outline.forEach((s, i) => {
    const inside = isPdf
      ? current != null && s.page_start != null && s.page_start <= current && (s.page_end ?? s.page_start) >= current
      : current != null && s.byte_start <= current && s.byte_end > current;
    if (inside) cur = i;
  });
  return (
    <div className="pop glass-pop" style={{ right: 52, top: 0, width: 360, maxHeight: "min(520px, calc(100% - 140px))", padding: 8 }} onMouseEnter={onEnter} onMouseLeave={onLeave}>
      <div style={{ padding: "10px 12px", display: "flex", flexDirection: "column", gap: 2 }}>
        <span style={{ fontSize: 15, fontWeight: 600 }}>Outline</span>
        <span className="muted tnum" style={{ fontSize: 12 }}>
          {plural(outline.length, "section")}
          {marks.length ? ` · ${plural(marks.length, "match", "matches")}` : ""}
        </span>
      </div>
      {outline.length === 0 ? (
        <span className="muted" style={{ padding: "8px 12px" }}>
          No headings or bookmarks in this document.
        </span>
      ) : (
        <div style={{ height: Math.min(380, outline.length * 34 + 8), display: "flex", flexDirection: "column" }}>
          <VirtualList
            ariaLabel="Sections"
            className=""
            items={outline}
            getKey={(s) => s.id}
            estimate={() => 34}
            render={(s, i) => (
              <button
                className={`menu-row ${i === cur ? "on" : ""}`}
                data-nav
                style={{ paddingLeft: 12 + Math.min(4, s.level - 1) * 14, paddingTop: 7, paddingBottom: 7 }}
                onClick={() => onSection(s)}
              >
                <span
                  style={{
                    flex: 1,
                    minWidth: 0,
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                    fontSize: 13,
                    fontWeight: s.level === 1 || i === cur ? 600 : 400,
                    color: i === cur ? "var(--cobalt)" : s.level === 1 ? "var(--ink)" : "var(--ink-2)",
                  }}
                >
                  {s.title}
                </span>
                <span style={{ display: "flex", gap: 2 }} aria-label={`${counts[i]} matches`}>
                  {[0, 1, 2, 3].map((k) => (
                    <span
                      key={k}
                      style={{ width: 4, height: 10, borderRadius: 1, background: k < Math.min(4, counts[i]) ? "var(--term-2)" : "var(--rule)" }}
                    />
                  ))}
                </span>
                <span className="mono" style={{ width: 32, textAlign: "right", fontSize: 12, color: "var(--ink-3)" }}>
                  {s.page_start ?? ""}
                </span>
              </button>
            )}
          />
        </div>
      )}
      <button className="menu-row" style={{ marginTop: 6, borderTop: "1px solid var(--rule)", borderRadius: 14 }} onClick={onStart}>
        <Icon name="book-open" size={14} />
        <span style={{ fontSize: 13, fontWeight: 500 }}>Read from the beginning</span>
      </button>
    </div>
  );
}
