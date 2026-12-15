// Small formatting and parsing helpers shared by the UI.
import type { DocumentInfo, MatchChannel, MatchKind, SearchMode } from "./api";

export function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export function docTitle(d: { title: string | null; path: string }): string {
  return d.title?.trim() || fileName(d.path);
}

/** Presentations (PowerPoint) number slides, not pages. */
export function isSlides(path: string): boolean {
  return /\.(pptx|pptm|ppsx|ppsm)$/i.test(path);
}

export function pageLabel(start: number | null, end: number | null, slides = false): string {
  if (start == null) return "";
  if (slides) return end != null && end !== start ? `slides ${start}–${end}` : `slide ${start}`;
  return end != null && end !== start ? `pp. ${start}–${end}` : `p. ${start}`;
}

const nf = new Intl.NumberFormat();
export function num(n: number): string {
  return nf.format(n);
}

/** A size for people: "812 KB", "1.4 GB" (decimal units, as Finder and Explorer show). */
export function bytes(n: number): string {
  if (n < 1000) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1000;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v >= 100 ? Math.round(v) : v.toFixed(1)} ${units[i]}`;
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${num(n)} ${n === 1 ? one : many}`;
}

export function kindLabel(kind: DocumentInfo["kind"] | string): string {
  const labels: Record<string, string> = { markdown: "MD", text: "TXT", word: "DOC", spreadsheet: "XLS", presentation: "PPT" };
  return labels[kind] ?? kind.toUpperCase();
}

/** The user's query, split into a mode and the text the engine receives. */
export type ParsedQuery =
  | { mode: "ranked"; text: string }
  | { mode: "exact"; text: string }
  | { mode: "grep"; text: string; ignoreCaseFlag: boolean }
  | { mode: "verify"; text: string };

export type BarMode = ParsedQuery["mode"];

/**
 * A leading symbol picks the mode: `=` exact, `/` grep (an optional closing
 * `/` or `/i` is accepted), a quote mark verifies a quote. Anything else is a
 * ranked search (words, exact codes and meaning, fused).
 */
export function parseQuery(raw: string): ParsedQuery {
  const s = raw.replace(/^\s+/, "");
  if (s.startsWith("=")) return { mode: "exact", text: s.slice(1).trim() };
  if (s.startsWith("/")) {
    let body = s.slice(1);
    let ignoreCaseFlag = false;
    const closing = /\/(i?)\s*$/.exec(body);
    if (closing && body.length > closing[0].length) {
      ignoreCaseFlag = closing[1] === "i";
      body = body.slice(0, closing.index);
    }
    return { mode: "grep", text: body, ignoreCaseFlag };
  }
  const q = /^["“”„«']/.exec(s);
  if (q) {
    const body = s.slice(1).replace(/["“”»']\s*$/, "");
    return { mode: "verify", text: body.trim() };
  }
  return { mode: "ranked", text: s.trim() };
}

/** Rewrite `raw` so it is in `mode`, keeping the user's text. */
export function withMode(raw: string, mode: BarMode): string {
  const p = parseQuery(raw);
  const text = p.text;
  switch (mode) {
    case "ranked":
      return text;
    case "exact":
      return `=${text}`;
    case "grep":
      return `/${text}`;
    case "verify":
      return `“${text}`;
  }
}

export const MODE_LABEL: Record<BarMode, string> = {
  ranked: "Ranked",
  exact: "Exact",
  grep: "Grep",
  verify: "Verify quote",
};

/** The palette shortcut as this platform writes it. */
export const PALETTE_KEY = navigator.userAgent.includes("Mac") ? "⌘K" : "Ctrl+K";

export const MODE_KEY: Record<BarMode, string> = { ranked: "", exact: "=", grep: "/", verify: "“" };

export const MODE_HINT: Record<BarMode, string> = {
  ranked: `Start with a symbol to switch mode · ${PALETTE_KEY} anywhere`,
  exact: "Exact text, such as an error code, an ID or a phrase",
  grep: "Every matching line, as a regular expression",
  verify: "Paste what an agent or a colleague quoted",
};

export function engineMode(mode: BarMode, meaningOnly: boolean): SearchMode {
  if (mode === "exact") return "exact";
  return meaningOnly ? "semantic" : "auto";
}

/** Query words worth highlighting (drops very short words). */
export function queryTerms(query: string): string[] {
  const words = query
    .replace(/["“”«»]/g, " ")
    .split(/\s+/)
    .map((w) => w.replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, ""))
    .filter((w) => w.length >= 3 && !STOP.has(w.toLowerCase()));
  const seen = new Set<string>();
  return words.filter((w) => {
    const k = w.toLowerCase();
    if (seen.has(k)) return false;
    seen.add(k);
    return true;
  });
}

const STOP = new Set(["the", "and", "for", "with", "from", "that", "this", "what", "which", "are", "was", "were", "how", "does"]);

export const CHANNEL_LABEL: Record<MatchChannel, string> = {
  words: "matching words",
  exact: "exact text",
  semantic: "by meaning",
};

/** Token per match channel (amber words, rose exact, green meaning). */
export const CHANNEL_CLASS: Record<MatchChannel, string> = {
  words: "c-term1",
  exact: "c-term2",
  semantic: "c-term3",
};

export const MATCH_KIND_LABEL: Record<MatchKind, string> = {
  exact: "Exact match, character for character",
  normalized: "Matches after normalizing whitespace, hyphenation and quotes",
  case_insensitive: "Matches when letter case is ignored",
};

export function channelBadge(channels: MatchChannel[]): string {
  if (channels.includes("exact")) return "Exact match";
  if (channels.includes("words")) return "Word match";
  if (channels.includes("semantic")) return "Match by meaning";
  return "Match";
}

export function clamp(n: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, n));
}
