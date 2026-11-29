import { useEffect, useRef, useState } from "react";
import type { ModelProfile, ProviderQuotaSummary } from "@anvil/protocol";
import {
  Check,
  ChevronDown,
  Cpu,
  Gauge,
  Moon,
  PanelLeft,
  PanelLeftClose,
  Sparkles,
  Sun,
} from "lucide-react";

export interface TopBarProps {
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  models: readonly ModelProfile[];
  selectedModelId: string;
  onSelectModel: (modelId: string) => void;
  quota: ProviderQuotaSummary | null;
  darkMode: boolean;
  onToggleTheme: () => void;
}

function formatModelLabel(id: string): { title: string; provider: string } {
  const slash = id.indexOf("/");
  const provider = slash > 0 ? id.slice(0, slash) : "local";
  const rawName = slash > 0 ? id.slice(slash + 1) : id;
  const title = rawName
    .split("-")
    .map((part) => {
      if (part === "glm") return "GLM";
      if (part === "hy4") return "HY4";
      if (/^v?\d/.test(part)) return part;
      return part.charAt(0).toUpperCase() + part.slice(1);
    })
    .join(" ");
  return { title, provider };
}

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

export function TopBar({
  sidebarOpen,
  onToggleSidebar,
  models,
  selectedModelId,
  onSelectModel,
  quota,
  darkMode,
  onToggleTheme,
}: TopBarProps) {
  const [modelOpen, setModelOpen] = useState(false);
  const [quotaOpen, setQuotaOpen] = useState(false);
  const modelMenuRef = useRef<HTMLDivElement>(null);
  const quotaMenuRef = useRef<HTMLDivElement>(null);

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
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, []);

  const activeLabel = formatModelLabel(selectedModelId);

  return (
    <header className="sticky top-0 z-20 flex h-13 shrink-0 items-center justify-between border-b border-border/60 bg-background/85 px-3 backdrop-blur-md">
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
            <div className="absolute left-0 top-full mt-1.5 w-76 overflow-hidden rounded-xl border border-border bg-popover p-1.5 shadow-xl shadow-black/25">
              <div className="px-2.5 py-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                Select model
              </div>
              <div className="space-y-0.5">
                {models.map((profile) => {
                  const formatted = formatModelLabel(profile.id);
                  const isSelected = profile.id === selectedModelId;
                  return (
                    <button
                      key={profile.id}
                      type="button"
                      onClick={() => {
                        onSelectModel(profile.id);
                        setModelOpen(false);
                      }}
                      className={`flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-left transition-colors ${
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
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="flex items-center gap-1.5">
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
