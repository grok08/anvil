import type { AttachmentKind, AttachmentRecord } from "@anvil/protocol";
import {
  File as FileIcon,
  FileSpreadsheet,
  FileText,
  Image as ImageIcon,
  Loader2,
  X,
} from "lucide-react";

export interface PendingAttachment {
  localId: string;
  filename: string;
  mimeType: string;
  sizeBytes: number;
  kind: AttachmentKind;
  status: "uploading" | "ready" | "error";
  record?: AttachmentRecord;
  error?: string;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function AttachmentIcon({ kind }: { kind: AttachmentKind }) {
  switch (kind) {
    case "image":
      return <ImageIcon className="h-4 w-4 shrink-0 text-sky-400" />;
    case "csv":
      return <FileSpreadsheet className="h-4 w-4 shrink-0 text-emerald-400" />;
    case "pdf":
      return <FileText className="h-4 w-4 shrink-0 text-rose-400" />;
    case "text":
      return <FileText className="h-4 w-4 shrink-0 text-brand" />;
    default:
      return <FileIcon className="h-4 w-4 shrink-0 text-muted-foreground" />;
  }
}

export function AttachmentBar({
  items,
  onRemove,
}: {
  items: readonly PendingAttachment[];
  onRemove: (localId: string) => void;
}) {
  if (items.length === 0) {
    return null;
  }

  return (
    <div className="mb-2 flex flex-wrap gap-2">
      {items.map((item) => {
        const isImageReady =
          item.status === "ready" && item.record && item.record.kind === "image";
        return (
          <div
            key={item.localId}
            className={`group relative flex max-w-full items-center gap-2 rounded-xl border px-2.5 py-1.5 text-xs ${
              item.status === "error"
                ? "border-destructive/50 bg-destructive/10 text-destructive"
                : "border-border bg-card text-foreground"
            }`}
          >
            {isImageReady ? (
              <img
                src={`/api/attachments/${item.record!.id}`}
                alt={item.filename}
                className="size-9 shrink-0 rounded-lg border border-border/60 object-cover"
              />
            ) : item.status === "uploading" ? (
              <Loader2 className="h-4 w-4 shrink-0 animate-spin text-muted-foreground" />
            ) : (
              <AttachmentIcon kind={item.record?.kind ?? item.kind} />
            )}

            <div className="min-w-0 max-w-[180px]">
              <div className="truncate font-medium" title={item.filename}>
                {item.filename}
              </div>
              <div className="text-[11px] text-muted-foreground">
                {item.status === "uploading"
                  ? "Uploading…"
                  : item.status === "error"
                    ? (item.error ?? "Upload failed")
                    : formatBytes(item.record?.sizeBytes ?? item.sizeBytes)}
              </div>
            </div>

            <button
              type="button"
              onClick={() => onRemove(item.localId)}
              aria-label={`Remove ${item.filename}`}
              className="rounded-md p-0.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}

export function AttachmentList({
  attachments,
}: {
  attachments: readonly AttachmentRecord[];
}) {
  if (attachments.length === 0) {
    return null;
  }

  const images = attachments.filter((att) => att.kind === "image");
  const files = attachments.filter((att) => att.kind !== "image");

  return (
    <div className="mt-2 flex flex-col gap-1.5">
      {images.length > 0 && (
        <div className="flex flex-wrap gap-2">
          {images.map((img) => (
            <a
              key={img.id}
              href={`/api/attachments/${img.id}`}
              target="_blank"
              rel="noreferrer"
              title={`${img.filename} (${formatBytes(img.sizeBytes)})`}
              className="max-w-full overflow-hidden rounded-xl border border-border/70 bg-background/40 transition-opacity hover:opacity-90"
            >
              <img
                src={`/api/attachments/${img.id}`}
                alt={img.filename}
                className="max-h-40 max-w-[220px] object-cover"
              />
            </a>
          ))}
        </div>
      )}

      {files.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {files.map((file) => (
            <a
              key={file.id}
              href={`/api/attachments/${file.id}`}
              target="_blank"
              rel="noreferrer"
              title={file.filename}
              className="inline-flex max-w-full items-center gap-1.5 rounded-lg border border-border/70 bg-background/50 px-2.5 py-1 text-xs text-foreground transition-colors hover:bg-accent"
            >
              <AttachmentIcon kind={file.kind} />
              <span className="min-w-0 max-w-[180px] truncate font-medium">
                {file.filename}
              </span>
              <span className="shrink-0 whitespace-nowrap text-[11px] text-muted-foreground">
                {formatBytes(file.sizeBytes)}
              </span>
            </a>
          ))}
        </div>
      )}
    </div>
  );
}
