import { useEffect, useRef, useState } from "react";
import { fetchProviderAuth } from "../api/client.ts";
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
  Cpu,
  EyeOff,
  Gauge,
  Moon,
  PanelLeft,
  PanelLeftClose,
  Plug,
  Shield,
  Sparkles,
  Sun,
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
      <div className="flex items-center justify-between text-xs">
        <span className="text-muted-foreground">{label}</span>
        <span className="font-mono text-foreground">
          {clamped}%{resetLabel ? ` · resets ${resetLabel}` : ""}
        </span>
      </div>
      <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
        <div
          className={`h-full rounded-full transition-all ${
            clamped > 85 ? "bg-destructive" : "bg-amber-500"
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
    label: "Memory On",
    description: "Curates relevant memories and learns updates from this thread.",
  },
  {
    mode: "read_only",
    label: "Read-Only",
    description: "Applies existing memory without saving anything new.",
  },
  {
    mode: "incognito",
    label: "Incognito",
    description: "No personal memory read or saved on this thread.",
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
  const [quotaOpen, setQuotaOpen] = useState(false);
  const [memoryModeOpen, setMemoryModeOpen] = useState(false);
  const [copilotOpen, setCopilotOpen] = useState(false);
  const [mcpOpen, setMcpOpen] = useState(false);
  const [copilotConnected, setCopilotConnected] = useState(false);
  useEffect(() => {
    let mounted = true;
    void fetchProviderAuth().then((providers) => {
      if (mounted) setCopilotConnected(providers.some((entry) =>
        entry.provider === "github-copilot" && entry.connected,
      ));
    }).catch(() => {});
    return () => { mounted = false; };
  }, []);
  const modelMenuRef = useRef<HTMLDivElement>(null);
  const quotaMenuRef = useRef<HTMLDivElement>(null);
  const memoryMenuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onPointerDown = (event: MouseEvent) => {
      if (
        modelMenuRef.current &&
        !modelMenuRef.current.contains(event.target as Node)
      ) {
        setModelOpen(false);
      }
      if (
        quotaMenuRef.current &&
        !quotaMenuRef.current.contains(event.target as Node)
      ) {
        setQuotaOpen(false);
      }
      if (
        memoryMenuRef.current &&
        !memoryMenuRef.current.contains(event.target as Node)
      ) {
        setMemoryModeOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, []);

  const activeLabel = formatModelLabel(selectedModelId);
  const modelGroups = Map.groupBy(models, (profile) => profile.provider);
  const connectedMcpCount = mcpServers.filter((s) => s.connected).length;

  return (
    <header className="sticky top-0 z-20 flex h-13 shrink-0 items-center justify-between border-b border-border/60 bg-background/85 px-3 backdrop-blur-md">
      {copilotOpen && (
        <CopilotConnection connected={copilotConnected} onClose={() => setCopilotOpen(false)}
          onChange={setCopilotConnected} />
      )}
      {mcpOpen && (
        <McpSettingsModal
          servers={mcpServers}
          onServersChange={onMcpServersChange}
          onClose={() => setMcpOpen(false)}
        />
      )}
      <div className="flex items-center gap-2">
        <button
          type="button"
          onClick={onToggleSidebar}
          className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={sidebarOpen ? "Collapse sidebar" : "Open sidebar"}
        >
          {sidebarOpen ? (
            <PanelLeftClose className="h-4 w-4" />
          ) : (
            <PanelLeft className="h-4 w-4" />
          )}
        </button>

        <div className="relative" ref={modelMenuRef}>
          <button
            type="button"
            onClick={() => {
              setModelOpen((prev) => !prev);
              setQuotaOpen(false);
            }}
            className="inline-flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-sm font-medium text-foreground transition-colors hover:bg-accent"
          >
            <span>{activeLabel.title}</span>
            <span className="hidden rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground sm:inline">
              {activeLabel.provider}
            </span>
            <ChevronDown className="h-3.5 w-3.5 text-muted-foreground" />
          </button>

          {modelOpen && (
            <div className="absolute left-0 top-full mt-1.5 max-h-[70vh] w-76 overflow-y-auto rounded-xl border border-border bg-popover p-1.5 shadow-xl shadow-black/25">
              <div className="px-2.5 py-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                Select model
              </div>
              <div className="space-y-0.5">
                <button
                  type="button"
                  className={`flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-left text-xs transition-colors ${
                    selectedModelId === "auto"
                      ? "bg-accent text-foreground"
                      : "text-foreground/85 hover:bg-accent/60"
                  }`}
                  aria-pressed={selectedModelId === "auto"}
                  onClick={() => { onSelectModel("auto"); setModelOpen(false); }}>
                  <div className="flex items-center gap-1.5">
                    <span className="font-medium">Auto</span>
                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                      hybrid
                    </span>
                  </div>
                  {selectedModelId === "auto" && (
                    <Check className="h-4 w-4 shrink-0 text-amber-500" />
                  )}
                </button>
                <button type="button" className="w-full rounded-lg px-2.5 py-2 text-left text-xs hover:bg-accent"
                  onClick={() => { setModelOpen(false); setCopilotOpen(true); }}>
                  {copilotConnected ? "GitHub Copilot · Connected" : "Connect GitHub Copilot"}
                </button>
                {Array.from(modelGroups, ([provider, profiles]) => (
                  <section key={provider}>
                    <h3 className="px-2.5 pt-2 text-xs font-medium text-muted-foreground">
                      {providerLabels[provider] ?? provider}
                    </h3>
                    {profiles.map((profile) => {
                  const formatted = formatModelLabel(profile.id);
                  const isSelected = profile.id === selectedModelId;
                  return (
                    <button
                      key={profile.id}
                      type="button"
                      disabled={provider === "github-copilot" && !copilotConnected}
                      onClick={() => {
                        onSelectModel(profile.id);
                        setModelOpen(false);
                      }}
                      className={`flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-left transition-colors disabled:opacity-50 ${
                        isSelected
                          ? "bg-accent text-foreground"
                          : "text-foreground/85 hover:bg-accent/60"
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 text-xs font-medium">
                          <span className="truncate">{formatted.title}</span>
                          {profile.capabilities.nativeReasoning && (
                            <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-normal text-amber-500">
                              <Sparkles className="h-2.5 w-2.5" />
                              reasoning
                            </span>
                          )}
                        </div>
                        <div className="mt-0.5 flex items-center gap-2 text-[11px] text-muted-foreground">
                          <span>{formatted.provider}</span>
                          <span>·</span>
                          <span className="inline-flex items-center gap-1 font-mono">
                            <Cpu className="h-2.5 w-2.5" />
                            {Math.round(profile.contextWindow / 1000)}k ctx
                          </span>
                        </div>
                      </div>
                      {isSelected && (
                        <Check className="h-4 w-4 shrink-0 text-amber-500" />
                      )}
                    </button>
                  );
                    })}
                  </section>
                ))}
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="flex items-center gap-1.5">
        <div className="relative" ref={memoryMenuRef}>
          <button
            type="button"
            onClick={() => {
              setMemoryModeOpen((prev) => !prev);
              setQuotaOpen(false);
              setModelOpen(false);
            }}
            className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs transition-colors hover:bg-accent hover:text-foreground ${
              memoryMode === "incognito"
                ? "border-violet-500/40 bg-violet-500/10 text-violet-400"
                : memoryMode === "read_only"
                  ? "border-sky-500/40 bg-sky-500/10 text-sky-400"
                  : "border-border/70 bg-card/60 text-muted-foreground"
            }`}
            title="Thread memory mode"
          >
            {memoryMode === "incognito" ? (
              <EyeOff className="h-3.5 w-3.5" />
            ) : memoryMode === "read_only" ? (
              <Shield className="h-3.5 w-3.5" />
            ) : (
              <Brain className="h-3.5 w-3.5 text-amber-500" />
            )}
            <span className="hidden sm:inline">
              {
                MEMORY_MODE_OPTIONS.find((opt) => opt.mode === memoryMode)
                  ?.label
              }
            </span>
            <ChevronDown className="h-3 w-3 opacity-70" />
          </button>

          {memoryModeOpen && (
            <div className="absolute right-0 top-full mt-1.5 w-64 space-y-1 rounded-xl border border-border bg-popover p-1.5 shadow-xl shadow-black/25">
              <div className="px-2.5 py-1 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                Thread memory mode
              </div>
              {MEMORY_MODE_OPTIONS.map((opt) => {
                const selected = opt.mode === memoryMode;
                return (
                  <button
                    key={opt.mode}
                    type="button"
                    onClick={() => {
                      onChangeMemoryMode(opt.mode);
                      setMemoryModeOpen(false);
                    }}
                    className={`flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors ${
                      selected
                        ? "bg-accent text-foreground"
                        : "text-foreground/85 hover:bg-accent/60"
                    }`}
                  >
                    <div>
                      <div className="text-xs font-medium">{opt.label}</div>
                      <div className="mt-0.5 text-[11px] leading-snug text-muted-foreground">
                        {opt.description}
                      </div>
                    </div>
                    {selected && (
                      <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-500" />
                    )}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <button
          type="button"
          onClick={() => {
            setMcpOpen(true);
            setModelOpen(false);
            setQuotaOpen(false);
            setMemoryModeOpen(false);
          }}
          className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs transition-colors ${
            connectedMcpCount > 0
              ? "border-emerald-500/40 bg-emerald-500/10 text-emerald-500 hover:bg-emerald-500/20"
              : "border-border/70 bg-card/60 text-muted-foreground hover:bg-accent hover:text-foreground"
          }`}
          title="Configure MCP servers"
        >
          <Plug className="h-3.5 w-3.5" />
          <span className="hidden md:inline">MCP</span>
          {connectedMcpCount > 0 && (
            <span className="rounded bg-emerald-500/20 px-1 py-0.25 font-mono text-[10px] font-semibold">
              {connectedMcpCount}
            </span>
          )}
        </button>

        <button
          type="button"
          onClick={onToggleMemoryInspector}
          className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs transition-colors ${
            memoryInspectorOpen
              ? "border-amber-500/50 bg-amber-500/15 text-amber-500"
              : "border-border/70 bg-card/60 text-muted-foreground hover:bg-accent hover:text-foreground"
          }`}
          title="Open Memory Inspector"
        >
          <Brain className="h-3.5 w-3.5" />
          <span className="hidden md:inline">Memory</span>
          <span className="rounded bg-muted px-1 py-0.25 font-mono text-[10px] text-foreground">
            {activeMemoryCount}
          </span>
        </button>

        {quota && (
          <div className="relative" ref={quotaMenuRef}>
            <button
              type="button"
              onClick={() => {
                setQuotaOpen((prev) => !prev);
                setModelOpen(false);
              }}
              className="inline-flex items-center gap-1.5 rounded-lg border border-border/70 bg-card/60 px-2.5 py-1 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              title="OpenCode Go usage quota"
            >
              <Gauge className="h-3.5 w-3.5 text-amber-500" />
              <span className="font-mono">
                5h {Math.round(quota.rolling.percent)}%
              </span>
            </button>

            {quotaOpen && (
              <div className="absolute right-0 top-full mt-1.5 w-64 space-y-3 rounded-xl border border-border bg-popover p-3.5 shadow-xl shadow-black/25">
                <div className="text-xs font-semibold text-foreground">
                  OpenCode Go quota
                </div>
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
              </div>
            )}
          </div>
        )}

        <button
          type="button"
          onClick={onToggleTheme}
          className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={darkMode ? "Switch to light theme" : "Switch to dark theme"}
        >
          {darkMode ? (
            <Sun className="h-4 w-4" />
          ) : (
            <Moon className="h-4 w-4" />
          )}
        </button>
      </div>
    </header>
  );
}
