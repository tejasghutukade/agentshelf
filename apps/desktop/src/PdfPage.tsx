// A rendered PDF page (pdf.js, bundled) with highlight boxes.
//
// The file is read through the `shelfdoc://` protocol (src-tauri/src/docfile.rs) by
// byte ranges, and only linked documents from the catalog are served. Boxes are stored in PDF points
// with the origin at the bottom-left; pdf.js's viewport converts them to
// canvas pixels (handling rotation and crop boxes).
import { useEffect, useMemo, useRef, useState } from "react";
// The legacy build includes polyfills for older WebKit (macOS 13 webviews).
import * as pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import type { PDFDocumentProxy, PageViewport } from "pdfjs-dist/legacy/build/pdf.mjs";
// Our wrapper: pdf.js's worker plus the polyfills older WebKit needs.
import workerUrl from "./pdf-worker.ts?worker&url";
import { api, type PdfBox } from "./api";

pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;

// Assets copied into public/pdfjs by scripts/copy-pdfjs.mjs (no CDN).
const ASSETS = "/pdfjs";

/** A few recently opened documents stay loaded. */
const cache = new Map<number, Promise<PDFDocumentProxy>>();
const CACHE_SIZE = 3;

const CHUNK = 1 << 20;

/**
 * Open a document by byte ranges. The ranges are fetched here, on the main
 * thread, and handed to pdf.js: WebKit does not route requests made inside
 * pdf.js's worker to the app's shelfdoc:// scheme handler, so letting the worker
 * fetch the URL itself fails in the macOS webview.
 */
async function openRanged(documentId: number): Promise<PDFDocumentProxy> {
  const url = api.documentUrl(documentId);
  const get = async (begin: number, end: number) => {
    const r = await fetch(url, { headers: { Range: `bytes=${begin}-${end - 1}` } });
    if (!r.ok) throw new Error(`could not read the document (HTTP ${r.status})`);
    return r;
  };
  const first = await get(0, CHUNK);
  const head = new Uint8Array(await first.arrayBuffer());
  const total = Number(first.headers.get("Content-Range")?.split("/")[1] ?? head.length);
  const transport = new pdfjs.PDFDataRangeTransport(total, head);
  transport.requestDataRange = (begin: number, end: number) => {
    get(begin, end)
      .then((r) => r.arrayBuffer())
      .then((buf) => transport.onDataRange(begin, new Uint8Array(buf)))
      .catch(() => transport.abort());
  };
  return pdfjs.getDocument({
    range: transport,
    rangeChunkSize: CHUNK,
    disableAutoFetch: true,
    disableStream: true,
    // Draw glyphs as paths: embedded fonts loaded through FontFace come out
    // blank in the macOS 13 webview.
    disableFontFace: true,
    cMapUrl: `${ASSETS}/cmaps/`,
    cMapPacked: true,
    standardFontDataUrl: `${ASSETS}/standard_fonts/`,
    wasmUrl: `${ASSETS}/wasm/`,
    iccUrl: `${ASSETS}/iccs/`,
  }).promise;
}

function loadDocument(documentId: number): Promise<PDFDocumentProxy> {
  const hit = cache.get(documentId);
  if (hit) {
    cache.delete(documentId);
    cache.set(documentId, hit);
    return hit;
  }
  const p = openRanged(documentId);
  p.catch(() => cache.delete(documentId));
  cache.set(documentId, p);
  while (cache.size > CACHE_SIZE) {
    const oldest = cache.keys().next().value as number;
    cache.get(oldest)?.then((d) => d.loadingTask.destroy()).catch(() => {});
    cache.delete(oldest);
  }
  return p;
}

/** Forget a document (e.g. after it was re-indexed because the file changed). */
export function evictPdf(documentId: number) {
  cache.get(documentId)?.then((d) => d.loadingTask.destroy()).catch(() => {});
  cache.delete(documentId);
}

export type BoxRect = { left: number; top: number; width: number; height: number };

/** Convert stored PDF-point boxes on `page` to CSS percentages of the page. */
export function boxesToRects(boxes: PdfBox[], page: number, viewport: PageViewport): BoxRect[] {
  const out: BoxRect[] = [];
  for (const [p, x0, y0, x1, y1] of boxes) {
    if (p !== page) continue;
    const [ax, ay] = viewport.convertToViewportPoint(x0, y0) as [number, number];
    const [bx, by] = viewport.convertToViewportPoint(x1, y1) as [number, number];
    const left = Math.min(ax, bx);
    const top = Math.min(ay, by);
    out.push({
      left: (left / viewport.width) * 100,
      top: (top / viewport.height) * 100,
      width: (Math.abs(bx - ax) / viewport.width) * 100,
      height: (Math.abs(by - ay) / viewport.height) * 100,
    });
  }
  return out;
}

