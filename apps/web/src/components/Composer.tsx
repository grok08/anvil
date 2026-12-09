import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowUp, Paperclip, ShieldCheck, Square } from "lucide-react";
import { canSubmitComposer } from "../lib/composer.ts";
import {
  AttachmentBar,
  type PendingAttachment,
} from "./AttachmentBar.tsx";

export interface ComposerProps {
  value: string;
  onChange: (value: string) => void;
  onSubmit: (prompt: string) => Promise<boolean>;
  variant: "hero" | "docked";
  isStreaming: boolean;
  /** False while a turn is still starting up and steering is not possible. */
  steerReady?: boolean;
  onStop?: () => void;
  verify: boolean;
  onToggleVerify: () => void;
  attachments: readonly PendingAttachment[];
  isUploadingAttachments: boolean;
  onFilesSelected: (files: FileList | readonly File[]) => void;
  onRemoveAttachment: (localId: string) => void;
  onPaste: (event: React.ClipboardEvent) => void;
  /** Increment to move focus into the input (for example after clicking an example). */
  focusSignal?: number;
  autoFocus?: boolean;
  onFocusChange?: (focused: boolean) => void;
}

function adjustHeight(element: HTMLTextAreaElement | null, max: number) {
  if (!element) {
    return;
  }
  element.style.height = "auto";
  element.style.height = `${Math.min(element.scrollHeight, max)}px`;
}

