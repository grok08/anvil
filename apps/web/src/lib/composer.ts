import type { AttachmentRecord } from "@anvil/protocol";

export interface ComposerSubmitEligibility {
  prompt: string;
  isStreaming: boolean;
  steerReady: boolean;
  isUploadingAttachments: boolean;
  isSubmitting: boolean;
}

/**
 * Single source of truth for whether a click or Enter press may submit.
 *
 * The composer advertises steering while a response streams, but only once the
 * turn is ready to steer. Uploads must finish first because a submit would
 * otherwise silently drop the files that are still in flight.
 */
export function canSubmitComposer(input: ComposerSubmitEligibility): boolean {
  if (input.isSubmitting) {
    return false;
  }
  if (input.prompt.trim().length === 0) {
    return false;
  }
  if (input.isUploadingAttachments) {
    return false;
  }
  if (input.isStreaming && !input.steerReady) {
    return false;
  }
  return true;
}

export interface PendingUploadLike {
  status: "uploading" | "ready" | "error";
  record?: AttachmentRecord;
}

export function hasUploadingAttachments(
  pending: readonly PendingUploadLike[],
): boolean {
  return pending.some((item) => item.status === "uploading");
}

/**
 * Picks the attachment records for a submission.
 *
 * Explicit records (a retry of a failed turn) always win and must never fall
 * back to the composer's staged uploads. Otherwise only fully uploaded
 * attachments are sent; in-flight or failed uploads are left in the composer.
 */
export function resolveSubmitAttachments(
  pending: readonly PendingUploadLike[],
  explicit?: readonly AttachmentRecord[],
): AttachmentRecord[] {
  if (explicit) {
    return [...explicit];
  }
  const records: AttachmentRecord[] = [];
  for (const item of pending) {
    if (item.status === "ready" && item.record) {
      records.push(item.record);
    }
  }
  return records;
}

/**
 * Local ids of staged uploads that a submission actually sent.
 *
 * Only fully uploaded records that appear in the submitted set are consumed.
 * Failed (and still-in-flight) uploads stay in the composer so the user can
 * retry or remove them instead of losing them with the sent files.
 */
export function submittedAttachmentLocalIds<T extends PendingUploadLike & { localId: string }>(
  pending: readonly T[],
  sent: readonly AttachmentRecord[],
): string[] {
  if (sent.length === 0) {
    return [];
  }
  const sentRecordIds = new Set(sent.map((record) => record.id));
  const localIds: string[] = [];
  for (const item of pending) {
    if (item.status !== "ready" || !item.record) {
      continue;
    }
    if (sentRecordIds.has(item.record.id)) {
      localIds.push(item.localId);
    }
  }
  return localIds;
}
