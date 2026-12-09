import type {
  EpisodicSummary,
  EpisodicSummaryMeta,
  MemoryCitation,
  MemoryProposal,
  TemporalFact,
  UserProfile,
} from "@anvil/protocol";
import { extractProposalsFromTurn } from "./extractor.ts";
import { gateCandidateFacts, selectActiveFacts } from "./relevance.ts";
import type {
  CompletedTurnRecord,
  CurateMemoryInput,
  CurateMemoryResult,
  MemoryCurator,
  MemoryEmbedder,
  MemoryExtractionGenerator,
  MemoryRelevanceDecider,
  MemoryStore,
} from "./types.ts";
import {
  computeSha256Hex,
  cosineSimilarity,
  estimateTokens,
} from "./vectors.ts";

export interface MemoryCuratorOptions {
  store: MemoryStore;
  decider?: MemoryRelevanceDecider;
  embedder?: MemoryEmbedder;
  extractor?: MemoryExtractionGenerator;
  defaultTokenBudget?: number;
  minFactConfidence?: number;
  episodeSimilarityThreshold?: number;
  now?: () => Date;
}

const DEFAULT_TOKEN_BUDGET = 600;
const PROFILE_TOKEN_CAP = 300;
const DEFAULT_MIN_FACT_CONFIDENCE = 0.65;
const DEFAULT_EPISODE_THRESHOLD = 0.78;

function newEpisodeId(): string {
  return `epi_${crypto.randomUUID().replace(/-/g, "").slice(0, 16)}`;
}

function buildCompactProfileBlock(profile: UserProfile): {
  lines: string[];
  summary: string;
} {
  const lines: string[] = [];
  const summaryParts: string[] = [];

  const custom = profile.customInstructions.trim();
  if (custom) {
    lines.push(`Custom instructions: ${custom}`);
    summaryParts.push(
      custom.length > 72 ? `${custom.slice(0, 69)}...` : custom,
    );
  }

  const styleParts: string[] = [];
  if (profile.stylePreferences.conciseness !== "balanced") {
    styleParts.push(`conciseness=${profile.stylePreferences.conciseness}`);
  }
  if (profile.stylePreferences.codeFirst) {
    styleParts.push("code-first");
  }
  if (
    profile.stylePreferences.tone &&
    profile.stylePreferences.tone !== "neutral" &&
    profile.stylePreferences.tone !== "helpful"
  ) {
    styleParts.push(`tone=${profile.stylePreferences.tone}`);
  }
  if (profile.stylePreferences.units !== "auto") {
    styleParts.push(`units=${profile.stylePreferences.units}`);
  }
  if (styleParts.length > 0) {
    lines.push(`Style preferences: ${styleParts.join(", ")}.`);
    summaryParts.push(styleParts.join(", "));
  }

  const expertiseEntries = Object.entries(profile.expertiseMap);
  if (expertiseEntries.length > 0) {
    const formatted = expertiseEntries
      .slice(0, 10)
      .map(([domain, level]) => `${domain} (${level})`)
      .join(", ");
    lines.push(`User expertise: ${formatted}.`);
    summaryParts.push(`expertise: ${expertiseEntries.length} domains`);
  }

  return {
    lines,
    summary: summaryParts.join(" · "),
  };
}

function truncateToTokenBudget(text: string, maxTokens: number): string {
  const maxChars = Math.max(40, maxTokens * 4);
  if (text.length <= maxChars) {
    return text;
  }
  return `${text.slice(0, maxChars - 3).trimEnd()}...`;
}

