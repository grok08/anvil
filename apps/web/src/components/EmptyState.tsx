import type { ReactNode } from "react";
import { ArrowUpRight, Hammer, Sparkles } from "lucide-react";

export interface StarterPrompt {
  title: string;
  prompt: string;
}

export const STARTER_PROMPTS: readonly StarterPrompt[] = [
  {
    title: "Research with sources",
    prompt:
      "What changed in the Bun test runner recently? Summarize the most useful changes and cite the official docs.",
  },
  {
    title: "Explain a hard idea",
    prompt:
      "Explain how an event-sourced turn engine works, using a small concrete example and plain language.",
  },
  {
    title: "Compare two options",
    prompt:
      "Compare SQLite and Postgres for a local-first desktop app. Give a short table and a clear recommendation.",
  },
  {
    title: "Sharpen my writing",
    prompt:
      "Rewrite these rough notes as a concise project update with a clear next step: we shipped the new composer, fixed the draft bug, and still need to test mobile.",
  },
];

export interface EmptyStateProps {
  composer: ReactNode;
  prompts?: readonly StarterPrompt[];
  onPickPrompt: (prompt: string) => void;
}

export function EmptyState({
  composer,
  prompts = STARTER_PROMPTS,
  onPickPrompt,
}: EmptyStateProps) {
  return (
    <div className="flex flex-1 flex-col items-center overflow-y-auto px-4 pb-16 pt-[max(2rem,8vh)]">
      <div className="w-full max-w-[var(--content-width)]">
        <div className="mb-7 text-center">
          <div className="mx-auto mb-4 flex h-11 w-11 items-center justify-center rounded-2xl border border-border bg-card shadow-[var(--shadow-card)]">
            <Hammer className="h-5 w-5 text-amber-500" />
          </div>
          <h1 className="font-serif text-[1.75rem] font-semibold leading-tight tracking-[-0.015em] text-foreground sm:text-[2rem]">
            What do you want to understand?
          </h1>
          <p className="mx-auto mt-2 max-w-lg text-sm leading-relaxed text-muted-foreground sm:text-[15px]">
            Ask anything. Anvil answers with clear steps, visible sources, and
            memory you control.
          </p>
        </div>

        {composer}

        <div className="mt-6">
          <div className="mb-2 flex items-center justify-center gap-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
            <Sparkles className="h-3 w-3 text-amber-500" />
            Start with an example
          </div>
          <div className="grid gap-2 sm:grid-cols-2">
            {prompts.map((item) => (
              <button
                key={item.title}
                type="button"
                onClick={() => onPickPrompt(item.prompt)}
                className="group flex items-start gap-2 rounded-xl border border-border/80 bg-card/70 px-3.5 py-3 text-left transition-colors hover:border-muted-foreground/35 hover:bg-card focus-visible:border-muted-foreground/50"
              >
                <span className="min-w-0 flex-1">
                  <span className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-foreground">
                      {item.title}
                    </span>
                    <ArrowUpRight
                      aria-hidden="true"
                      className="h-3.5 w-3.5 shrink-0 text-muted-foreground/60 transition-colors group-hover:text-amber-500"
                    />
                  </span>
                  <span className="mt-1 block line-clamp-2 text-[13px] leading-relaxed text-muted-foreground">
                    {item.prompt}
                  </span>
                </span>
              </button>
            ))}
          </div>
          <p className="mt-3 text-center text-[11px] text-muted-foreground">
            Choosing an example fills the message box. Edit it, then press Enter
            to send.
          </p>
        </div>
      </div>
    </div>
  );
}
