import { useState } from "react";
import type { SkillSummary, ThreadSummary } from "@anvil/protocol";
import {
  ChevronDown,
  ChevronRight,
  Hammer,
  Layers,
  MessageSquare,
  SquarePen,
  Trash2,
} from "lucide-react";

export interface SidebarProps {
  open: boolean;
  threads: readonly ThreadSummary[];
  activeThreadId: string | null;
  skills: readonly SkillSummary[];
  onSelectThread: (threadId: string) => void;
  onCreateThread: () => void;
  onDeleteThread: (threadId: string) => void;
}

export function Sidebar({
  open,
  threads,
  activeThreadId,
  skills,
  onSelectThread,
  onCreateThread,
  onDeleteThread,
}: SidebarProps) {
  const [skillsOpen, setSkillsOpen] = useState(false);

  if (!open) {
    return null;
  }

  return (
    <aside className="flex h-full w-64 shrink-0 flex-col border-r border-border/80 bg-sidebar">
      <div className="flex h-13 items-center justify-between px-3">
        <button
          type="button"
          onClick={onCreateThread}
          className="flex items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-accent"
        >
          <div className="flex h-6 w-6 items-center justify-center rounded-md bg-amber-500/15 text-amber-500">
            <Hammer className="h-3.5 w-3.5" />
          </div>
          <span className="text-sm font-semibold tracking-tight text-foreground">
            Anvil
          </span>
        </button>

        <button
          type="button"
          onClick={onCreateThread}
          className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title="New chat"
        >
          <SquarePen className="h-4 w-4" />
        </button>
      </div>

      <div className="flex-1 overflow-y-auto px-2 pb-3 pt-1">
        <div className="mb-1.5 px-2.5 text-[11px] font-medium text-muted-foreground/80">
          Chats
        </div>
        {threads.length === 0 ? (
          <div className="px-2.5 py-6 text-xs leading-relaxed text-muted-foreground">
            No conversations yet. Start typing to create your first thread.
          </div>
        ) : (
          <div className="space-y-0.5">
            {threads.map((thread) => {
              const isActive = thread.id === activeThreadId;
              return (
                <div
                  key={thread.id}
                  className={`group flex items-center justify-between rounded-lg px-2.5 py-2 text-[13px] transition-colors ${
                    isActive
                      ? "bg-accent font-medium text-foreground"
                      : "text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => onSelectThread(thread.id)}
                    className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  >
                    <MessageSquare className="h-3.5 w-3.5 shrink-0 opacity-60" />
                    <span className="truncate">{thread.title}</span>
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      onDeleteThread(thread.id);
                    }}
                    className="ml-1 rounded-md p-1 text-muted-foreground opacity-0 transition-opacity hover:bg-background/80 hover:text-destructive group-hover:opacity-100"
                    title="Delete chat"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {skills.length > 0 && (
        <div className="border-t border-border/80 px-2 py-2">
          <button
            type="button"
            onClick={() => setSkillsOpen((prev) => !prev)}
            className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <span className="flex items-center gap-2">
              <Layers className="h-3.5 w-3.5" />
              <span>Loaded skills</span>
              <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px]">
                {skills.length}
              </span>
            </span>
            {skillsOpen ? (
              <ChevronDown className="h-3.5 w-3.5" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5" />
            )}
          </button>

          {skillsOpen && (
            <div className="mt-1.5 space-y-1 px-2 pb-1">
              {skills.map((skill) => (
                <div
                  key={skill.name}
                  title={skill.description}
                  className="rounded-md bg-muted/60 px-2 py-1 text-[11px] text-muted-foreground"
                >
                  <div className="font-mono font-medium text-foreground/90">
                    {skill.name}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </aside>
  );
}
