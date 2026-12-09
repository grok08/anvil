import { useEffect, useRef, useState } from "react";
import type { McpServerStatus } from "@anvil/protocol";
import { Plug, RefreshCw, ShieldAlert, ShieldCheck, X } from "lucide-react";
import {
  fetchMcpServers,
  reloadMcpServers,
  updateMcpServer,
} from "../api/client.ts";

export interface McpSettingsModalProps {
  servers: readonly McpServerStatus[];
  onServersChange: (servers: McpServerStatus[]) => void;
  onClose: () => void;
}

const SAMPLE_MCP_CONFIG = `{
  "servers": {
    "filesystem": {
      "transport": "stdio",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
      "enabled": true,
      "trust": "ask"
    },
    "remote-docs": {
      "transport": "http",
      "url": "https://example.com/mcp",
      "enabled": true,
      "trust": "auto"
    }
  }
}`;

export function McpSettingsModal({
  servers,
  onServersChange,
  onClose,
}: McpSettingsModalProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const [busy, setBusy] = useState(false);
  const [updatingServer, setUpdatingServer] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    dialogRef.current?.showModal();
    void fetchMcpServers()
      .then(onServersChange)
      .catch((err) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }, [onServersChange]);

  const handleReload = async () => {
    setError(null);
    setBusy(true);
    try {
      const next = await reloadMcpServers();
      onServersChange(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handlePatch = async (
    name: string,
    patch: { enabled?: boolean; trust?: "ask" | "auto" },
  ) => {
    setError(null);
    setUpdatingServer(name);
    try {
      const next = await updateMcpServer(name, patch);
      onServersChange(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setUpdatingServer(null);
    }
  };

  return (
    <dialog
      ref={dialogRef}
      onCancel={onClose}
      aria-labelledby="mcp-settings-title"
      className="fixed inset-0 m-auto w-[min(94vw,40rem)] rounded-2xl border border-border bg-card p-5 text-foreground shadow-2xl backdrop:bg-black/60"
    >
      <div className="flex items-center justify-between border-b border-border/70 pb-3">
        <div className="flex items-center gap-2">
          <Plug className="h-4 w-4 text-amber-500" />
          <h2 id="mcp-settings-title" className="text-base font-semibold">
            MCP Servers
          </h2>
          <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
            {servers.filter((s) => s.connected).length} / {servers.length} connected
          </span>
        </div>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => void handleReload()}
            disabled={busy || updatingServer !== null}
            className="inline-flex items-center gap-1.5 rounded-lg border border-border bg-secondary px-2.5 py-1.5 text-xs font-medium text-secondary-foreground transition-colors hover:bg-accent disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} />
            Reload
          </button>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close MCP settings"
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="mt-3 rounded-xl border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive"
        >
          {error}
        </div>
      )}

      <div className="mt-4 max-h-[60vh] space-y-3 overflow-y-auto pr-1">
        {servers.length === 0 ? (
          <div className="space-y-3 rounded-xl border border-border/70 bg-muted/30 p-4 text-xs">
            <p className="font-medium text-foreground">
              No MCP servers configured yet.
            </p>
            <p className="leading-relaxed text-muted-foreground">
              Add servers to{" "}
              <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-foreground">
                ~/.anvil/mcp.json
              </code>{" "}
              (or set{" "}
              <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-foreground">
                ANVIL_MCP_CONFIG
              </code>
              ) and click <strong>Reload</strong>:
            </p>
            <pre className="overflow-x-auto rounded-lg border border-border bg-background p-3 font-mono text-[11px] leading-relaxed text-foreground/90">
              {SAMPLE_MCP_CONFIG}
            </pre>
          </div>
        ) : (
          servers.map((server) => {
            const isUpdating = updatingServer === server.name;
            return (
              <div
                key={server.name}
                className="rounded-xl border border-border/80 bg-background/60 p-3.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-sm font-semibold text-foreground">
                      {server.name}
                    </span>
                    <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] uppercase text-muted-foreground">
                      {server.transport}
                    </span>
                    {!server.enabled ? (
                      <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                        Disabled
                      </span>
                    ) : server.connected ? (
                      <span className="inline-flex items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-500">
                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                        Connected · {server.toolCount} tool
                        {server.toolCount === 1 ? "" : "s"}
                      </span>
                    ) : (
                      <span className="rounded bg-destructive/15 px-1.5 py-0.5 text-[10px] font-medium text-destructive">
                        Error
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-2">
                    <label className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                      {server.trust === "auto" ? (
                        <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" />
                      ) : (
                        <ShieldAlert className="h-3.5 w-3.5 text-amber-500" />
                      )}
                      <select
                        aria-label={`Trust policy for ${server.name}`}
                        value={server.trust}
                        disabled={isUpdating || busy}
                        onChange={(e) =>
                          void handlePatch(server.name, {
                            trust: e.target.value as "ask" | "auto",
                          })
                        }
                        className="rounded-lg border border-border bg-card px-2 py-1 text-xs text-foreground focus:outline-none"
                      >
                        <option value="ask">Ask before writes</option>
                        <option value="auto">Auto-allow</option>
                      </select>
                    </label>

                    <button
                      type="button"
                      disabled={isUpdating || busy}
                      onClick={() =>
                        void handlePatch(server.name, {
                          enabled: !server.enabled,
                        })
                      }
                      className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors disabled:opacity-50 ${
                        server.enabled
                          ? "border-border bg-secondary text-secondary-foreground hover:bg-accent"
                          : "border-amber-500/40 bg-amber-500/15 text-amber-500 hover:bg-amber-500/25"
                      }`}
                    >
                      {server.enabled ? "Disable" : "Enable"}
                    </button>
                  </div>
                </div>

                {server.error && (
                  <p className="mt-2 rounded-lg border border-destructive/25 bg-destructive/10 px-2.5 py-1.5 font-mono text-[11px] text-destructive">
                    {server.error}
                  </p>
                )}

                {server.tools.length > 0 && (
                  <div className="mt-2.5 flex flex-wrap gap-1.5">
                    {server.tools.map((toolName) => (
                      <span
                        key={toolName}
                        className="rounded-md border border-border/70 bg-muted/60 px-2 py-0.5 font-mono text-[11px] text-foreground/85"
                      >
                        {toolName}
                      </span>
                    ))}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </dialog>
  );
}