const NO_BOXES: PdfBox[] = [];

export function PdfPage({
  documentId,
  page,
  boxes = NO_BOXES,
  tone = "cited",
  onRendered,
  onError,
}: {
  documentId: number;
  page: number;
  boxes?: PdfBox[];
  tone?: "cited" | "verified";
  /** Called with the highlight rectangles (percent of the page) once drawn. */
  onRendered?: (rects: BoxRect[]) => void;
  onError?: (message: string) => void;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const [viewport, setViewport] = useState<PageViewport | null>(null);
  const [state, setState] = useState<"loading" | "ready" | "error">("loading");
  const [width, setWidth] = useState(0);
  const shown = useRef<{ doc: number; page: number } | null>(null);
  const callbacks = useRef({ onRendered, onError });
  callbacks.current = { onRendered, onError };

  // Follow the frame's width (column width times zoom), ignoring sub-pixel
  // jitter. While it keeps changing (a pinch, a window drag) the canvas is
  // stretched by CSS, and the page is redrawn sharp once it settles.
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ro = new ResizeObserver(([e]) => {
      const w = Math.round(e.contentRect.width);
      clearTimeout(timer);
      timer = setTimeout(() => setWidth((old) => (Math.abs(old - w) > 2 ? w : old)), 120);
    });
    ro.observe(el);
    return () => {
      clearTimeout(timer);
      ro.disconnect();
    };
  }, []);

  // Draw the page only when the document, the page or the width changes.
  // It is drawn offscreen and copied in one step, so the visible canvas is
  // never blank while a new drawing is in progress.
  useEffect(() => {
    if (width === 0) return;
    let cancelled = false;
    let task: { cancel: () => void } | null = null;
    const samePage = shown.current?.doc === documentId && shown.current?.page === page;
    if (!samePage) setState("loading");
    (async () => {
      try {
        const doc = await loadDocument(documentId);
        if (cancelled) return;
        const p = await doc.getPage(Math.min(Math.max(1, page), doc.numPages));
        if (cancelled) return;
        const base = p.getViewport({ scale: 1 });
        // Sharp on Retina, but no canvas wider than 6000 px (memory at high zoom).
        const dpr = Math.min(window.devicePixelRatio || 1, 2, 6000 / width);
        const vp = p.getViewport({ scale: (width / base.width) * dpr });
        const off = document.createElement("canvas");
        off.width = Math.floor(vp.width);
        off.height = Math.floor(vp.height);
        const render = p.render({ canvas: off, viewport: vp });
        task = render;
        await render.promise;
        const c = canvas.current;
        if (cancelled || !c) return;
        c.width = off.width;
        c.height = off.height;
        c.getContext("2d")?.drawImage(off, 0, 0);
        shown.current = { doc: documentId, page };
        setViewport(vp);
        setState("ready");
      } catch (e) {
        if (cancelled || (e as { name?: string })?.name === "RenderingCancelledException") return;
        setState("error");
        callbacks.current.onError?.(String(e));
      }
    })();
    return () => {
      cancelled = true;
      task?.cancel();
    };
  }, [documentId, page, width]);

  // Highlight rectangles follow the boxes without redrawing the page.
  const boxKey = JSON.stringify(boxes.filter((b) => b[0] === page));
  const rects = useMemo(
    () => (viewport ? boxesToRects(JSON.parse(boxKey) as PdfBox[], page, viewport) : []),
    [boxKey, page, viewport],
  );
  const rectKey = JSON.stringify(rects);
  useEffect(() => {
    if (state === "ready") callbacks.current.onRendered?.(rects);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rectKey, state]);

  return (
    <div className="pdf-wrap" ref={wrap} aria-label={`Page ${page}`}>
      {state === "error" && <div className="pdf-loading">This page could not be rendered. Use the Text view.</div>}
      {state === "loading" && <div className="pdf-loading">Rendering page {page}…</div>}
      <canvas ref={canvas} hidden={state !== "ready"} />
      {state === "ready" &&
        rects.map((r, i) => (
          <div
            key={i}
            className={`pdf-box ${tone === "verified" ? "verified" : ""} ${r.width * r.height > 2500 ? "large" : ""}`}
            style={{ left: `${r.left}%`, top: `${r.top}%`, width: `${r.width}%`, height: `${r.height}%` }}
          />
        ))}
    </div>
  );
}
