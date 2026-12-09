import { useEffect, useMemo, useRef, useState } from "react";
import type { Project, SkillSummary, ThreadSummary } from "@anvil/protocol";
import {
  Check,
  ChevronDown,
  ChevronRight,
  FolderKanban,
  Hammer,
  Layers,
  MessageSquare,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  SquarePen,
  Trash2,
  X,
} from "lucide-react";
import { filterThreads, groupThreadsByRecency } from "../lib/thread-groups.ts";
import { Drawer } from "./Drawer.tsx";

export interface SidebarProps {
  open: boolean;
  projects: readonly Project[];
  activeProjectId: string | null;
  threads: readonly ThreadSummary[];
  activeThreadId: string | null;
  runningThreadIds: ReadonlySet<string>;
  skills: readonly SkillSummary[];
  onClose: () => void;
  onSelectProject: (projectId: string | null) => void;
  onCreateProject: (input: {
    name: string;
    description?: string;
    customInstructions?: string;
  }) => Promise<void>;
  onUpdateProject: (
    projectId: string,
    patch: {
      name?: string;
      description?: string;
      customInstructions?: string;
    },
  ) => Promise<void>;
  onDeleteProject: (projectId: string) => Promise<void>;
  onSelectThread: (threadId: string) => void;
  onCreateThread: (projectId?: string | null) => void;
  onDeleteThread: (threadId: string) => void;
}

function formatThreadTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  if (sameDay) {
    return date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }
  return date.toLocaleDateString([], { month: "short", day: "numeric" });
}