export function createMemoryCurator(
  options: MemoryCuratorOptions,
): MemoryCurator {
  const { store, decider, embedder, extractor } = options;
  const defaultTokenBudget = options.defaultTokenBudget ?? DEFAULT_TOKEN_BUDGET;
  const minFactConfidence =
    options.minFactConfidence ?? DEFAULT_MIN_FACT_CONFIDENCE;
  const episodeThreshold =
    options.episodeSimilarityThreshold ?? DEFAULT_EPISODE_THRESHOLD;
  const nowFn = options.now ?? (() => new Date());

  return {
    store,

    async curate(input: CurateMemoryInput): Promise<CurateMemoryResult> {
      if (input.mode === "incognito") {
        return {
          promptBlock: "",
          citations: [],
          passiveContextUnchanged: false,
          appliedFacts: [],
          appliedEpisodes: [],
        };
      }

      const tokenBudget = Math.max(80, input.tokenBudget ?? defaultTokenBudget);
      const header =
        "Curated user context (apply silently and naturally ONLY where relevant to the current request; never mention stored memory, profiles, or notes, and never inject unrelated facts):";
      let usedTokens = estimateTokens(header);

      const blocks: string[] = [];
      const citations: MemoryCitation[] = [];
      const appliedFacts: TemporalFact[] = [];
      const appliedEpisodes: EpisodicSummaryMeta[] = [];

      // 1. CUSTOM_INSTRUCTIONS (global + project) + compact UserProfile (unless incognito)
      const profile = await store.getUserProfile(input.userId);
      const { lines: profileLines, summary: profileSummary } =
        buildCompactProfileBlock(profile);
      const projectCustom = input.projectCustomInstructions?.trim() ?? "";
      let passiveContextHash: string | undefined;
      let passiveContextUnchanged = false;

      if (profileLines.length > 0 || projectCustom.length > 0) {
        const capTokens = Math.min(
          PROFILE_TOKEN_CAP,
          Math.max(60, tokenBudget - usedTokens),
        );
        let cappedProfileBlock = "";
        if (profileLines.length > 0 && projectCustom.length > 0) {
          const combinedRaw = [
            ...profileLines,
            `Project instructions: ${projectCustom}`,
          ].join("\n");
          if (estimateTokens(combinedRaw) <= capTokens) {
            cappedProfileBlock = combinedRaw;
          } else {
            const globalCap = Math.max(30, Math.floor(capTokens * 0.55));
            const projectCap = Math.max(30, capTokens - globalCap);
            const globalPart = truncateToTokenBudget(
              profileLines.join("\n"),
              globalCap,
            );
            const projectPart = truncateToTokenBudget(
              `Project instructions: ${projectCustom}`,
              projectCap,
            );
            cappedProfileBlock = `${globalPart}\n${projectPart}`;
          }
        } else if (profileLines.length > 0) {
          cappedProfileBlock = truncateToTokenBudget(
            profileLines.join("\n"),
            capTokens,
          );
        } else {
          cappedProfileBlock = truncateToTokenBudget(
            `Project instructions: ${projectCustom}`,
            capTokens,
          );
        }

        passiveContextHash = computeSha256Hex(cappedProfileBlock);
        passiveContextUnchanged =
          input.lastPassiveContextHash !== undefined &&
          input.lastPassiveContextHash === passiveContextHash;
        const profileTokens = estimateTokens(cappedProfileBlock);
        if (usedTokens + profileTokens <= tokenBudget) {
          blocks.push(cappedProfileBlock);
          usedTokens += profileTokens;
          if (profileLines.length > 0) {
            citations.push({
              memoryId: `profile:${profile.userId}`,
              bucket: "CUSTOM_INSTRUCTIONS",
              summary: profileSummary || "Active profile preferences",
              confidence: 1,
            });
          }
          if (projectCustom.length > 0) {
            citations.push({
              memoryId: input.projectId
                ? `project:${input.projectId}`
                : "project:custom_instructions",
              bucket: "CUSTOM_INSTRUCTIONS",
              summary: `Project: ${
                projectCustom.length > 72
                  ? `${projectCustom.slice(0, 69)}...`
                  : projectCustom
              }`,
              confidence: 1,
            });
          }
        }
      }

      // 2. Active SAVED_MEMORY / GENERAL_MEMORY facts via temporal resolution + relevance gate.
      //    - skipFactGating (e.g. instant fast-path with depth="none"): skip fact gating completely (zero network calls)
      //    - depth === "none" | "profile_only": scope to high-signal SAVED_MEMORY facts only (skips noisy GENERAL_MEMORY)
      //    - depth === "full_curated": gate both SAVED_MEMORY and GENERAL_MEMORY facts
      const targetProjectId = input.projectId ?? null;
      if (!input.skipFactGating && usedTokens < tokenBudget - 20) {
        const allFacts = await store.listFacts(input.userId, {
          projectId: targetProjectId,
        });
        const scopedByProject = allFacts.filter((fact) => {
          const fp = fact.projectId ?? null;
          return fp === null || (targetProjectId !== null && fp === targetProjectId);
        });
        const activeFacts = selectActiveFacts(scopedByProject, {
          minConfidence: minFactConfidence,
        });
        const scopedFacts =
          input.depth === "full_curated"
            ? activeFacts
            : activeFacts.filter((fact) => fact.bucket === "SAVED_MEMORY");

        if (scopedFacts.length > 0) {
          const gated = await gateCandidateFacts({
            query: input.query,
            depth: input.depth,
            candidates: scopedFacts,
            decider,
            embedder,
            signal: input.abortSignal,
          });

          const factLines: string[] = [];
          for (const { fact, relevance } of gated) {
            const line = `- [${fact.entity}] ${fact.statement}`;
            const lineTokens = estimateTokens(line);
            if (usedTokens + lineTokens > tokenBudget) {
              break;
            }
            factLines.push(line);
            usedTokens += lineTokens;
            appliedFacts.push(fact);
            citations.push({
              memoryId: fact.id,
              bucket: fact.bucket,
              summary: `${fact.entity}: ${fact.statement}`,
              confidence: Math.round(Math.min(fact.confidence, Math.max(0.5, relevance)) * 100) / 100,
            });
          }

          if (factLines.length > 0) {
            blocks.push(`Relevant user facts:\n${factLines.join("\n")}`);
          }
        }
      }

      // 3. PAST_CONVERSATION episodes ONLY when depth === "full_curated" and similarity >= 0.78
      if (
        input.depth === "full_curated" &&
        embedder &&
        usedTokens < tokenBudget - 30
      ) {
        const episodes = await store.listEpisodes(input.userId, {
          projectId: targetProjectId,
        });
        const crossThreadEpisodes = episodes.filter((ep) => {
          if (ep.threadId === input.threadId || ep.embedding.length === 0) {
            return false;
          }
          const epProject = ep.projectId ?? null;
          return epProject === null || (targetProjectId !== null && epProject === targetProjectId);
        });

        if (crossThreadEpisodes.length > 0) {
          try {
            const [queryVec] = await embedder([input.query], {
              signal: input.abortSignal,
            });
            if (queryVec && queryVec.length > 0) {
              const scoredEpisodes = crossThreadEpisodes
                .map((ep) => ({
                  episode: ep,
                  similarity: cosineSimilarity(queryVec, ep.embedding),
                }))
                .filter((item) => item.similarity >= episodeThreshold)
                .sort((a, b) => b.similarity - a.similarity)
                .slice(0, 2);

              const episodeLines: string[] = [];
              for (const { episode, similarity } of scoredEpisodes) {
                const line = `- (${episode.createdAt.slice(0, 10)}) ${episode.summary}`;
                const lineTokens = estimateTokens(line);
                if (usedTokens + lineTokens > tokenBudget) {
                  break;
                }
                episodeLines.push(line);
                usedTokens += lineTokens;
                appliedEpisodes.push({
                  id: episode.id,
                  userId: episode.userId,
                  projectId: episode.projectId ?? null,
                  threadId: episode.threadId,
                  topicTags: episode.topicTags,
                  summary: episode.summary,
                  createdAt: episode.createdAt,
                });
                citations.push({
                  memoryId: episode.id,
                  bucket: "PAST_CONVERSATION",
                  summary:
                    episode.summary.length > 120
                      ? `${episode.summary.slice(0, 117)}...`
                      : episode.summary,
                  confidence: Math.round(similarity * 100) / 100,
                });
              }

              if (episodeLines.length > 0) {
                blocks.push(`Relevant past discussions:\n${episodeLines.join("\n")}`);
              }
            }
          } catch {
            // Embedding failure degrades silently without blocking turn.
          }
        }
      }

      if (blocks.length === 0) {
        return {
          promptBlock: "",
          citations: [],
          passiveContextHash,
          passiveContextUnchanged,
          appliedFacts: [],
          appliedEpisodes: [],
        };
      }

      const promptBlock = [header, ...blocks].join("\n\n");
      return {
        promptBlock,
        citations,
        passiveContextHash,
        passiveContextUnchanged,
        appliedFacts,
        appliedEpisodes,
      };
    },

    async extractFromTurn(turn: CompletedTurnRecord): Promise<MemoryProposal[]> {
      if (turn.memoryMode !== "full") {
        return [];
      }

      const targetProjectId = turn.projectId ?? null;
      const allFacts = await store.listFacts(turn.userId, {
        projectId: targetProjectId,
      });
      const existingActiveFacts = selectActiveFacts(allFacts, {
        minConfidence: 0,
      });

      const proposals = await extractProposalsFromTurn({
        turn,
        existingActiveFacts,
        generator: extractor,
      });

      const applied: MemoryProposal[] = [];
      const nowIso = turn.createdAt ?? nowFn().toISOString();

      for (const proposal of proposals) {
        if (proposal.kind === "upsert_fact") {
          await store.upsertFactWithSupersession({
            userId: turn.userId,
            projectId: targetProjectId,
            bucket: proposal.bucket,
            entity: proposal.entity,
            statement: proposal.statement,
            confidence: proposal.confidence,
            validFrom: nowIso,
            sourceTurnId: turn.turnId,
            pinned: proposal.pinned,
          });
          applied.push(proposal);
        } else if (proposal.kind === "update_profile") {
          const current = await store.getUserProfile(turn.userId);
          const mergedCustom = proposal.customInstructions
            ? current.customInstructions
              ? current.customInstructions
                  .toLowerCase()
                  .includes(proposal.customInstructions.toLowerCase())
                ? current.customInstructions
                : `${current.customInstructions}\n${proposal.customInstructions}`
              : proposal.customInstructions
            : current.customInstructions;

          await store.upsertUserProfile({
            userId: turn.userId,
            customInstructions: mergedCustom,
            expertiseMap: {
              ...current.expertiseMap,
              ...(proposal.expertiseMap ?? {}),
            },
            stylePreferences: {
              ...current.stylePreferences,
              ...(proposal.stylePreferences ?? {}),
            },
            updatedAt: nowIso,
          });
          applied.push(proposal);
        } else if (proposal.kind === "create_episode") {
          let embedding: Float32Array = new Float32Array(0);
          if (embedder) {
            try {
              const [vec] = await embedder([proposal.summary]);
              if (vec) {
                embedding = vec;
              }
            } catch {
              embedding = new Float32Array(0);
            }
          }
          const episode: EpisodicSummary = {
            id: newEpisodeId(),
            userId: turn.userId,
            projectId: targetProjectId,
            threadId: turn.threadId,
            topicTags: proposal.topicTags,
            summary: proposal.summary,
            createdAt: nowIso,
            embedding,
          };
          await store.insertEpisode(episode);
          applied.push(proposal);
        }
      }

      return applied;
    },
  };
}
