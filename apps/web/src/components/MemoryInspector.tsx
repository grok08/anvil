import { useEffect, useMemo, useState } from "react";
import type {
  ExpertiseLevel,
  FactBucket,
  MemoryBucket,
  MemoryCitation,
  MemoryFeedbackVerdict,
  MemoryInspectorSnapshot,
  Project,
  StylePreferences,
  TemporalFact,
} from "@anvil/protocol";
import {
  Brain,
  Check,
  Clock,
  EyeOff,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Search,
  Sparkles,
  ThumbsDown,
  ThumbsUp,
  Trash2,
  X,
} from "lucide-react";
import { Drawer } from "./Drawer.tsx";

export interface MemoryInspectorProps {
  open: boolean;
  snapshot: MemoryInspectorSnapshot | null;
  projects?: readonly Project[];
  activeProjectId?: string | null;
  activeTurnCitations: readonly MemoryCitation[];
  activeTurnId: string | null;
  isViewingLatestTurn?: boolean;
  highlightedMemoryId: string | null;
  onClose: () => void;
  onSaveProfile: (patch: {
    customInstructions?: string;
    expertiseMap?: Record<string, ExpertiseLevel>;
    stylePreferences?: Partial<StylePreferences>;
  }) => Promise<void>;
  onCreateFact: (input: {
    bucket: FactBucket;
    projectId?: string | null;
    entity: string;
    statement: string;
    pinned: boolean;
  }) => Promise<void>;
  onUpdateFact: (
    factId: string,
    patch: { statement?: string; pinned?: boolean; archived?: boolean },
  ) => Promise<void>;
  onDeleteFact: (factId: string) => Promise<void>;
  onDeleteEpisode: (episodeId: string) => Promise<void>;
  onFeedback: (input: {
    memoryId: string;
    turnId?: string | null;
    verdict: MemoryFeedbackVerdict;
  }) => Promise<void>;
}

type TabKey = "facts" | "profile" | "activity";

const BUCKET_LABELS: Record<MemoryBucket, string> = {
  SAVED_MEMORY: "Saved",
  GENERAL_MEMORY: "General",
  PAST_CONVERSATION: "Past chat",
  CUSTOM_INSTRUCTIONS: "Profile",
};

const BUCKET_STYLES: Record<MemoryBucket, string> = {
  SAVED_MEMORY: "bg-amber-500/15 text-amber-500 border-amber-500/30",
  GENERAL_MEMORY: "bg-sky-500/15 text-sky-400 border-sky-500/30",
  PAST_CONVERSATION: "bg-violet-500/15 text-violet-400 border-violet-500/30",
  CUSTOM_INSTRUCTIONS: "bg-emerald-500/15 text-emerald-400 border-emerald-500/30",
};

function formatShortDate(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso.slice(0, 10);
  return date.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
  });
}

