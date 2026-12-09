import { describe, expect, test } from "bun:test";
import type { AttachmentRecord } from "@anvil/protocol";
import {
  canSubmitComposer,
  hasUploadingAttachments,
  resolveSubmitAttachments,
  submittedAttachmentLocalIds,
  type PendingUploadLike,
} from "../src/lib/composer.ts";

const baseEligibility = {
  prompt: "hello",
  isStreaming: false,
  steerReady: true,
  isUploadingAttachments: false,
  isSubmitting: false,
} as const;

describe("canSubmitComposer", () => {
  test("accepts a typed prompt while idle", () => {
    expect(canSubmitComposer({ ...baseEligibility })).toBe(true);
  });

  test("rejects empty and whitespace-only prompts", () => {
    expect(canSubmitComposer({ ...baseEligibility, prompt: "" })).toBe(false);
    expect(canSubmitComposer({ ...baseEligibility, prompt: "   " })).toBe(false);
  });

  test("rejects while attachments are uploading", () => {
    expect(
      canSubmitComposer({ ...baseEligibility, isUploadingAttachments: true }),
    ).toBe(false);
  });

  test("rejects while a submission is already in flight", () => {
    expect(canSubmitComposer({ ...baseEligibility, isSubmitting: true })).toBe(
      false,
    );
  });

  test("blocks steering until the live turn is steerable", () => {
    expect(
      canSubmitComposer({
        ...baseEligibility,
        isStreaming: true,
        steerReady: false,
      }),
    ).toBe(false);
  });

  test("allows steering once the live turn is steerable", () => {
    expect(
      canSubmitComposer({
        ...baseEligibility,
        isStreaming: true,
        steerReady: true,
      }),
    ).toBe(true);
  });

  test("does not let a steering submit bypass a pending upload", () => {
    expect(
      canSubmitComposer({
        ...baseEligibility,
        isStreaming: true,
        steerReady: true,
        isUploadingAttachments: true,
      }),
    ).toBe(false);
  });
});

function attachment(id: string): AttachmentRecord {
  return {
    id,
    filename: `${id}.txt`,
    mimeType: "text/plain",
    sizeBytes: 10,
    kind: "text",
    createdAt: "2026-01-01T00:00:00.000Z",
  } as AttachmentRecord;
}

describe("resolveSubmitAttachments", () => {
  const pending: PendingUploadLike[] = [
    { status: "ready", record: attachment("ready-1") },
    { status: "uploading" },
    { status: "error" },
    { status: "ready", record: attachment("ready-2") },
  ];

  test("sends only fully uploaded attachments", () => {
    expect(
      resolveSubmitAttachments(pending).map((item) => item.id),
    ).toEqual(["ready-1", "ready-2"]);
  });

  test("never falls back to staged uploads when explicit records are given", () => {
    const failedTurnAttachments = [attachment("turn-1")];
    expect(
      resolveSubmitAttachments(pending, failedTurnAttachments).map(
        (item) => item.id,
      ),
    ).toEqual(["turn-1"]);
  });

  test("treats an explicit empty list as retry-without-attachments", () => {
    expect(resolveSubmitAttachments(pending, [])).toEqual([]);
  });
});

describe("hasUploadingAttachments", () => {
  test("detects in-flight uploads only", () => {
    expect(hasUploadingAttachments([])).toBe(false);
    expect(hasUploadingAttachments([{ status: "ready" }])).toBe(false);
    expect(hasUploadingAttachments([{ status: "error" }])).toBe(false);
    expect(hasUploadingAttachments([{ status: "uploading" }])).toBe(true);
  });
});

describe("submittedAttachmentLocalIds", () => {
  const readyOne = attachment("ready-1");
  const readyTwo = attachment("ready-2");
  const pending = [
    { localId: "local-1", status: "ready" as const, record: readyOne },
    { localId: "local-failed", status: "error" as const },
    { localId: "local-2", status: "ready" as const, record: readyTwo },
    { localId: "local-uploading", status: "uploading" as const },
  ];

  test("consumes only the ready uploads the submission actually sent", () => {
    expect(submittedAttachmentLocalIds(pending, [readyOne, readyTwo])).toEqual([
      "local-1",
      "local-2",
    ]);
  });

  test("retains failed and still-uploading entries", () => {
    expect(submittedAttachmentLocalIds(pending, [readyOne])).toEqual([
      "local-1",
    ]);
  });

  test("consumes nothing when the submission sent no records", () => {
    expect(submittedAttachmentLocalIds(pending, [])).toEqual([]);
  });

  test("matches records by id rather than by position", () => {
    expect(submittedAttachmentLocalIds(pending, [readyTwo])).toEqual(["local-2"]);
  });

  test("filtering by the returned ids keeps failed uploads in the composer", () => {
    const sent = new Set(submittedAttachmentLocalIds(pending, [readyOne]));
    expect(
      pending.filter((item) => !sent.has(item.localId)).map((item) => item.localId),
    ).toEqual(["local-failed", "local-2", "local-uploading"]);
  });
});
