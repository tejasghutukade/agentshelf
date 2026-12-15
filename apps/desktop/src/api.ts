// Typed wrappers around the engine's Tauri commands.
import { invoke } from "@tauri-apps/api/core";

export type StorageInfo = {
  path: string;
  sqlite_version: string;
  sqlite_vec_version: string;
  fts5: boolean;
  schema_version: number;
  journal_mode: string;
};
export type Status = { version: string; pdf_support: boolean; storage: StorageInfo };

export type Collection = { id: number; name: string; cloud_allowed: boolean };
export type CollectionSummary = Collection & { documents: number; pages: number; sources: number };

export type DocumentInfo = {
  id: number;
  collection_id: number;
  path: string;
  kind: "text" | "markdown" | "pdf" | "word" | "spreadsheet" | "csv" | "presentation" | "html";
  title: string | null;
  status: "pending" | "indexed" | "error" | "missing";
  error: string | null;
  size_bytes: number;
  page_count: number | null;
  /** Image-only (scanned) pages that need OCR. */
  pages_without_text: number | null;
  blank_pages: number | null;
  chunk_count: number | null;
  text_bytes: number | null;
  indexed_at: string | null;
  /** How the document was read, when it matters (e.g. "Has tracked changes: the accepted text is indexed."). */
  notice: string | null;
};

export type SourceInfo = { id: number; collection_id: number; path: string; kind: "file" | "folder" };

export type SyncItem = {
  path: string;
  outcome: "added" | "updated" | "unchanged" | "missing" | "failed";
  detail: string | null;
};
export type SyncDone = {
  added: number;
  updated: number;
  unchanged: number;
  missing: number;
  failed: number;
  error: string | null;
  /** Documents added or re-indexed by this sync. */
  changed_documents: number[];
};

export type SearchMode = "auto" | "words" | "exact" | "semantic";
export type MatchChannel = "words" | "exact" | "semantic";
export type SearchHit = {
  ref: string;
  document_id: number;
  collection_id: number;
  path: string;
  title: string | null;
  section: string;
  page_start: number | null;
  page_end: number | null;
  byte_start: number;
  byte_end: number;
  snippet: string;
  score: number;
  matched_by: MatchChannel[];
};
export type SearchResponse = { query: string; mode: SearchMode; hits: SearchHit[] };

export type DocBrief = {
  id: number;
  collection_id: number;
  path: string;
  title: string | null;
  kind: string;
  page_count: number | null;
  text_bytes: number;
};

export type OutlineEntry = {
  id: number;
  parent_id: number | null;
  level: number;
  title: string;
  page_start: number | null;
  page_end: number | null;
  byte_start: number;
  byte_end: number;
  ref: string;
};
export type OutlineResponse = { document: DocBrief; sections: OutlineEntry[] };

export type ReadTarget =
  | { by: "ref"; reference: string }
  | { by: "bytes"; document_id: number; start: number; end: number | null }
  | { by: "pages"; document_id: number; first: number; last: number | null }
  | { by: "section"; section_id: number };
export type ReadResponse = {
  ref: string;
  document: DocBrief;
  byte_start: number;
  byte_end: number;
  page_start: number | null;
  page_end: number | null;
  text: string;
  truncated: boolean;
  next: string | null;
};

export type GrepMatch = {
  ref: string;
  document_id: number;
  path: string;
  line_number: number;
  page: number | null;
  line: string;
  before: string[];
  after: string[];
};
export type GrepResponse = { matches: GrepMatch[]; truncated: boolean; documents_searched: number };

export type QuoteLocation = {
  ref: string;
  document_id: number;
  path: string;
  page_start: number | null;
  page_end: number | null;
  byte_start: number;
  byte_end: number;
  text: string;
};
export type MatchKind = "exact" | "normalized" | "case_insensitive";
export type VerifyResponse = {
  found: boolean;
  match_kind: MatchKind | null;
  locations: QuoteLocation[];
  documents_checked: number;
};

export type PageInfo = {
  page_no: number;
  width: number | null;
  height: number | null;
  has_text: boolean;
  /** Image-only page (a scan): needs OCR to be searchable. */
  has_images: boolean;
  /** Text recognized by OCR. */
  ocr: boolean;
  byte_start: number;
  byte_end: number;
};

/** [page, x0, y0, x1, y1] in PDF points, origin bottom-left. */
export type PdfBox = [number, number, number, number, number];
export type Citation = {
  document: DocBrief;
  section_path: string[];
  pages: PageInfo[];
  boxes: PdfBox[];
  ocr: boolean;
};

export type HttpEndpoint = { url: string; port: number; token: string };
export type McpInfo = { http: HttpEndpoint | null; http_error: string | null; stdio_command: string | null };

export type DocumentEmbeddingStats = { document_id: number; total_chunks: number; embedded_chunks: number };
export type EmbeddingStatus = {
  model_id: string;
  model: string;
  model_mb: number;
  downloaded: boolean;
  runtime_found: boolean;
  embedded: number;
  total: number;
  running: boolean;
  documents: DocumentEmbeddingStats[];
};
export type EmbedEvent = {
  phase: "downloading" | "embedding" | "done" | "error";
  done: number;
  remaining: number;
  percent: number | null;
  error: string | null;
};