export function Sidebar({
  open,
  projects,
  activeProjectId,
  threads,
  activeThreadId,
  runningThreadIds,
  skills,
  onClose,
  onSelectProject,
  onCreateProject,
  onUpdateProject,
  onDeleteProject,
  onSelectThread,
  onCreateThread,
  onDeleteThread,
}: SidebarProps) {
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [creatingProject, setCreatingProject] = useState(false);
  const [newName, setNewName] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newInstructions, setNewInstructions] = useState("");
  const [editingProject, setEditingProject] = useState<Project | null>(null);
  const [editName, setEditName] = useState("");
  const [editDesc, setEditDesc] = useState("");
  const [editInstructions, setEditInstructions] = useState("");
  const [saving, setSaving] = useState(false);
  const [query, setQuery] = useState("");
  const [menuThreadId, setMenuThreadId] = useState<string | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuThreadId) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        setMenuThreadId(null);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setMenuThreadId(null);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menuThreadId]);

  const projectById = useMemo(
    () => new Map(projects.map((project) => [project.id, project])),
    [projects],
  );
  const activeProject = activeProjectId
    ? projectById.get(activeProjectId)
    : undefined;

  const visibleThreads = useMemo(
    () =>
      activeProjectId
        ? threads.filter((thread) => (thread.projectId ?? null) === activeProjectId)
        : threads,
    [activeProjectId, threads],
  );
  const matchingThreads = useMemo(
    () => filterThreads(visibleThreads, query),
    [query, visibleThreads],
  );
  const groups = useMemo(
    () => groupThreadsByRecency(matchingThreads),
    [matchingThreads],
  );

  const handleCreate = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!newName.trim() || saving) return;
    setSaving(true);
    try {
      await onCreateProject({
        name: newName.trim(),
        description: newDesc.trim() || undefined,
        customInstructions: newInstructions.trim() || undefined,
      });
      setNewName("");
      setNewDesc("");
      setNewInstructions("");
      setCreatingProject(false);
    } finally {
      setSaving(false);
    }
  };

  const openEditor = (project: Project) => {
    setEditingProject(project);
    setEditName(project.name);
    setEditDesc(project.description);
    setEditInstructions(project.customInstructions);
  };

  const handleSaveEdit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!editingProject || !editName.trim() || saving) return;
    setSaving(true);
    try {
      await onUpdateProject(editingProject.id, {
        name: editName.trim(),
        description: editDesc.trim(),
        customInstructions: editInstructions.trim(),
      });
      setEditingProject(null);
    } finally {
      setSaving(false);
    }
  };

  const startNewChat = () => {
    setQuery("");
    setMenuThreadId(null);
    onCreateThread(activeProjectId);
    onClose();
  };

  return (
    <Drawer
      open={open}
      onClose={onClose}
      side="left"
      inlineQuery="(min-width: 1024px)"
      widthClass="w-[var(--rail-width)]"
      label="Chat navigation"
      hideCompactClose
    >
      <aside className="flex h-full w-full flex-col border-r border-border/80 bg-sidebar">
        <div className="flex h-14 shrink-0 items-center justify-between px-3">
          <div className="flex items-center gap-2">
            <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-amber-500/15 text-amber-500">
              <Hammer className="h-4 w-4" />
            </div>
            <span className="text-[15px] font-semibold tracking-tight text-foreground">
              Anvil
            </span>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close chat navigation"
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground lg:hidden"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="px-2.5 pb-2">
          <button
            type="button"
            onClick={startNewChat}
            className="flex w-full items-center gap-2 rounded-xl border border-border bg-card px-3 py-2.5 text-left text-sm font-semibold text-foreground shadow-sm transition-colors hover:border-muted-foreground/35 hover:bg-accent"
          >
            <SquarePen className="h-4 w-4 text-amber-500" />
            <span className="flex-1">New chat</span>
            {activeProject && (
              <span className="max-w-[8rem] truncate text-[11px] font-normal text-muted-foreground">
                in {activeProject.name}
              </span>
            )}
          </button>

          <div className="relative mt-2">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
            <input
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="Search chats"
              aria-label="Search chats"
              className="h-8 w-full rounded-lg border border-border bg-background/70 pl-8 pr-8 text-xs text-foreground placeholder:text-muted-foreground focus:border-muted-foreground/40 focus:outline-none"
            />
            {query && (
              <button
                type="button"
                onClick={() => setQuery("")}
                aria-label="Clear search"
                className="absolute right-1.5 top-1/2 inline-flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                <X className="h-3 w-3" />
              </button>
            )}
          </div>
        </div>

        <div className="flex-1 overflow-y-auto px-2 pb-3">
          <section aria-label="Projects" className="mb-3">
            <div className="mb-1 flex items-center justify-between px-2">
              <span className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                Projects
              </span>
              <button
                type="button"
                onClick={() => setCreatingProject((prev) => !prev)}
                className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                aria-expanded={creatingProject}
                title="New project"
              >
                <Plus className="h-3 w-3" />
                New
              </button>
            </div>

            {creatingProject && (
              <form
                onSubmit={(event) => void handleCreate(event)}
                className="mb-2 space-y-1.5 rounded-lg border border-border bg-card p-2 text-xs"
              >
                <input
                  type="text"
                  value={newName}
                  onChange={(event) => setNewName(event.target.value)}
                  placeholder="Project name"
                  aria-label="Project name"
                  className="w-full rounded border border-border bg-background px-2 py-1 text-xs focus:outline-none"
                  autoFocus
                />
                <input
                  type="text"
                  value={newDesc}
                  onChange={(event) => setNewDesc(event.target.value)}
                  placeholder="Short description (optional)"
                  aria-label="Project description"
                  className="w-full rounded border border-border bg-background px-2 py-1 text-[11px] focus:outline-none"
                />
                <textarea
                  rows={2}
                  value={newInstructions}
                  onChange={(event) => setNewInstructions(event.target.value)}
                  placeholder="Project instructions (optional)"
                  aria-label="Project custom instructions"
                  className="w-full resize-none rounded border border-border bg-background px-2 py-1 text-[11px] focus:outline-none"
                />
                <div className="flex justify-end gap-1">
                  <button
                    type="button"
                    onClick={() => setCreatingProject(false)}
                    className="rounded px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent"
                  >
                    Cancel
                  </button>
                  <button
                    type="submit"
                    disabled={!newName.trim() || saving}
                    className="rounded bg-amber-500 px-2 py-0.5 text-[11px] font-medium text-white disabled:opacity-50 dark:text-zinc-950"
                  >
                    Create
                  </button>
                </div>
              </form>
            )}

            {editingProject && (
              <form
                onSubmit={(event) => void handleSaveEdit(event)}
                className="mb-2 space-y-1.5 rounded-lg border border-amber-500/40 bg-card p-2 text-xs"
              >
                <div className="flex items-center justify-between">
                  <span className="text-[11px] font-medium text-foreground">
                    Edit project
                  </span>
                  <button
                    type="button"
                    onClick={() => setEditingProject(null)}
                    aria-label="Close project editor"
                    className="rounded p-0.5 text-muted-foreground hover:bg-accent"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </div>
                <input
                  type="text"
                  value={editName}
                  onChange={(event) => setEditName(event.target.value)}
                  placeholder="Project name"
                  aria-label="Project name"
                  className="w-full rounded border border-border bg-background px-2 py-1 text-xs focus:outline-none"
                />
                <input
                  type="text"
                  value={editDesc}
                  onChange={(event) => setEditDesc(event.target.value)}
                  placeholder="Description"
                  aria-label="Project description"
                  className="w-full rounded border border-border bg-background px-2 py-1 text-[11px] focus:outline-none"
                />
                <textarea
                  rows={3}
                  value={editInstructions}
                  onChange={(event) => setEditInstructions(event.target.value)}
                  placeholder="Project instructions"
                  aria-label="Project custom instructions"
                  className="w-full resize-y rounded border border-border bg-background px-2 py-1 text-[11px] focus:outline-none"
                />
                <div className="flex items-center justify-between pt-0.5">
                  <button
                    type="button"
                    disabled={saving}
                    onClick={async () => {
                      const id = editingProject.id;
                      setEditingProject(null);
                      await onDeleteProject(id);
                    }}
                    className="rounded px-1.5 py-0.5 text-[11px] text-destructive hover:bg-destructive/15"
                  >
                    Delete project
                  </button>
                  <button
                    type="submit"
                    disabled={!editName.trim() || saving}
                    className="inline-flex items-center gap-1 rounded bg-primary px-2 py-0.5 text-[11px] text-primary-foreground disabled:opacity-50"
                  >
                    <Check className="h-3 w-3" />
                    Save
                  </button>
                </div>
              </form>
            )}

            <div className="space-y-0.5">
              <button
                type="button"
                onClick={() => {
                  onSelectProject(null);
                  onClose();
                }}
                aria-current={activeProjectId === null ? "true" : undefined}
                className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[13px] transition-colors ${
                  activeProjectId === null
                    ? "bg-accent font-medium text-foreground"
                    : "text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                }`}
              >
                <span className="flex items-center gap-2">
                  <MessageSquare className="h-3.5 w-3.5" />
                  All chats
                </span>
                <span className="font-mono text-[11px] opacity-70">
                  {threads.length}
                </span>
              </button>

              {projects.map((project) => {
                const isActive = project.id === activeProjectId;
                const count = threads.filter(
                  (thread) => thread.projectId === project.id,
                ).length;
                return (
                  <div
                    key={project.id}
                    className={`group flex items-center justify-between rounded-lg px-2.5 py-1.5 text-[13px] transition-colors ${
                      isActive
                        ? "bg-accent font-medium text-foreground"
                        : "text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => {
                        onSelectProject(project.id);
                        onClose();
                      }}
                      title={project.description || project.name}
                      aria-current={isActive ? "true" : undefined}
                      className="flex min-w-0 flex-1 items-center gap-2 text-left"
                    >
                      <FolderKanban className="h-3.5 w-3.5 shrink-0 text-amber-500/80" />
                      <span className="truncate">{project.name}</span>
                    </button>
                    <div className="ml-1 flex shrink-0 items-center gap-0.5">
                      <span className="px-1 font-mono text-[11px] opacity-60 group-hover:hidden">
                        {count}
                      </span>
                      <button
                        type="button"
                        onClick={(event) => {
                          event.stopPropagation();
                          openEditor(project);
                        }}
                        aria-label={`Edit project ${project.name}`}
                        className="hidden rounded p-1 text-muted-foreground hover:bg-background/80 hover:text-foreground group-hover:inline-flex focus-visible:inline-flex"
                        title="Edit project and instructions"
                      >
                        <Pencil className="h-3 w-3" />
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          </section>

          <section aria-label="Chats">
            <div className="mb-1.5 flex items-center justify-between px-2">
              <span className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                {query
                  ? `Results (${matchingThreads.length})`
                  : activeProject
                    ? `${activeProject.name} chats`
                    : "Chats"}
              </span>
              {activeProject && !query && (
                <button
                  type="button"
                  onClick={startNewChat}
                  className="rounded px-1.5 py-0.5 text-[11px] text-amber-500 hover:bg-amber-500/10"
                >
                  + New here
                </button>
              )}
            </div>

            {matchingThreads.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border px-3 py-5 text-xs leading-relaxed text-muted-foreground">
                {query ? (
                  <>
                    No chats match “{query}”.
                    <button
                      type="button"
                      onClick={() => setQuery("")}
                      className="mt-1 block font-medium text-foreground hover:underline"
                    >
                      Clear search
                    </button>
                  </>
                ) : activeProject ? (
                  <>No chats in {activeProject.name} yet. Start one above.</>
                ) : (
                  <>No conversations yet. Start a new chat above.</>
                )}
              </div>
            ) : (
              <div className="space-y-3">
                {groups.map((group) => (
                  <div key={group.key}>
                    <div className="mb-0.5 px-2 text-[11px] font-medium text-muted-foreground/80">
                      {group.label}
                    </div>
                    <div className="space-y-0.5">
                      {group.threads.map((thread) => {
                        const isActive = thread.id === activeThreadId;
                        const threadProject =
                          !activeProjectId && thread.projectId
                            ? projectById.get(thread.projectId)
                            : undefined;
                        const isEmpty = thread.activeLeafTurnId === null;
                        return (
                          <div
                            key={thread.id}
                            className={`group/row relative flex items-center rounded-lg border-l-2 transition-colors ${
                              isActive
                                ? "border-amber-500 bg-accent"
                                : "border-transparent hover:bg-accent/60"
                            }`}
                          >
                            <button
                              type="button"
                              onClick={() => {
                                onSelectThread(thread.id);
                                onClose();
                              }}
                              title={thread.title}
                              aria-current={isActive ? "true" : undefined}
                              className={`flex min-w-0 flex-1 items-center gap-2 py-2 pl-2 pr-1 text-left text-[13px] ${
                                isActive
                                  ? "font-medium text-foreground"
                                  : "text-muted-foreground hover:text-foreground"
                              }`}
                            >
                              <MessageSquare className="h-3.5 w-3.5 shrink-0 opacity-55" />
                              <span className="min-w-0 flex-1">
                                <span className="block truncate">
                                  {thread.title}
                                  {isEmpty && (
                                    <span className="ml-1.5 text-[10px] font-normal uppercase tracking-wide text-muted-foreground/70">
                                      empty
                                    </span>
                                  )}
                                </span>
                                {(threadProject || thread.updatedAt) && (
                                  <span className="mt-0.5 flex items-center gap-1.5 text-[10px] font-normal text-muted-foreground/75">
                                    {threadProject && (
                                      <span className="max-w-[7rem] truncate text-amber-500/90">
                                        {threadProject.name}
                                      </span>
                                    )}
                                    {threadProject && thread.updatedAt && (
                                      <span aria-hidden="true">·</span>
                                    )}
                                    {thread.updatedAt && (
                                      <span>{formatThreadTime(thread.updatedAt)}</span>
                                    )}
                                  </span>
                                )}
                              </span>
                              {runningThreadIds.has(thread.id) && (
                                <span
                                  role="status"
                                  aria-label="Response in progress"
                                  title="Response in progress"
                                  className="h-2 w-2 shrink-0 rounded-full bg-amber-500 motion-safe:animate-pulse"
                                />
                              )}
                            </button>

                            <button
                              type="button"
                              onClick={() =>
                                setMenuThreadId((prev) =>
                                  prev === thread.id ? null : thread.id,
                                )
                              }
                              onPointerDown={(event) => event.stopPropagation()}
                              aria-label={`Actions for ${thread.title}`}
                              aria-haspopup="menu"
                              aria-expanded={menuThreadId === thread.id}
                              className={`mr-1 inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-all hover:bg-background/80 hover:text-foreground ${
                                menuThreadId === thread.id
                                  ? "opacity-100"
                                  : "opacity-50 focus-visible:opacity-100 group-hover/row:opacity-100"
                              }`}
                            >
                              <MoreHorizontal className="h-3.5 w-3.5" />
                            </button>

                            {menuThreadId === thread.id && (
                              <div
                                ref={menuRef}
                                role="menu"
                                aria-label={`Actions for ${thread.title}`}
                                className="absolute right-1 top-full z-30 mt-1 w-44 rounded-xl border border-border bg-popover p-1 shadow-[var(--shadow-popover)]"
                              >
                                <button
                                  type="button"
                                  role="menuitem"
                                  onClick={() => {
                                    setMenuThreadId(null);
                                    onDeleteThread(thread.id);
                                  }}
                                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-destructive transition-colors hover:bg-destructive/10"
                                >
                                  <Trash2 className="h-3.5 w-3.5" />
                                  Delete chat
                                </button>
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>

        {skills.length > 0 && (
          <div className="shrink-0 border-t border-border/80 px-2 py-2">
            <button
              type="button"
              onClick={() => setSkillsOpen((prev) => !prev)}
              aria-expanded={skillsOpen}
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
              <div className="mt-1.5 max-h-40 space-y-1 overflow-y-auto px-2 pb-1">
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
    </Drawer>
  );
}
