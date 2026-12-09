import { afterEach, describe, expect, test } from "bun:test";
import { openSteerTurnStream, openTurnStream } from "../src/api/client.ts";

const originalFetch = globalThis.fetch;

afterEach(() => {
  globalThis.fetch = originalFetch;
});

function stubFetch(response: Response) {
  const calls: Array<{ url: string; init?: RequestInit }> = [];
  globalThis.fetch = (async (
    input: RequestInfo | URL,
    init?: RequestInit,
  ) => {
    calls.push({ url: String(input), init });
    return response;
  }) as typeof fetch;
  return calls;
}

describe("openSteerTurnStream", () => {
  test("rejects a refused steer before any stream is consumed", async () => {
    stubFetch(
      new Response(JSON.stringify({ message: "Turn is no longer active" }), {
        status: 409,
        headers: { "content-type": "application/json" },
      }),
    );

    await expect(
      openSteerTurnStream({
        threadId: "thread-1",
        expectedTurnId: "trn-1",
        prompt: "steer",
      }),
    ).rejects.toThrow("Turn is no longer active");
  });

  test("returns the accepted response with its body untouched", async () => {
    const calls = stubFetch(
      new Response("data: {}\n\n", {
        status: 200,
        headers: { "content-type": "text/event-stream" },
      }),
    );

    const response = await openSteerTurnStream({
      threadId: "thread-1",
      expectedTurnId: "trn-1",
      prompt: "steer",
      attachmentIds: ["att-1"],
    });

    expect(response.ok).toBe(true);
    expect(response.bodyUsed).toBe(false);
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toBe("/api/threads/thread-1/steer");
    expect(JSON.parse(String(calls[0]?.init?.body))).toMatchObject({
      expectedTurnId: "trn-1",
      input: "steer",
      attachmentIds: ["att-1"],
    });
  });
});

describe("openTurnStream", () => {
  test("surfaces server rejections instead of starting an empty stream", async () => {
    stubFetch(
      new Response(JSON.stringify({ message: "Attachment(s) not found: x" }), {
        status: 400,
        headers: { "content-type": "application/json" },
      }),
    );

    await expect(
      openTurnStream({
        threadId: "thread-1",
        prompt: "hello",
        attachmentIds: ["x"],
      }),
    ).rejects.toThrow("Attachment(s) not found: x");
  });

  test("posts the turn without attachment ids when none are given", async () => {
    const calls = stubFetch(new Response("", { status: 200 }));

    await openTurnStream({ threadId: "thread-1", prompt: "hello" });

    const body = JSON.parse(String(calls[0]?.init?.body));
    expect(body).toMatchObject({ input: "hello" });
    expect(body.attachmentIds).toBeUndefined();
  });
});