export type OcrStatus = {
  model: string;
  model_mb: number;
  downloaded: boolean;
  runtime_found: boolean;
  pending_pages: number;
  running: boolean;
};
export type OcrEvent = {
  phase: "downloading" | "reading" | "done" | "error";
  pages_done: number;
  pages_remaining: number;
  percent: number | null;
  error: string | null;
};

export type Profile = "lite" | "standard";
export type ModelChoice = {
  id: string;
  name: string;
  size_mb: number;
  downloaded: boolean;
  min_profile: Profile;
  selected: boolean;
};
export type Settings = {
  embedders: ModelChoice[];
  reranking: boolean;
  reranker: ModelChoice;
  reranker_downloading: boolean;
  profile: Profile;
  runtime_found: boolean;
  data_folder: string;
  models_folder: string;
};
export type DatabaseUsage = {
  file_bytes: number;
  wal_bytes: number;
  text_bytes: number;
  vector_bytes: number;
  ocr_bytes: number;
  index_bytes: number;
  free_bytes: number;
};
export type LibraryUsage = {
  id: number;
  name: string;
  documents: number;
  source_bytes: number;
  text_bytes: number;
  vector_bytes: number;
  estimated_bytes: number;
};
export type StorageView = {
  usage: {
    total_bytes: number;
    database: DatabaseUsage;
    models_bytes: number;
    logs_bytes: number;
    other_bytes: number;
    libraries: LibraryUsage[];
  };
  models: { name: string; bytes: number; model: string | null; in_use: boolean; note: string }[];
};
export type ModelDownloadEvent = {
  model: string;
  phase: "downloading" | "done" | "error";
  percent: number | null;
  error: string | null;
};

export const api = {
  status: () => invoke<Status>("status"),
  settings: () => invoke<Settings>("settings"),
  storage: () => invoke<StorageView>("storage_usage"),
  removeModelFile: (name: string) => invoke<void>("remove_model_file", { name }),
  setEmbeddingModel: (id: string) => invoke<void>("set_embedding_model", { id }),
  setReranking: (on: boolean) => invoke<void>("set_reranking", { on }),
  /** Checks the key with one tiny request before saving it; null removes it. */

  collections: () => invoke<CollectionSummary[]>("list_collections"),
  createCollection: (name: string) => invoke<Collection>("create_collection", { name }),
  renameCollection: (id: number, name: string) => invoke<Collection>("rename_collection", { id, name }),
  deleteCollection: (id: number) => invoke<boolean>("delete_collection", { id }),

  documents: (collectionId: number | null) => invoke<DocumentInfo[]>("list_documents", { collectionId }),
  sources: (collectionId: number | null) => invoke<SourceInfo[]>("list_sources", { collectionId }),
  addPaths: (paths: string[], collectionId: number | null) =>
    invoke<SourceInfo[]>("add_paths", { paths, collectionId }),
  resync: () => invoke<void>("resync"),
  removeSource: (path: string, collectionId: number | null) =>
    invoke<boolean>("remove_source", { path, collectionId }),

  pages: (documentId: number) => invoke<PageInfo[]>("document_pages", { documentId }),
  citation: (documentId: number, start: number, end: number) =>
    invoke<Citation>("citation", { documentId, start, end }),
  /** Range-served URL of a linked PDF (see src-tauri/src/docfile.rs). */
  documentUrl: (documentId: number) =>
    navigator.userAgent.includes("Windows")
      ? `http://shelfdoc.localhost/${documentId}`
      : `shelfdoc://localhost/${documentId}`,

  search: (query: string, mode: SearchMode, collectionId: number | null, documentId: number | null, limit = 100) =>
    invoke<SearchResponse>("search", { query, mode, collectionId, documentId, limit }),
  outline: (documentId: number) => invoke<OutlineResponse>("outline", { documentId }),
  read: (target: ReadTarget, contextBytes = 0, maxBytes = 40000) =>
    invoke<ReadResponse>("read", { target, contextBytes, maxBytes }),
  grep: (pattern: string, ignoreCase: boolean, literal: boolean, collectionId: number | null, documentId: number | null) =>
    invoke<GrepResponse>("grep", { pattern, ignoreCase, literal, collectionId, documentId }),
  verify: (quote: string, collectionId: number | null, documentId: number | null) =>
    invoke<VerifyResponse>("verify", { quote, collectionId, documentId }),

  mcpInfo: () => invoke<McpInfo>("mcp_info"),
  ocrStatus: () => invoke<OcrStatus>("ocr_status"),
  ocrNow: (documentId: number | null) => invoke<void>("ocr_now", { documentId }),
  stopOcr: () => invoke<void>("stop_ocr"),
  embeddingStatus: () => invoke<EmbeddingStatus>("embedding_status"),
  embedNow: () => invoke<void>("embed_now"),
  stopEmbedding: () => invoke<void>("stop_embedding"),
};

/** Parse "shelf://c/d[/pN]#start-end". */
export function parseRef(ref: string): { documentId: number; page: number | null; start: number; end: number } | null {
  const m = /^lr:\/\/\d+\/(\d+)(?:\/p(\d+))?#(\d+)-(\d+)$/.exec(ref);
  return m
    ? { documentId: Number(m[1]), page: m[2] ? Number(m[2]) : null, start: Number(m[3]), end: Number(m[4]) }
    : null;
}
