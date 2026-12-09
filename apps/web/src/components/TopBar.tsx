import { useEffect, useMemo, useRef, useState } from "react";
import { fetchProviderAuth } from "../api/client.ts";
import { useFontPreferences } from "../hooks/useFontPreferences.ts";
import { AppearanceSettings } from "./AppearanceSettings.tsx";
import { CopilotConnection } from "./CopilotConnection.tsx";
import { McpSettingsModal } from "./McpSettingsModal.tsx";
import type {
  McpServerStatus,
  ModelProfile,
  ProviderQuotaSummary,
  ThreadMemoryMode,
} from "@anvil/protocol";
import {
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  Cpu,
  EyeOff,
  Gauge,
  Moon,
  PanelLeft,
  PanelLeftClose,
  Plug,
  Search,
  Settings2,
  Shield,
  Sparkles,
  Sun,
  UserRound,
} from "lucide-react";

export interface TopBarProps {
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  models: readonly ModelProfile[];
  selectedModelId: string;
  onSelectModel: (modelId: string) => void;
  memoryMode: ThreadMemoryMode;
  onChangeMemoryMode: (mode: ThreadMemoryMode) => void;
  memoryInspectorOpen: boolean;
  activeMemoryCount: number;
  onToggleMemoryInspector: () => void;
  mcpServers: readonly McpServerStatus[];
  onMcpServersChange: (servers: McpServerStatus[]) => void;
  quota: ProviderQuotaSummary | null;
  darkMode: boolean;
  onToggleTheme: () => void;
}

function formatModelLabel(id: string): { title: string; provider: string } {
  if (id === "auto") {
    return { title: "Auto", provider: "hybrid" };
  }
  const slash = id.indexOf("/");
  const provider = slash > 0 ? id.slice(0, slash) : "local";
  const rawName = slash > 0 ? id.slice(slash + 1) : id;
  const title = rawName
    .split("-")
    .map((part) => {
      if (part === "glm") return "GLM";
      if (part === "gpt") return "GPT";
      if (part === "hy4") return "HY4";
      if (/^v?\d/.test(part)) return part;
      return part.charAt(0).toUpperCase() + part.slice(1);
    })
    .join(" ");
  return { title, provider };
}

function formatContext(window: number): string {
  if (window >= 1000) {
    return `${Math.round(window / 1000)}k context`;
  }
  return `${window} context`;
}

const providerLabels: Record<string, string> = {
  "github-copilot": "GitHub Copilot",
  "opencode-go": "OpenCode Go",
};

