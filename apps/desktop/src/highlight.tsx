// Highlighting helpers. Engine offsets are UTF-8 bytes; JS strings are UTF-16.
import type { ReactNode } from "react";

/** UTF-16 index in `text` of the given UTF-8 byte offset. */
export function byteToIndex(text: string, byteOffset: number): number {
  let bytes = 0;
  let i = 0;
  while (i < text.length && bytes < byteOffset) {
    const cp = text.codePointAt(i)!;
    bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    i += cp >= 0x10000 ? 2 : 1;
  }
  return i;
}

function escapeRegex(s: string) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** CSS class for the i-th query term (two alternating highlighter colors). */
export function termClass(i: number): string {
  return i % 2 === 0 ? "mark-term1" : "mark-term2";
}

export type SpanKind = "cited" | "verified" | "grep";

/**
 * Render `text` with marks: `spans` (UTF-16 ranges) get a strong mark of
 * `spanKind`; occurrences of `terms` get their term color.
 */
export function Highlighted({
  text,
  spans = [],
  terms = [],
  spanKind = "cited",
}: {
  text: string;
  spans?: [number, number][];
  terms?: string[];
  spanKind?: SpanKind;
}) {
  const sorted = [...spans].sort((a, b) => a[0] - b[0]);
  const out: ReactNode[] = [];
  let pos = 0;
  sorted.forEach(([s, e], i) => {
    s = Math.max(s, pos);
    if (e <= s) return;
    if (s > pos) out.push(<TermMarks key={`t${i}`} text={text.slice(pos, s)} terms={terms} />);
    out.push(
      <mark key={`s${i}`} className={`mark-${spanKind}`} data-cited={i === 0 || undefined}>
        <TermMarks text={text.slice(s, e)} terms={terms} />
      </mark>,
    );
    pos = e;
  });
  if (pos < text.length) out.push(<TermMarks key="end" text={text.slice(pos)} terms={terms} />);
  return <>{out}</>;
}

/** `text` with each occurrence of a query term in its color. */
function TermMarks({ text, terms }: { text: string; terms: string[] }) {
  if (terms.length === 0 || text.length === 0) return <>{text}</>;
  const re = new RegExp(terms.map(escapeRegex).join("|"), "gi");
  const lower = terms.map((t) => t.toLowerCase());
  const out: ReactNode[] = [];
  let pos = 0;
  let key = 0;
  for (const m of text.matchAll(re)) {
    if (m[0].length === 0) continue;
    if (m.index! > pos) out.push(text.slice(pos, m.index));
    out.push(
      <mark key={key++} className={termClass(Math.max(0, lower.indexOf(m[0].toLowerCase())))}>
        {m[0]}
      </mark>,
    );
    pos = m.index! + m[0].length;
  }
  out.push(text.slice(pos));
  return <>{out}</>;
}

/** Render an engine snippet, where matches are wrapped in « ». */
export function Snippet({ text, terms = [] }: { text: string; terms?: string[] }) {
  const parts = text.split(/«|»/);
  const lower = terms.map((t) => t.toLowerCase());
  return (
    <>
      {parts.map((p, i) => {
        if (i % 2 === 0) return p;
        const idx = lower.findIndex((t) => p.toLowerCase().includes(t));
        return (
          <mark key={i} className={termClass(Math.max(0, idx))}>
            {p}
          </mark>
        );
      })}
    </>
  );
}

/** Plain text of a snippet (markers removed). */
export function snippetText(text: string): string {
  return text.replace(/«|»/g, "");
}
