import type {
  EpisodicSummary,
  EpisodicSummaryMeta,
  FactBucket,
  MemoryCitation,
  MemoryDepth,
  MemoryFeedback,
  MemoryFeedbackVerdict,
  MemoryProposal,
  TemporalFact,
  ThreadMemoryMode,
  UserProfile,
} from "@anvil/protocol";

export interface CompletedTurnRecord {
  userId: string;
  projectId?: string | null;
  threadId: string;
  turnId: string;
  userText: string;
  assistantText: string;
  memoryMode: ThreadMemoryMode;
  createdAt?: string;
}

export interface CurateMemoryInput {
  userId: string;
  projectId?: string | null;
  projectCustomInstructions?: string;
  threadId: string;
  query: string;
  mode: ThreadMemoryMode;
  depth: MemoryDepth;
  skipFactGating?: boolean;
  tokenBudget?: number;
  lastPassiveContextHash?: string;
  abortSignal?: AbortSignal;
}

export interface CurateMemoryResult {
  promptBlock: string;
  citations: MemoryCitation[];
  passiveContextHash?: string;
  passiveContextUnchanged: boolean;
  appliedFacts: TemporalFact[];
  appliedEpisodes: EpisodicSummaryMeta[];
}

export interface UpsertFactInput {
  id?: string;
  userId: string;
  projectId?: string | null;
  bucket: FactBucket;
  entity: string;
  statement: string;
  confidence: number;
  validFrom?: string;
  sourceTurnId?: string | null;
  pinned?: boolean;
}

export interface FactUpdatePatch {
  bucket?: FactBucket;
  entity?: string;
  statement?: string;
  confidence?: number;
  pinned?: boolean;
  validTo?: string | null;
  supersededById?: string | null;
}

export interface MemoryStore {
  getUserProfile(userId: string): Promise<UserProfile> | UserProfile;
  upsertUserProfile(profile: UserProfile): Promise<UserProfile> | UserProfile;

  listFacts(
    userId: string,
    options?: { activeOnly?: boolean; projectId?: string | null },
  ): Promise<TemporalFact[]> | TemporalFact[];
  getFact(factId: string): Promise<TemporalFact | undefined> | TemporalFact | undefined;
  insertFact(fact: TemporalFact): Promise<TemporalFact> | TemporalFact;
  updateFact(
    factId: string,
    patch: FactUpdatePatch,
  ): Promise<TemporalFact | undefined> | TemporalFact | undefined;
  deleteFact(factId: string): Promise<boolean> | boolean;
  upsertFactWithSupersession(
    input: UpsertFactInput,
  ): Promise<{ fact: TemporalFact; supersededIds: string[] }> | {
    fact: TemporalFact;
    supersededIds: string[];
  };

  listEpisodes(
    userId: string,
    options?: { projectId?: string | null },
  ): Promise<EpisodicSummary[]> | EpisodicSummary[];
  insertEpisode(
    episode: EpisodicSummary,
  ): Promise<EpisodicSummary> | EpisodicSummary;
  deleteEpisode(episodeId: string): Promise<boolean> | boolean;

  listFeedback(userId: string): Promise<MemoryFeedback[]> | MemoryFeedback[];
  recordFeedback(input: {
    userId: string;
    memoryId: string;
    turnId?: string | null;
    verdict: MemoryFeedbackVerdict;
    note?: string | null;
    createdAt?: string;
  }): Promise<MemoryFeedback> | MemoryFeedback;
}

export type MemoryEmbedder = (
  texts: readonly string[],
  options?: { signal?: AbortSignal },
) => Promise<Float32Array[]>;

export interface MemoryRelevanceCandidate {
  id: string;
  entity: string;
  bucket: FactBucket;
  statement: string;
}

export type MemoryRelevanceDecider = (input: {
  query: string;
  candidates: readonly MemoryRelevanceCandidate[];
  signal?: AbortSignal;
}) => Promise<Record<string, number>>;

export type MemoryExtractionGenerator = (input: {
  system: string;
  prompt: string;
  signal?: AbortSignal;
}) => Promise<string>;

export interface MemoryCurator {
  readonly store: MemoryStore;
  curate(input: CurateMemoryInput): Promise<CurateMemoryResult>;
  extractFromTurn(turn: CompletedTurnRecord): Promise<MemoryProposal[]>;
}