function QuotaMeterRow({
  label,
  percent,
  resetsAt,
}: {
  label: string;
  percent: number;
  resetsAt: string;
}) {
  const clamped = Math.max(0, Math.min(100, Math.round(percent)));
  const resetDate = new Date(resetsAt);
  const resetLabel = Number.isNaN(resetDate.getTime())
    ? ""
    : resetDate.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

  return (
    <div className="space-y-1.5">
      <div className="flex items-center justify-between gap-2 text-xs">
        <span className="text-muted-foreground">{label}</span>
        <span className="font-mono text-foreground">
          {clamped}% used{resetLabel ? ` · resets ${resetLabel}` : ""}
        </span>
      </div>
      <div
        role="meter"
        aria-label={`${label} quota used`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={clamped}
        className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
      >
        <div
          className={`h-full rounded-full transition-all ${
            clamped > 85 ? "bg-destructive" : "bg-brand"
          }`}
          style={{ width: `${clamped}%` }}
        />
      </div>
    </div>
  );
}

const MEMORY_MODE_OPTIONS: ReadonlyArray<{
  mode: ThreadMemoryMode;
  label: string;
  description: string;
}> = [
  {
    mode: "full",
    label: "Memory on",
    description: "Uses relevant memories here and learns updates from this chat.",
  },
  {
    mode: "read_only",
    label: "Read-only",
    description: "Uses existing memory, but never saves anything new.",
  },
  {
    mode: "incognito",
    label: "Incognito",
    description: "No personal memory is read or saved for this chat.",
  },
];

export function TopBar({
  sidebarOpen,
  onToggleSidebar,
  models,
  selectedModelId,
  onSelectModel,
  memoryMode,
  onChangeMemoryMode,
  memoryInspectorOpen,
  activeMemoryCount,
  onToggleMemoryInspector,
  mcpServers,
  onMcpServersChange,
  quota,
  darkMode,
  onToggleTheme,
}: TopBarProps) {
  const [modelOpen, setModelOpen] = useState(false);
  const [memoryOpen, setMemoryOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [appearanceOpen, setAppearanceOpen] = useState(false);
  const [copilotOpen, setCopilotOpen] = useState(false);
  const [mcpOpen, setMcpOpen] = useState(false);
  const [copilotConnected, setCopilotConnected] = useState(false);
  const [modelQuery, setModelQuery] = useState("");
  const fontPreferences = useFontPreferences();

  useEffect(() => {
    let mounted = true;
    void fetchProviderAuth()
      .then((providers) => {
        if (mounted) {
          setCopilotConnected(
            providers.some(
              (entry) =>
                entry.provider === "github-copilot" && entry.connected,
            ),
          );
        }
      })
      .catch(() => {});
    return () => {
      mounted = false;
    };
  }, []);

  const modelMenuRef = useRef<HTMLDivElement>(null);
  const memoryMenuRef = useRef<HTMLDivElement>(null);
  const memoryTriggerRef = useRef<HTMLButtonElement>(null);
  const settingsMenuRef = useRef<HTMLDivElement>(null);
  const settingsTriggerRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!modelOpen) {
      setModelQuery("");
    }
  }, [modelOpen]);

  useEffect(() => {
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (modelMenuRef.current && !modelMenuRef.current.contains(target)) {
        setModelOpen(false);
      }
      if (memoryMenuRef.current && !memoryMenuRef.current.contains(target)) {
        setMemoryOpen(false);
      }
      if (
        settingsMenuRef.current &&
        !settingsMenuRef.current.contains(target)
      ) {
        setSettingsOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setModelOpen(false);
        setMemoryOpen(false);
        setSettingsOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, []);

  const activeLabel = formatModelLabel(selectedModelId);
  const modelGroups = useMemo(
    () => Map.groupBy(models, (profile) => profile.provider),
    [models],
  );
  const connectedMcpCount = mcpServers.filter((server) => server.connected).length;
  const memoryLabel =
    MEMORY_MODE_OPTIONS.find((option) => option.mode === memoryMode)?.label ??
    "Memory";

  const filteredModels = useMemo(() => {
    const needle = modelQuery.trim().toLowerCase();
    if (!needle) {
      return models;
    }
    return models.filter((profile) => {
      const formatted = formatModelLabel(profile.id);
      return (
        profile.id.toLowerCase().includes(needle) ||
        formatted.title.toLowerCase().includes(needle) ||
        (providerLabels[profile.provider] ?? profile.provider)
          .toLowerCase()
          .includes(needle)
      );
    });
  }, [modelQuery, models]);
  const filteredGroups = useMemo(
    () => Map.groupBy(filteredModels, (profile) => profile.provider),
    [filteredModels],
  );

  const closeMenus = () => {
    setModelOpen(false);
    setMemoryOpen(false);
    setSettingsOpen(false);
  };

  return (
    <header className="anvil-toolbar relative z-30 mx-2 mt-2 flex h-12 shrink-0 items-center gap-1.5 rounded-[1.25rem] px-1.5 sm:mx-3 sm:mt-3 sm:px-2">
      {appearanceOpen && (
        <AppearanceSettings
          {...fontPreferences}
          darkMode={darkMode}
          onToggleTheme={onToggleTheme}
          onClose={() => {
            setAppearanceOpen(false);
            settingsTriggerRef.current?.focus();
          }}
        />
      )}
      {copilotOpen && (
        <CopilotConnection
          connected={copilotConnected}
          onClose={() => setCopilotOpen(false)}
          onChange={setCopilotConnected}
        />
      )}
      {mcpOpen && (
        <McpSettingsModal
          servers={mcpServers}
          onServersChange={onMcpServersChange}
          onClose={() => setMcpOpen(false)}
        />
      )}

      <div className="flex min-w-0 flex-1 items-center gap-1">
        <button
          type="button"
          onClick={onToggleSidebar}
          aria-label={sidebarOpen ? "Collapse sidebar" : "Open sidebar"}
          aria-expanded={sidebarOpen}
          className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={sidebarOpen ? "Collapse sidebar" : "Open sidebar"}
        >
          {sidebarOpen ? (
            <PanelLeftClose className="h-4 w-4" />
          ) : (
            <PanelLeft className="h-4 w-4" />
          )}
        </button>

        {!sidebarOpen && (
          <span className="hidden shrink-0 text-sm font-semibold tracking-tight text-foreground sm:inline">
            Anvil
          </span>
        )}

        <div className="relative min-w-0" ref={modelMenuRef}>
          <button
            type="button"
            onClick={() => {
              setModelOpen((prev) => !prev);
              setMemoryOpen(false);
              setSettingsOpen(false);
            }}
            aria-haspopup="menu"
            aria-expanded={modelOpen}
            title={selectedModelId === "auto" ? "Auto model" : selectedModelId}
            className="inline-flex h-9 min-w-0 max-w-full items-center gap-1.5 rounded-xl px-2 text-sm font-medium text-foreground transition-colors hover:bg-accent aria-expanded:bg-accent"
          >
            <span className="truncate">{activeLabel.title}</span>
            <span className="hidden rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground md:inline">
              {activeLabel.provider}
            </span>
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          </button>

          {modelOpen && (
            <div
              role="menu"
              aria-label="Choose model"
              className="anvil-glass anvil-glass-popover absolute left-0 top-full mt-2.5 flex max-h-[min(72dvh,34rem)] w-[min(92vw,23rem)] flex-col overflow-hidden rounded-2xl max-sm:fixed max-sm:inset-x-2 max-sm:top-16 max-sm:mt-0 max-sm:w-auto"
            >
              <div className="border-b border-border/70 px-3 py-2.5">
                <div className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                  Model
                </div>
                {models.length > 5 && (
                  <div className="relative mt-1.5">
                    <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
                    <input
                      type="search"
                      value={modelQuery}
                      onChange={(event) => setModelQuery(event.target.value)}
                      placeholder="Search models"
                      aria-label="Search models"
                      className="h-8 w-full rounded-lg border border-border bg-background pl-8 pr-2 text-xs text-foreground placeholder:text-muted-foreground focus:outline-none"
                    />
                  </div>
                )}
              </div>

              <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
                <button
                  type="button"
                  role="menuitemradio"
                  aria-checked={selectedModelId === "auto"}
                  className={`flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors ${
                    selectedModelId === "auto"
                      ? "bg-accent text-foreground"
                      : "text-foreground/85 hover:bg-accent/60"
                  }`}
                  onClick={() => {
                    onSelectModel("auto");
                    setModelOpen(false);
                  }}
                >
                  <span>
                    <span className="flex items-center gap-1.5 text-xs font-semibold">
                      Auto
                      <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground">
                        recommended
                      </span>
                    </span>
                    <span className="mt-0.5 block text-[11px] leading-snug text-muted-foreground">
                      Picks a suitable available model for each request.
                    </span>
                  </span>
                  {selectedModelId === "auto" && (
                    <Check className="mt-0.5 h-4 w-4 shrink-0 text-brand" />
                  )}
                </button>

                <button
                  type="button"
                  role="menuitem"
                  className="mt-0.5 flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-left text-xs text-muted-foreground transition-colors hover:bg-accent/60 hover:text-foreground"
                  onClick={() => {
                    setModelOpen(false);
                    setCopilotOpen(true);
                  }}
                >
                  <span className="inline-flex items-center gap-1.5">
                    <UserRound className="h-3.5 w-3.5" />
                    {copilotConnected
                      ? "GitHub Copilot connected"
                      : "Connect GitHub Copilot"}
                  </span>
                  {copilotConnected && (
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                  )}
                </button>

                {filteredModels.length === 0 ? (
                  <p className="px-2.5 py-4 text-xs text-muted-foreground">
                    No models match “{modelQuery}”.
                  </p>
                ) : (
                  Array.from(filteredGroups, ([provider, profiles]) => (
                    <section key={provider} className="mt-1">
                      <h3 className="px-2.5 pb-1 pt-2 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                        {providerLabels[provider] ?? provider}
                      </h3>
                      <div className="space-y-0.5">
                        {profiles.map((profile) => {
                          const formatted = formatModelLabel(profile.id);
                          const isSelected = profile.id === selectedModelId;
                          const unavailable =
                            provider === "github-copilot" && !copilotConnected;
                          return (
                            <button
                              key={profile.id}
                              type="button"
                              role="menuitemradio"
                              aria-checked={isSelected}
                              disabled={unavailable}
                              onClick={() => {
                                onSelectModel(profile.id);
                                setModelOpen(false);
                              }}
                              className={`flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-55 ${
                                isSelected
                                  ? "bg-accent text-foreground"
                                  : "text-foreground/85 hover:bg-accent/60"
                              }`}
                            >
                              <span className="min-w-0">
                                <span className="flex items-center gap-1.5 text-xs font-medium">
                                  <span className="truncate">
                                    {formatted.title}
                                  </span>
                                  {profile.capabilities.nativeReasoning && (
                                    <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-brand/15 px-1.5 py-0.5 text-[10px] font-normal text-brand">
                                      <Sparkles className="h-2.5 w-2.5" />
                                      reasoning
                                    </span>
                                  )}
                                </span>
                                <span className="mt-0.5 flex items-center gap-1.5 text-[11px] text-muted-foreground">
                                  <Cpu className="h-2.5 w-2.5" />
                                  {formatContext(profile.contextWindow)}
                                  {unavailable && (
                                    <>
                                      <span aria-hidden="true">·</span>
                                      <span>Connect Copilot to use</span>
                                    </>
                                  )}
                                </span>
                              </span>
                              {isSelected && (
                                <Check className="mt-0.5 h-4 w-4 shrink-0 text-brand" />
                              )}
                            </button>
                          );
                        })}
                      </div>
                    </section>
                  ))
                )}
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="flex shrink-0 items-center gap-1.5">
        <div className="relative" ref={memoryMenuRef}>
          <button
            ref={memoryTriggerRef}
            type="button"
            onClick={() => {
              setMemoryOpen((prev) => !prev);
              setModelOpen(false);
              setSettingsOpen(false);
            }}
            aria-haspopup="menu"
            aria-expanded={memoryOpen}
            aria-label={`Memory settings: ${memoryLabel}, ${activeMemoryCount} saved facts`}
            title={`Memory for this chat: ${memoryLabel}`}
            className={`inline-flex h-8 items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-colors aria-expanded:bg-accent ${
              memoryInspectorOpen
                ? "border-brand/50 bg-brand/10 text-foreground"
                : memoryMode === "incognito"
                  ? "border-violet-400/40 bg-violet-400/10 text-violet-400 hover:bg-violet-400/15"
                  : memoryMode === "read_only"
                    ? "border-sky-400/40 bg-sky-400/10 text-sky-400 hover:bg-sky-400/15"
                    : "border-transparent bg-brand/10 text-foreground hover:bg-brand/15"
            }`}
          >
            {memoryMode === "incognito" ? (
              <EyeOff className="h-4 w-4" />
            ) : memoryMode === "read_only" ? (
              <Shield className="h-4 w-4" />
            ) : (
              <Brain className="h-4 w-4 text-brand" />
            )}
            <span className="hidden sm:inline">{memoryLabel}</span>
            <span className="rounded-full bg-brand/10 px-1.5 py-0.5 font-mono text-[10px] text-foreground">
              {activeMemoryCount}
            </span>
            <ChevronDown className="h-3 w-3 opacity-70" />
          </button>

          {memoryOpen && (
            <div
              role="menu"
              aria-label="Memory settings"
              className="anvil-glass anvil-glass-popover absolute right-0 top-full mt-2.5 max-h-[calc(100dvh-5rem)] w-[min(92vw,19rem)] overflow-y-auto rounded-2xl p-1.5 max-sm:fixed max-sm:inset-x-2 max-sm:top-16 max-sm:mt-0 max-sm:w-auto"
            >
              <div className="px-2.5 pb-1 pt-1.5">
                <div className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                  Memory for this chat
                </div>
                <p className="mt-1 text-[11px] leading-snug text-muted-foreground">
                  Memory is personal to you. This setting applies to this
                  conversation only.
                </p>
              </div>
              <div className="space-y-0.5">
                {MEMORY_MODE_OPTIONS.map((option) => {
                  const selected = option.mode === memoryMode;
                  return (
                    <button
                      key={option.mode}
                      type="button"
                      role="menuitemradio"
                      aria-checked={selected}
                      onClick={() => {
                        onChangeMemoryMode(option.mode);
                        setMemoryOpen(false);
                      }}
                      className={`flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors ${
                        selected
                          ? "bg-accent text-foreground"
                          : "text-foreground/85 hover:bg-accent/60"
                      }`}
                    >
                      <span>
                        <span className="text-xs font-medium">
                          {option.label}
                        </span>
                        <span className="mt-0.5 block text-[11px] leading-snug text-muted-foreground">
                          {option.description}
                        </span>
                      </span>
                      {selected && (
                        <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand" />
                      )}
                    </button>
                  );
                })}
              </div>

              <div className="mt-1 border-t border-border/70 px-2.5 pb-1.5 pt-2">
                <p className="text-[11px] leading-snug text-muted-foreground">
                  {activeMemoryCount} saved{" "}
                  {activeMemoryCount === 1 ? "fact" : "facts"} in your profile.
                  The count is everything Anvil could draw on, not everything
                  used in this answer.
                </p>
                <button
                  type="button"
                  onClick={() => {
                    memoryTriggerRef.current?.focus();
                    setMemoryOpen(false);
                    onToggleMemoryInspector();
                  }}
                  className="mt-2 inline-flex w-full items-center justify-center gap-1.5 rounded-lg border border-border bg-card px-2.5 py-1.5 text-xs font-medium text-foreground transition-colors hover:bg-accent"
                >
                  <Brain className="h-3.5 w-3.5 text-brand" />
                  Review and edit memory
                </button>
              </div>
            </div>
          )}
        </div>

        <div className="relative" ref={settingsMenuRef}>
          <button
            ref={settingsTriggerRef}
            type="button"
            onClick={() => {
              setSettingsOpen((prev) => !prev);
              setModelOpen(false);
              setMemoryOpen(false);
            }}
            aria-haspopup="menu"
            aria-expanded={settingsOpen}
            aria-label="Settings and status"
            title="Settings and status"
            className={`inline-flex h-9 w-9 items-center justify-center rounded-lg transition-colors ${
              settingsOpen
                ? "bg-accent text-foreground"
                : "text-muted-foreground hover:bg-accent hover:text-foreground"
            }`}
          >
            <Settings2 className="h-4 w-4" />
          </button>

          {settingsOpen && (
            <div
              role="menu"
              aria-label="Settings and status"
              className="anvil-glass anvil-glass-popover absolute right-0 top-full mt-2.5 max-h-[calc(100dvh-5rem)] w-[min(92vw,18rem)] overflow-y-auto rounded-2xl p-1.5 max-sm:fixed max-sm:inset-x-2 max-sm:top-16 max-sm:mt-0 max-sm:w-auto"
            >
              <div className="px-2.5 pb-1 pt-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                Connections
              </div>
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  settingsTriggerRef.current?.focus();
                  setSettingsOpen(false);
                  setMcpOpen(true);
                }}
                className="flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-left text-xs text-foreground transition-colors hover:bg-accent"
              >
                <span className="inline-flex items-center gap-2">
                  <Plug className="h-3.5 w-3.5 text-muted-foreground" />
                  MCP servers
                </span>
                <span className="text-[11px] text-muted-foreground">
                  {connectedMcpCount > 0
                    ? `${connectedMcpCount} connected`
                    : "Not configured"}
                </span>
              </button>
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  settingsTriggerRef.current?.focus();
                  setSettingsOpen(false);
                  setCopilotOpen(true);
                }}
                className="flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-left text-xs text-foreground transition-colors hover:bg-accent"
              >
                <span className="inline-flex items-center gap-2">
                  <UserRound className="h-3.5 w-3.5 text-muted-foreground" />
                  Provider connections
                </span>
                <span className="text-[11px] text-muted-foreground">
                  {copilotConnected ? "Connected" : "Connect"}
                </span>
              </button>

              {quota && (
                <>
                  <div className="mt-1 border-t border-border/70 px-2.5 pb-1 pt-2">
                    <div className="flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                      <Gauge className="h-3.5 w-3.5" />
                      OpenCode Go usage
                    </div>
                  </div>
                  <div className="space-y-2.5 px-2.5 pb-2 pt-1">
                    <QuotaMeterRow
                      label="5h rolling"
                      percent={quota.rolling.percent}
                      resetsAt={quota.rolling.resetsAt}
                    />
                    <QuotaMeterRow
                      label="Weekly"
                      percent={quota.weekly.percent}
                      resetsAt={quota.weekly.resetsAt}
                    />
                    <QuotaMeterRow
                      label="Monthly"
                      percent={quota.monthly.percent}
                      resetsAt={quota.monthly.resetsAt}
                    />
                    <p className="text-[10px] leading-snug text-muted-foreground">
                      Share of your allowance used. Details refresh when the
                      app loads.
                    </p>
                  </div>
                </>
              )}

              <div className="mt-1 border-t border-border/70 p-1">
                <button
                  type="button"
                  role="menuitem"
                  aria-haspopup="dialog"
                  onClick={() => {
                    settingsTriggerRef.current?.focus();
                    setSettingsOpen(false);
                    setAppearanceOpen(true);
                  }}
                  className="flex w-full items-center justify-between rounded-lg px-2 py-2 text-left text-xs text-foreground transition-colors hover:bg-accent"
                >
                  <span className="inline-flex items-center gap-2">
                    {darkMode ? (
                      <Sun className="h-3.5 w-3.5 text-muted-foreground" />
                    ) : (
                      <Moon className="h-3.5 w-3.5 text-muted-foreground" />
                    )}
                    Appearance
                  </span>
                  <ChevronRight aria-hidden="true" className="size-3.5 text-muted-foreground" />
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
    </header>
  );
}