export function Composer({
  value,
  onChange,
  onSubmit,
  variant,
  isStreaming,
  steerReady = true,
  onStop,
  verify,
  onToggleVerify,
  attachments,
  isUploadingAttachments,
  onFilesSelected,
  onRemoveAttachment,
  onPaste,
  focusSignal = 0,
  autoFocus = false,
  onFocusChange,
}: ComposerProps) {
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const hero = variant === "hero";

  const resize = useCallback(() => {
    adjustHeight(textareaRef.current, hero ? 280 : 176);
  }, [hero]);

  useEffect(() => {
    resize();
  }, [value, resize]);

  useEffect(() => {
    const textarea = textareaRef.current;
    if (!textarea) return;

    let width = textarea.offsetWidth;
    const observer = new ResizeObserver(() => {
      if (textarea.offsetWidth === width) return;
      width = textarea.offsetWidth;
      resize();
    });
    observer.observe(textarea);
    return () => observer.disconnect();
  }, [resize]);

  useEffect(() => {
    if (focusSignal > 0) {
      const element = textareaRef.current;
      element?.focus();
      const length = element?.value.length ?? 0;
      element?.setSelectionRange(length, length);
    }
  }, [focusSignal]);

  useEffect(() => {
    if (autoFocus) {
      textareaRef.current?.focus();
    }
  }, [autoFocus]);

  const send = useCallback(async () => {
    const prompt = value.trim();
    if (submittingRef.current) {
      return;
    }
    if (
      !canSubmitComposer({
        prompt,
        isStreaming,
        steerReady,
        isUploadingAttachments,
        isSubmitting: submittingRef.current,
      })
    ) {
      return;
    }

    // Guard synchronously so a key repeat or double click cannot start a
    // second submission before React re-renders the disabled state.
    submittingRef.current = true;
    setSubmitting(true);
    try {
      // Resolves when the submission is accepted, not when the stream ends, so
      // the composer can unlock for mid-stream steering. The parent owns the
      // draft, so it clears the accepted draft without touching newer edits.
      await onSubmit(prompt);
    } catch {
      // The parent surfaces submission errors; keep the draft for a retry.
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
      requestAnimationFrame(() => textareaRef.current?.focus());
    }
  }, [isStreaming, isUploadingAttachments, onSubmit, steerReady, value]);

  const canSend = canSubmitComposer({
    prompt: value,
    isStreaming,
    steerReady,
    isUploadingAttachments,
    isSubmitting: submitting,
  });
  const empty = value.trim().length === 0;

  return (
    <div className="w-full">
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        aria-hidden="true"
        tabIndex={-1}
        onChange={(event) => {
          if (event.target.files) {
            onFilesSelected(event.target.files);
          }
          event.target.value = "";
        }}
      />
      <AttachmentBar items={attachments} onRemove={onRemoveAttachment} />

      <div
        data-streaming={isStreaming}
        className={`anvil-glass anvil-composer relative rounded-[1.5rem] transition-colors ${
          hero ? "p-3.5 sm:p-4" : "p-2.5"
        }`}
      >
        <label htmlFor="anvil-composer" className="sr-only">
          Message Anvil
        </label>
        <textarea
          id="anvil-composer"
          ref={textareaRef}
          rows={hero ? 2 : 1}
          value={value}
          onChange={(event) => {
            onChange(event.target.value);
            resize();
          }}
          onPaste={onPaste}
          onFocus={() => onFocusChange?.(true)}
          onBlur={() => onFocusChange?.(false)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey) {
              const native = event.nativeEvent;
              if (native.isComposing) {
                return;
              }
              event.preventDefault();
              void send();
            }
          }}
          placeholder={
            isStreaming
              ? "Add a correction or steer the answer…"
              : hero
                ? "Message Anvil…"
                : "Ask a follow-up…"
          }
          aria-describedby="anvil-composer-hint"
          className={`w-full resize-none bg-transparent px-1.5 text-foreground placeholder:text-muted-foreground/85 focus:outline-none ${
            hero
              ? "min-h-14 text-base leading-relaxed"
              : "min-h-[2.25rem] max-h-44 text-[15px] leading-relaxed"
          }`}
        />

        <div className="mt-1 flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            aria-label="Attach files or images"
            title="Attach files or images"
            className="inline-flex size-9 shrink-0 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <Paperclip className="h-4 w-4" />
          </button>

          <button
            type="button"
            aria-pressed={verify}
            onClick={onToggleVerify}
            aria-label={verify ? "Turn verification off" : "Turn verification on"}
            aria-describedby="anvil-verify-hint"
            title="Verify: run a selective fact-check pass before finishing. Slower, but more careful."
            className={`inline-flex h-9 items-center gap-1.5 rounded-full px-2.5 text-xs font-medium transition-colors ${
              verify
                ? "bg-brand/15 text-brand"
                : "text-muted-foreground hover:bg-muted hover:text-foreground"
            }`}
          >
            <ShieldCheck className="h-4 w-4" />
            <span className={hero ? "inline" : "hidden sm:inline"}>Verify</span>
          </button>

          <span
            id="anvil-verify-hint"
            className="hidden text-[11px] text-muted-foreground sm:inline"
          >
            {verify ? "Fact-check pass on" : ""}
          </span>

          <div className="ml-auto flex items-center gap-1.5">
            {isStreaming && (
              <button
                type="button"
                onClick={onStop}
                className="inline-flex h-9 items-center gap-1.5 rounded-full border border-border bg-secondary px-3 text-xs font-semibold text-secondary-foreground transition-colors hover:bg-accent"
                title="Stop generating"
              >
                <Square className="h-3 w-3 fill-current" />
                Stop
              </button>
            )}
            <button
              type="button"
              onClick={() => void send()}
              aria-disabled={!canSend}
              aria-label={isStreaming ? "Send steering input" : "Send message"}
              title={
                isUploadingAttachments
                  ? "Wait for attachments to finish uploading"
                  : isStreaming && !steerReady
                    ? "Wait for the response to start before steering"
                    : empty
                      ? "Type a message to send"
                      : isStreaming
                        ? "Send steering input (Enter)"
                        : "Send message (Enter)"
              }
              className={`inline-flex h-9 items-center gap-1.5 rounded-full px-3 text-xs font-semibold transition-colors ${
                canSend
                  ? "bg-brand-fill text-brand-foreground hover:bg-brand-fill-hover"
                  : "bg-muted text-muted-foreground"
              }`}
            >
              <ArrowUp className="h-4 w-4" />
              <span className={hero ? "inline" : "hidden sm:inline"}>
                {isStreaming ? "Steer" : "Send"}
              </span>
            </button>
          </div>
        </div>
      </div>

      <p
        id="anvil-composer-hint"
        className={`mt-2 px-1 text-[11px] text-muted-foreground ${
          hero ? "text-center" : "hidden sm:block"
        }`}
      >
        {isUploadingAttachments
          ? "Uploading attachments…"
          : isStreaming
            ? "Anvil is responding. Type to steer it, or stop and edit your message."
            : "Enter to send · Shift+Enter for a new line"}
      </p>
    </div>
  );
}
