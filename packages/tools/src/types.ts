import type {
  AttemptRecord,
  SourceRecord,
  TurnResourceHandle,
} from "@anvil/protocol";

export type FetchFn = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

export interface SearchHit {
  url: string;
  title: string;
  domain: string;
  snippet: string;
  publishedAt?: string;
  score?: number;
  rawContent?: string;
}

export interface SearchOptions {
  maxResults: number;
  recencyDays?: number;
  signal?: AbortSignal;
}

export interface SearchProvider {
  readonly name: string;
  search(query: string, opts: SearchOptions): Promise<SearchHit[]>;
}

export interface PageExtractOptions {
  timeoutMs: number;
  maxChars: number;
  signal?: AbortSignal;
}

export interface ExtractedPage {
  url: string;
  title: string;
  domain: string;
  markdown: string;
  snippet: string;
  extractedChars: number;
  publishedAt?: string;
}

export interface PageExtractor {
  extract(url: string, opts: PageExtractOptions): Promise<ExtractedPage>;
}

export interface GroundedSource {
  source: SourceRecord;
  markdown: string;
}

export interface ResearchRequest {
  queries: readonly string[];
  maxQueries?: number;
  maxResultsPerQuery?: number;
  maxPages?: number;
  recencyDays?: number;
  pageTimeoutMs?: number;
  maxCharsPerPage?: number;
  maxTotalEvidenceChars?: number;
  signal?: AbortSignal;
  onStage?: (stage: "searching" | "reading_sources", detail?: string) => void;
}

export interface ResearchResult {
  sources: GroundedSource[];
  attempts: AttemptRecord[];
  evidencePromptBlock: string;
}

export interface ResearchPipeline {
  readonly providerName: string;
  research(request: ResearchRequest): Promise<ResearchResult>;
  fetchPage?(
    url: string,
    focusQuery?: string,
    signal?: AbortSignal,
  ): Promise<GroundedSource>;
}

export type SandboxLanguage = "python" | "javascript" | "typescript";

export interface SandboxFile {
  path: string;
  mimeType: string;
  content: string;
}

export interface CodeSandboxRequest {
  language: SandboxLanguage;
  code: string;
  /** Optional relative filenames mounted under `/work/<filename>` inside the sandbox. */
  files?: Record<string, string | Uint8Array>;
  timeoutMs: number;
  maxOutputBytes: number;
  networkEnabled: false;
  signal?: AbortSignal;
  /** Called synchronously before execution starts so the turn owner can guarantee cleanup. */
  onResource?: (resource: TurnResourceHandle) => void;
}

export interface CodeSandboxResult {
  stdout: string;
  stderr: string;
  exitCode: number;
  durationMs: number;
  artifacts: SandboxFile[];
}

export interface CodeSandbox {
  readonly name: string;
  run(request: CodeSandboxRequest): Promise<CodeSandboxResult>;
}