export function MemoryInspector({
  open,
  snapshot,
  projects = [],
  activeProjectId = null,
  activeTurnCitations,
  activeTurnId,
  isViewingLatestTurn = true,
  highlightedMemoryId,
  onClose,
  onSaveProfile,
  onCreateFact,
  onUpdateFact,
  onDeleteFact,
  onDeleteEpisode,
  onFeedback,
}: MemoryInspectorProps) {
  const [tab, setTab] = useState<TabKey>("facts");
  const [filterText, setFilterText] = useState("");
  const [showSuperseded, setShowSuperseded] = useState(false);
  const [recordedVerdicts, setRecordedVerdicts] = useState<
    Record<string, MemoryFeedbackVerdict>
  >({});

  // Add fact form state
  const [addingFact, setAddingFact] = useState(false);
  const [newEntity, setNewEntity] = useState("");
  const [newStatement, setNewStatement] = useState("");
  const [newBucket, setNewBucket] = useState<FactBucket>("SAVED_MEMORY");
  const [newProjectId, setNewProjectId] = useState<string | null>(activeProjectId);
  const [newPinned, setNewPinned] = useState(true);

  useEffect(() => {
    if (!addingFact) {
      setNewProjectId(activeProjectId);
    }
  }, [activeProjectId, addingFact]);

  const projectById = useMemo(
    () => new Map(projects.map((p) => [p.id, p])),
    [projects],
  );

  // Inline edit state
  const [editingFactId, setEditingFactId] = useState<string | null>(null);
  const [editingText, setEditingText] = useState("");

  // Profile editor state
  const [customInstructions, setCustomInstructions] = useState("");
  const [conciseness, setConciseness] =
    useState<StylePreferences["conciseness"]>("balanced");
  const [codeFirst, setCodeFirst] = useState(false);
  const [tone, setTone] = useState("neutral");
  const [units, setUnits] = useState<StylePreferences["units"]>("auto");
  const [expertiseMap, setExpertiseMap] = useState<
    Record<string, ExpertiseLevel>
  >({});
  const [newDomain, setNewDomain] = useState("");
  const [newLevel, setNewLevel] = useState<ExpertiseLevel>("expert");
  const [profileSaved, setProfileSaved] = useState(false);

  useEffect(() => {
    if (!snapshot) return;
    setCustomInstructions(snapshot.profile.customInstructions);
    setConciseness(snapshot.profile.stylePreferences.conciseness);
    setCodeFirst(snapshot.profile.stylePreferences.codeFirst);
    setTone(snapshot.profile.stylePreferences.tone);
    setUnits(snapshot.profile.stylePreferences.units);
    setExpertiseMap({ ...snapshot.profile.expertiseMap });
  }, [snapshot]);

  const feedbackByKey = useMemo(() => {
    const map: Record<string, MemoryFeedbackVerdict> = {};
    for (const fb of snapshot?.feedback ?? []) {
      const key = `${fb.turnId ?? "any"}:${fb.memoryId}`;
      if (!map[key]) {
        map[key] = fb.verdict;
      }
    }
    return { ...map, ...recordedVerdicts };
  }, [snapshot?.feedback, recordedVerdicts]);

  useEffect(() => {
    if (!highlightedMemoryId) return;
    if (highlightedMemoryId.startsWith("profile:")) {
      setTab("profile");
    } else if (highlightedMemoryId.startsWith("epi_")) {
      setTab("activity");
    } else {
      setTab("facts");
    }
  }, [highlightedMemoryId]);

  const { activeFacts, supersededFacts, factById } = useMemo(() => {
    const all = snapshot?.facts ?? [];
    const byId = new Map(all.map((f) => [f.id, f]));
    const q = filterText.trim().toLowerCase();
    const matches = (f: TemporalFact) =>
      !q ||
      f.entity.toLowerCase().includes(q) ||
      f.statement.toLowerCase().includes(q);
    return {
      activeFacts: all.filter(
        (f) => f.validTo === null && f.supersededById === null && matches(f),
      ),
      supersededFacts: all.filter(
        (f) => (f.validTo !== null || f.supersededById !== null) && matches(f),
      ),
      factById: byId,
    };
  }, [snapshot, filterText]);

  if (!open) {
    return null;
  }

  const handleCreateFact = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newEntity.trim() || !newStatement.trim()) return;
    await onCreateFact({
      bucket: newBucket,
      projectId: newProjectId,
      entity: newEntity.trim(),
      statement: newStatement.trim(),
      pinned: newPinned,
    });
    setNewEntity("");
    setNewStatement("");
    setAddingFact(false);
  };

  const handleSaveProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    await onSaveProfile({
      customInstructions,
      expertiseMap,
      stylePreferences: {
        conciseness,
        codeFirst,
        tone,
        units,
      },
    });
    setProfileSaved(true);
    setTimeout(() => setProfileSaved(false), 1600);
  };

  return (
    <Drawer
      open={open}
      onClose={onClose}
      side="right"
      inlineQuery="(min-width: 1280px)"
      widthClass="w-[min(92vw,23rem)] xl:w-92"
      label="Memory inspector"
      hideCompactClose
    >
      <div className="flex h-full w-full flex-col overflow-hidden border-l border-border bg-sidebar text-sidebar-foreground">
        <div className="flex h-14 shrink-0 items-center justify-between border-b border-border/60 px-3.5">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Brain className="h-4 w-4 text-amber-500" />
            <span>Memory inspector</span>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close memory inspector"
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            title="Close memory inspector"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div
          role="tablist"
          aria-label="Memory inspector sections"
          className="grid grid-cols-3 gap-1 border-b border-border/60 p-1.5 text-xs"
        >
          {(
            [
              ["facts", `Facts (${activeFacts.length})`],
              ["profile", "Profile"],
              ["activity", `Turn (${activeTurnCitations.length})`],
            ] as const
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              role="tab"
              id={`memory-tab-${key}`}
              aria-selected={tab === key}
              aria-controls="memory-panel"
              onClick={() => setTab(key)}
              className={`rounded-lg px-2 py-1.5 font-medium transition-colors ${
                tab === key
                  ? "bg-accent text-foreground"
                  : "text-muted-foreground hover:text-foreground"
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <p className="shrink-0 border-b border-border/60 px-3.5 py-2 text-[11px] leading-snug text-muted-foreground">
          Personal memory you control. Change whether this chat reads or saves
          memory from the Memory control in the header.
        </p>

        <div
          role="tabpanel"
          id="memory-panel"
          aria-labelledby={`memory-tab-${tab}`}
          className="flex-1 overflow-y-auto p-3"
        >
        {tab === "facts" && (
          <div className="space-y-3">
            <div className="flex items-center gap-1.5">
              <div className="relative flex-1">
                <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-muted-foreground" />
                <input
                  type="text"
                  value={filterText}
                  onChange={(e) => setFilterText(e.target.value)}
                  placeholder="Filter facts..."
                  className="w-full rounded-lg border border-border bg-background py-1.5 pl-8 pr-2.5 text-xs text-foreground placeholder:text-muted-foreground focus:border-amber-500/50 focus:outline-none"
                />
              </div>
              <button
                type="button"
                onClick={() => setAddingFact((prev) => !prev)}
                className="inline-flex h-7 items-center gap-1 rounded-lg bg-amber-500 px-2.5 text-xs font-medium text-white transition-colors hover:bg-amber-600 dark:text-zinc-950 dark:hover:bg-amber-400"
              >
                <Plus className="h-3.5 w-3.5" />
                Add
              </button>
            </div>

            {addingFact && (
              <form
                onSubmit={(e) => void handleCreateFact(e)}
                className="space-y-2 rounded-xl border border-border bg-card p-2.5 text-xs"
              >
                <div className="flex gap-1.5">
                  <input
                    type="text"
                    value={newEntity}
                    onChange={(e) => setNewEntity(e.target.value)}
                    placeholder="entity (e.g. primary_editor)"
                    className="flex-1 rounded-lg border border-border bg-background px-2 py-1 font-mono text-[11px] focus:outline-none"
                  />
                  <select
                    value={newBucket}
                    onChange={(e) => setNewBucket(e.target.value as FactBucket)}
                    className="rounded-lg border border-border bg-background px-1.5 py-1 text-[11px]"
                  >
                    <option value="SAVED_MEMORY">Saved</option>
                    <option value="GENERAL_MEMORY">General</option>
                  </select>
                </div>
                <textarea
                  rows={2}
                  value={newStatement}
                  onChange={(e) => setNewStatement(e.target.value)}
                  placeholder="Concise fact (e.g. Primary code editor is Zed.)"
                  className="w-full resize-none rounded-lg border border-border bg-background px-2 py-1.5 text-xs focus:outline-none"
                />
                {projects.length > 0 && (
                  <label className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                    <span>Scope</span>
                    <select
                      aria-label="Fact project scope"
                      value={newProjectId ?? ""}
                      onChange={(e) => setNewProjectId(e.target.value || null)}
                      className="flex-1 rounded-lg border border-border bg-background px-1.5 py-1 text-[11px] text-foreground"
                    >
                      <option value="">Global (all chats)</option>
                      {projects.map((proj) => (
                        <option key={proj.id} value={proj.id}>
                          Project: {proj.name}
                        </option>
                      ))}
                    </select>
                  </label>
                )}
                <div className="flex items-center justify-between">
                  <label className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                    <input
                      type="checkbox"
                      checked={newPinned}
                      onChange={(e) => setNewPinned(e.target.checked)}
                    />
                    Pin fact
                  </label>
                  <div className="flex gap-1.5">
                    <button
                      type="button"
                      onClick={() => setAddingFact(false)}
                      className="rounded-lg px-2 py-1 text-muted-foreground hover:bg-accent"
                    >
                      Cancel
                    </button>
                    <button
                      type="submit"
                      className="rounded-lg bg-primary px-2.5 py-1 font-medium text-primary-foreground"
                    >
                      Save
                    </button>
                  </div>
                </div>
              </form>
            )}

            {activeFacts.length === 0 ? (
              <div className="rounded-xl border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
                No active temporal facts yet. Add one above or chat in Memory On
                mode.
              </div>
            ) : (
              <div className="space-y-2">
                {activeFacts.map((fact) => {
                  const isHighlighted = highlightedMemoryId === fact.id;
                  const isEditing = editingFactId === fact.id;
                  return (
                    <div
                      key={fact.id}
                      className={`rounded-xl border p-2.5 text-xs transition-colors ${
                        isHighlighted
                          ? "border-amber-500/60 bg-amber-500/10"
                          : "border-border bg-card/70"
                      }`}
                    >
                      <div className="mb-1 flex items-center justify-between gap-1.5">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span
                            className={`rounded border px-1.5 py-0.5 text-[10px] font-medium ${BUCKET_STYLES[fact.bucket]}`}
                          >
                            {BUCKET_LABELS[fact.bucket]}
                          </span>
                          <span
                            className={`rounded border px-1.5 py-0.5 text-[10px] ${
                              fact.projectId
                                ? "border-amber-500/30 bg-amber-500/10 text-amber-500"
                                : "border-border bg-muted/50 text-muted-foreground"
                            }`}
                          >
                            {fact.projectId
                              ? (projectById.get(fact.projectId)?.name ?? "Project")
                              : "Global"}
                          </span>
                          <span className="truncate font-mono text-[11px] text-muted-foreground">
                            {fact.entity}
                          </span>
                        </div>
                        <div className="flex shrink-0 items-center gap-0.5">
                          <button
                            type="button"
                            onClick={() =>
                              void onUpdateFact(fact.id, {
                                pinned: !fact.pinned,
                              })
                            }
                            className={`rounded p-1 transition-colors hover:bg-accent ${
                              fact.pinned
                                ? "text-amber-500"
                                : "text-muted-foreground"
                            }`}
                            title={fact.pinned ? "Unpin fact" : "Pin fact"}
                          >
                            {fact.pinned ? (
                              <Pin className="h-3 w-3" />
                            ) : (
                              <PinOff className="h-3 w-3" />
                            )}
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setEditingFactId(fact.id);
                              setEditingText(fact.statement);
                            }}
                            className="rounded p-1 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                            title="Edit fact"
                          >
                            <Pencil className="h-3 w-3" />
                          </button>
                          <button
                            type="button"
                            onClick={() => void onDeleteFact(fact.id)}
                            className="rounded p-1 text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive"
                            title="Delete fact"
                          >
                            <Trash2 className="h-3 w-3" />
                          </button>
                        </div>
                      </div>

                      {isEditing ? (
                        <div className="mt-1.5 space-y-1.5">
                          <textarea
                            rows={2}
                            value={editingText}
                            onChange={(e) => setEditingText(e.target.value)}
                            className="w-full resize-none rounded-lg border border-border bg-background p-1.5 text-xs focus:outline-none"
                          />
                          <div className="flex justify-end gap-1">
                            <button
                              type="button"
                              onClick={() => setEditingFactId(null)}
                              className="rounded px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent"
                            >
                              Cancel
                            </button>
                            <button
                              type="button"
                              onClick={async () => {
                                if (editingText.trim()) {
                                  await onUpdateFact(fact.id, {
                                    statement: editingText.trim(),
                                  });
                                }
                                setEditingFactId(null);
                              }}
                              className="rounded bg-primary px-2 py-0.5 text-[11px] text-primary-foreground"
                            >
                              Save
                            </button>
                          </div>
                        </div>
                      ) : (
                        <p className="leading-relaxed text-foreground">
                          {fact.statement}
                        </p>
                      )}

                      <div className="mt-1.5 flex items-center justify-between text-[10px] text-muted-foreground">
                        <span>since {formatShortDate(fact.validFrom)}</span>
                        <span className="font-mono">
                          {Math.round(fact.confidence * 100)}% conf
                        </span>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}

            {supersededFacts.length > 0 && (
              <div className="pt-1">
                <button
                  type="button"
                  onClick={() => setShowSuperseded((prev) => !prev)}
                  className="inline-flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground hover:text-foreground"
                >
                  <Clock className="h-3 w-3" />
                  <span>
                    {showSuperseded ? "Hide" : "Show"} history timeline (
                    {supersededFacts.length} superseded)
                  </span>
                </button>

                {showSuperseded && (
                  <div className="mt-2 space-y-2 border-l-2 border-border pl-2.5">
                    {supersededFacts.map((fact) => {
                      const replacement = fact.supersededById
                        ? factById.get(fact.supersededById)
                        : undefined;
                      return (
                        <div
                          key={fact.id}
                          className="rounded-lg border border-border/60 bg-muted/30 p-2 text-[11px] text-muted-foreground"
                        >
                          <div className="flex items-center justify-between">
                            <span className="font-mono">{fact.entity}</span>
                            <button
                              type="button"
                              onClick={() => void onDeleteFact(fact.id)}
                              className="rounded p-0.5 hover:text-destructive"
                              title="Delete historical fact"
                            >
                              <Trash2 className="h-3 w-3" />
                            </button>
                          </div>
                          <p className="mt-0.5 line-through opacity-75">
                            {fact.statement}
                          </p>
                          <div className="mt-1 text-[10px]">
                            {formatShortDate(fact.validFrom)} →{" "}
                            {fact.validTo ? formatShortDate(fact.validTo) : "archived"}
                            {replacement && (
                              <span className="block text-amber-500/90">
                                Superseded by: {replacement.statement}
                              </span>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {tab === "profile" && (
          <form
            onSubmit={(e) => void handleSaveProfile(e)}
            className="space-y-3.5 text-xs"
          >
            <div className="space-y-1.5">
              <label className="font-medium text-foreground">
                Custom instructions
              </label>
              <textarea
                rows={4}
                value={customInstructions}
                onChange={(e) => setCustomInstructions(e.target.value)}
                placeholder="Explicit rules applied unless Incognito (e.g. Always use metric units; lead with code)."
                className="w-full resize-y rounded-xl border border-border bg-background p-2.5 text-xs leading-relaxed text-foreground focus:border-amber-500/50 focus:outline-none"
              />
            </div>

            <div className="grid grid-cols-2 gap-2">
              <label className="space-y-1">
                <span className="text-muted-foreground">Conciseness</span>
                <select
                  value={conciseness}
                  onChange={(e) =>
                    setConciseness(
                      e.target.value as StylePreferences["conciseness"],
                    )
                  }
                  className="w-full rounded-lg border border-border bg-background px-2 py-1.5 text-xs"
                >
                  <option value="terse">Terse</option>
                  <option value="balanced">Balanced</option>
                  <option value="detailed">Detailed</option>
                </select>
              </label>

              <label className="space-y-1">
                <span className="text-muted-foreground">Units</span>
                <select
                  value={units}
                  onChange={(e) =>
                    setUnits(e.target.value as StylePreferences["units"])
                  }
                  className="w-full rounded-lg border border-border bg-background px-2 py-1.5 text-xs"
                >
                  <option value="auto">Auto</option>
                  <option value="metric">Metric (km, °C)</option>
                  <option value="imperial">Imperial (mi, °F)</option>
                </select>
              </label>
            </div>

            <div className="grid grid-cols-2 items-center gap-2">
              <label className="space-y-1">
                <span className="text-muted-foreground">Tone</span>
                <input
                  type="text"
                  value={tone}
                  onChange={(e) => setTone(e.target.value)}
                  className="w-full rounded-lg border border-border bg-background px-2 py-1.5 text-xs"
                />
              </label>
              <label className="mt-4 inline-flex items-center gap-2 text-foreground">
                <input
                  type="checkbox"
                  checked={codeFirst}
                  onChange={(e) => setCodeFirst(e.target.checked)}
                />
                Code-first answers
              </label>
            </div>

            <div className="space-y-2">
              <div className="font-medium text-foreground">Expertise map</div>
              <div className="flex flex-wrap gap-1.5">
                {Object.entries(expertiseMap).map(([domain, level]) => (
                  <span
                    key={domain}
                    className="inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-0.5 text-[11px]"
                  >
                    <span className="font-mono">{domain}</span>
                    <span className="text-muted-foreground">({level})</span>
                    <button
                      type="button"
                      onClick={() => {
                        const next = { ...expertiseMap };
                        delete next[domain];
                        setExpertiseMap(next);
                      }}
                      className="text-muted-foreground hover:text-destructive"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                ))}
              </div>
              <div className="flex gap-1.5">
                <input
                  type="text"
                  value={newDomain}
                  onChange={(e) => setNewDomain(e.target.value)}
                  placeholder="domain (e.g. typescript)"
                  className="flex-1 rounded-lg border border-border bg-background px-2 py-1 font-mono text-[11px]"
                />
                <select
                  value={newLevel}
                  onChange={(e) =>
                    setNewLevel(e.target.value as ExpertiseLevel)
                  }
                  className="rounded-lg border border-border bg-background px-1.5 py-1 text-[11px]"
                >
                  <option value="beginner">Beginner</option>
                  <option value="intermediate">Intermediate</option>
                  <option value="expert">Expert</option>
                </select>
                <button
                  type="button"
                  onClick={() => {
                    const key = newDomain.trim().toLowerCase();
                    if (!key) return;
                    setExpertiseMap((prev) => ({ ...prev, [key]: newLevel }));
                    setNewDomain("");
                  }}
                  className="rounded-lg border border-border bg-card px-2 py-1 hover:bg-accent"
                >
                  Add
                </button>
              </div>
            </div>

            <button
              type="submit"
              className="inline-flex w-full items-center justify-center gap-1.5 rounded-xl bg-amber-500 py-2 text-xs font-semibold text-white transition-colors hover:bg-amber-600 dark:text-zinc-950 dark:hover:bg-amber-400"
            >
              {profileSaved ? (
                <>
                  <Check className="h-3.5 w-3.5" />
                  Profile saved
                </>
              ) : (
                "Save profile"
              )}
            </button>
          </form>
        )}

        {tab === "activity" && (
          <div className="space-y-4 text-xs">
            <div className="space-y-2">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <Sparkles className="h-3.5 w-3.5 text-amber-500" />
                <span>
                  {isViewingLatestTurn
                    ? "Applied on latest turn"
                    : "Applied on selected turn"}
                </span>
              </div>
              {activeTurnCitations.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-3 text-muted-foreground">
                  No personal memories were injected on this turn.
                </div>
              ) : (
                <div className="space-y-2">
                  {activeTurnCitations.map((citation) => {
                    const feedbackKey = `${activeTurnId ?? "any"}:${citation.memoryId}`;
                    const recorded = feedbackByKey[feedbackKey];
                    const submitVerdict = async (verdict: MemoryFeedbackVerdict) => {
                      setRecordedVerdicts((prev) => ({
                        ...prev,
                        [feedbackKey]: verdict,
                      }));
                      await onFeedback({
                        memoryId: citation.memoryId,
                        turnId: activeTurnId,
                        verdict,
                      });
                    };

                    return (
                      <div
                        key={`${citation.memoryId}-${citation.bucket}`}
                        className="rounded-xl border border-border bg-card/70 p-2.5"
                      >
                        <div className="mb-1 flex items-center justify-between">
                          <span
                            className={`rounded border px-1.5 py-0.5 text-[10px] font-medium ${BUCKET_STYLES[citation.bucket]}`}
                          >
                            {BUCKET_LABELS[citation.bucket]}
                          </span>
                          <span className="font-mono text-[10px] text-muted-foreground">
                            {Math.round(citation.confidence * 100)}%
                          </span>
                        </div>
                        <p className="leading-relaxed text-foreground">
                          {citation.summary}
                        </p>
                        <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                          <button
                            type="button"
                            onClick={() => void submitVerdict("helpful")}
                            className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 transition-colors ${
                              recorded === "helpful"
                                ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-400"
                                : "border-border hover:bg-accent hover:text-foreground"
                            }`}
                          >
                            <ThumbsUp className="h-3 w-3" />
                            Helpful
                          </button>
                          <button
                            type="button"
                            onClick={() => void submitVerdict("creepy")}
                            className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 transition-colors ${
                              recorded === "creepy"
                                ? "border-amber-500/40 bg-amber-500/15 text-amber-400"
                                : "border-border hover:bg-amber-500/15 hover:text-amber-400"
                            }`}
                            title="Lower confidence and unpin this memory"
                          >
                            <EyeOff className="h-3 w-3" />
                            Creepy
                          </button>
                          <button
                            type="button"
                            onClick={() => void submitVerdict("wrong")}
                            className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 transition-colors ${
                              recorded === "wrong"
                                ? "border-destructive/40 bg-destructive/15 text-destructive"
                                : "border-border hover:bg-destructive/15 hover:text-destructive"
                            }`}
                            title="Mark wrong and archive"
                          >
                            <ThumbsDown className="h-3 w-3" />
                            Wrong
                          </button>
                          {recorded && (
                            <span className="ml-auto text-[10px] text-muted-foreground">
                              Saved
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            <div className="space-y-2">
              <div className="font-medium text-foreground">
                Past conversation episodes ({snapshot?.episodes.length ?? 0})
              </div>
              {!snapshot || snapshot.episodes.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-3 text-muted-foreground">
                  No episodic summaries stored yet.
                </div>
              ) : (
                <div className="space-y-2">
                  {snapshot.episodes.map((ep) => (
                    <div
                      key={ep.id}
                      className={`rounded-xl border p-2.5 ${
                        highlightedMemoryId === ep.id
                          ? "border-amber-500/60 bg-amber-500/10"
                          : "border-border bg-card/70"
                      }`}
                    >
                      <div className="mb-1 flex items-center justify-between">
                        <span className="text-[10px] text-muted-foreground">
                          {formatShortDate(ep.createdAt)}
                        </span>
                        <button
                          type="button"
                          onClick={() => void onDeleteEpisode(ep.id)}
                          className="rounded p-0.5 text-muted-foreground hover:text-destructive"
                          title="Delete episode"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                      <p className="leading-relaxed text-foreground">
                        {ep.summary}
                      </p>
                      {ep.topicTags.length > 0 && (
                        <div className="mt-1.5 flex flex-wrap gap-1">
                          {ep.topicTags.map((tag) => (
                            <span
                              key={tag}
                              className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                            >
                              #{tag}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        )}
        </div>
      </div>
    </Drawer>
  );
}
