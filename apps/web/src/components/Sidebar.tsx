import { useState } from "react";
import type { Project, SkillSummary, ThreadSummary } from "@anvil/protocol";
import {
  Check,
  ChevronDown,
  ChevronRight,
  FolderKanban,
  Hammer,
  Layers,
  MessageSquare,
  Pencil,
  Plus,
  SquarePen,
  Trash2,
  X,
} from "lucide-react";

export interface SidebarProps {
  open: boolean;
  projects: readonly Project[];
  activeProjectId: string | null;
  threads: readonly ThreadSummary[];
  activeThreadId: string | null;
  skills: readonly SkillSummary[];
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

export function Sidebar({
  open,
  projects,
  activeProjectId,
  threads,
  activeThreadId,
  skills,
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

  if (!open) {
    return null;
  }

  const projectById = new Map(projects.map((p) => [p.id, p]));
  const visibleThreads = activeProjectId
    ? threads.filter((t) => (t.projectId ?? null) === activeProjectId)
    : threads;
  const activeProject = activeProjectId ? projectById.get(activeProjectId) : undefined;

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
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

  const handleSaveEdit = async (e: React.FormEvent) => {
    e.preventDefault();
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

  return (
    <aside className="flex h-full w-64 shrink-0 flex-col border-r border-border/80 bg-sidebar">
      <div className="flex h-13 items-center justify-between px-3">
        <button
          type="button"
          onClick={() => onCreateThread(activeProjectId)}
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
          onClick={() => onCreateThread(activeProjectId)}
          className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={activeProject ? `New chat in ${activeProject.name}` : "New chat"}
        >
          <SquarePen className="h-4 w-4" />
        </button>
      </div>

      <div className="flex-1 overflow-y-auto px-2 pb-3 pt-1">
        <div className="mb-3">
          <div className="mb-1 flex items-center justify-between px-2.5">
            <span className="text-[11px] font-medium text-muted-foreground/80">
              Projects
            </span>
            <button
              type="button"
              onClick={() => setCreatingProject((prev) => !prev)}
              className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              title="New Project"
            >
              <Plus className="h-3 w-3" />
              New Project
            </button>
          </div>

          {creatingProject && (
            <form
              onSubmit={(e) => void handleCreate(e)}
              className="mb-2 space-y-1.5 rounded-lg border border-border bg-card p-2 text-xs"
            >
              <input
                type="text"
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                placeholder="Project name"
                className="w-full rounded border border-border bg-background px-2 py-1 text-xs focus:outline-none"
                autoFocus
              />
              <input
                type="text"
                value={newDesc}
                onChange={(e) => setNewDesc(e.target.value)}
                placeholder="Short description (optional)"
                className="w-full rounded border border-border bg-background px-2 py-1 text-[11px] focus:outline-none"
              />
              <textarea
                rows={2}
                value={newInstructions}
                onChange={(e) => setNewInstructions(e.target.value)}
                placeholder="Project custom instructions (optional)"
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
                  className="rounded bg-amber-500 px-2 py-0.5 text-[11px] font-medium text-zinc-950 disabled:opacity-50"
                >
                  Create
                </button>
              </div>
            </form>
          )}

          {editingProject && (
            <form
              onSubmit={(e) => void handleSaveEdit(e)}
              className="mb-2 space-y-1.5 rounded-lg border border-amber-500/40 bg-card p-2 text-xs"
            >
              <div className="flex items-center justify-between">
                <span className="text-[11px] font-medium text-foreground">
                  Edit project
                </span>
                <button
                  type="button"
                  onClick={() => setEditingProject(null)}
                  className="rounded p-0.5 text-muted-foreground hover:bg-accent"
                >
                  <X className="h-3 w-3" />
                </button>
              </div>
              <input
                type="text"
                value={editName}
                onChange={(e) => setEditName(e.target.value)}
                placeholder="Project name"
                className="w-full rounded border border-border bg-background px-2 py-1 text-xs focus:outline-none"
              />
              <input
                type="text"
                value={editDesc}
                onChange={(e) => setEditDesc(e.target.value)}
                placeholder="Description"
                className="w-full rounded border border-border bg-background px-2 py-1 text-[11px] focus:outline-none"
              />
              <textarea
                rows={3}
                value={editInstructions}
                onChange={(e) => setEditInstructions(e.target.value)}
                placeholder="Project custom instructions"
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
                  Delete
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
              onClick={() => onSelectProject(null)}
              className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12px] transition-colors ${
                activeProjectId === null
                  ? "bg-accent font-medium text-foreground"
                  : "text-muted-foreground hover:bg-accent/60 hover:text-foreground"
              }`}
            >
              <span>All Chats</span>
              <span className="font-mono text-[10px] opacity-70">{threads.length}</span>
            </button>

            {projects.map((project) => {
              const isActive = project.id === activeProjectId;
              const count = threads.filter((t) => t.projectId === project.id).length;
              return (
                <div
                  key={project.id}
                  className={`group flex items-center justify-between rounded-lg px-2.5 py-1.5 text-[12px] transition-colors ${
                    isActive
                      ? "bg-accent font-medium text-foreground"
                      : "text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => onSelectProject(project.id)}
                    title={project.description || project.name}
                    className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  >
                    <FolderKanban className="h-3.5 w-3.5 shrink-0 text-amber-500/80" />
                    <span className="truncate">{project.name}</span>
                  </button>
                  <div className="ml-1 flex shrink-0 items-center gap-0.5">
                    <span className="px-1 font-mono text-[10px] opacity-60 group-hover:hidden">
                      {count}
                    </span>
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        openEditor(project);
                      }}
                      className="hidden rounded p-1 text-muted-foreground hover:bg-background/80 hover:text-foreground group-hover:inline-flex"
                      title="Edit project & instructions"
                    >
                      <Pencil className="h-3 w-3" />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </div>

        <div className="mb-1.5 flex items-center justify-between px-2.5">
          <span className="text-[11px] font-medium text-muted-foreground/80">
            {activeProject ? `${activeProject.name} Chats` : "Chats"}
          </span>
          {activeProject && (
            <button
              type="button"
              onClick={() => onCreateThread(activeProject.id)}
              className="rounded px-1.5 py-0.5 text-[10px] text-amber-500 hover:bg-amber-500/10"
            >
              + New in project
            </button>
          )}
        </div>
        {visibleThreads.length === 0 ? (
          <div className="px-2.5 py-4 text-xs leading-relaxed text-muted-foreground">
            {activeProject
              ? `No chats in ${activeProject.name} yet.`
              : "No conversations yet. Start typing to create your first thread."}
          </div>
        ) : (
          <div className="space-y-0.5">
            {visibleThreads.map((thread) => {
              const isActive = thread.id === activeThreadId;
              const threadProject =
                !activeProjectId && thread.projectId
                  ? projectById.get(thread.projectId)
                  : undefined;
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
                    <span className="min-w-0 flex-1 truncate">{thread.title}</span>
                    {threadProject && (
                      <span className="shrink-0 rounded bg-amber-500/10 px-1 py-0.5 text-[9px] font-medium text-amber-500">
                        {threadProject.name}
                      </span>
                    )}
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
