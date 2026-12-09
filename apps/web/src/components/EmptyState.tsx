import type { ReactNode } from "react";
import {
  ArrowUpLeft,
  BookOpen,
  GitCompareArrows,
  Hammer,
  Search,
  SquarePen,
  type LucideIcon,
} from "lucide-react";

export interface StarterPrompt {
  title: string;
  prompt: string;
  description?: string;
  icon?: LucideIcon;
}

export const STARTER_PROMPTS: readonly StarterPrompt[] = [
  {
    title: "Research with sources",
    description: "Find out what changed in Bun",
    icon: Search,
    prompt:
      "What changed in the Bun test runner recently? Summarize the most useful changes and cite the official docs.",
  },
  {
    title: "Explain a hard idea",
    description: "See how event sourcing works",
    icon: BookOpen,
    prompt:
      "Explain how an event-sourced turn engine works, using a small concrete example and plain language.",
  },
  {
    title: "Compare two options",
    description: "Weigh SQLite and Postgres",
    icon: GitCompareArrows,
    prompt:
      "Compare SQLite and Postgres for a local-first desktop app. Give a short table and a clear recommendation.",
  },
  {
    title: "Sharpen my writing",
    description: "Turn rough notes into an update",
    icon: SquarePen,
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
    <div className="flex min-h-0 flex-1 flex-col items-center overflow-y-auto px-4 py-8 sm:pb-16 sm:pt-10">
      <div className="my-auto w-full max-w-[var(--content-width)]">
        <div className="mb-7 text-center sm:mb-9">
          <div className="anvil-brand-mark mx-auto mb-5 flex size-12 items-center justify-center rounded-2xl shadow-[var(--shadow-glass)] sm:size-14">
            <Hammer aria-hidden="true" className="size-5 sm:size-6" strokeWidth={1.7} />
          </div>
          <h1 className="text-[clamp(1.85rem,4vw,3.25rem)] font-semibold leading-[1.08] tracking-[-0.055em] text-foreground">
            What are you working on?
          </h1>
          <p className="mx-auto mt-3 max-w-md text-sm leading-relaxed text-muted-foreground sm:text-[15px]">
            Explore a question, compare ideas, or bring a draft.
          </p>
        </div>

        {composer}

        <section aria-labelledby="anvil-starters-title" className="mt-6 sm:mt-7">
          <h2 id="anvil-starters-title" className="mb-2.5 px-1 text-xs font-medium text-muted-foreground">
            Start with an example
          </h2>
          <p id="anvil-starters-hint" className="sr-only">
            Choosing an example fills the message box so you can edit it before sending.
          </p>
          <div className="grid gap-2 min-[520px]:grid-cols-2">
            {prompts.map(({ title, description, prompt, icon: Icon }) => (
              <button
                key={title}
                type="button"
                onClick={() => onPickPrompt(prompt)}
                aria-describedby="anvil-starters-hint"
                className="group flex min-w-0 items-center gap-3 rounded-2xl border border-border/85 bg-card/75 px-3 py-2.5 text-left transition-colors hover:border-brand/40 hover:bg-accent"
              >
                {Icon && (
                  <span className="flex size-8 shrink-0 items-center justify-center rounded-xl bg-brand/10 text-brand">
                    <Icon aria-hidden="true" className="size-4" />
                  </span>
                )}
                <span className="min-w-0 flex-1">
                  <span className="block text-[13px] font-semibold text-foreground">
                    {title}
                  </span>
                  <span className="mt-0.5 block line-clamp-2 text-xs leading-snug text-muted-foreground">
                    {description ?? prompt}
                  </span>
                </span>
                <ArrowUpLeft
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-muted-foreground transition-colors group-hover:text-brand"
                />
              </button>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}
