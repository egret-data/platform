import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, UnauthorizedError } from "@/api/client";
import { createLiveConnection, type LiveMode } from "../liveStream";
import type { LiveEvent } from "../types";
import { editState } from "./fixtures";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

const enc = new TextEncoder();
const frame = (event: string, data: unknown) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
const hello = (rev = 10) => frame("hello", editState({ rev }));

interface Stream {
  send: (text: string) => void;
  close: () => void;
}

/** A fake server: a stream per GET …/stream the test controls, a JSON answer for GET …/edit. */
function server() {
  const log: string[] = [];
  const streams: Stream[] = [];
  let streamAnswer: (() => Response | Promise<Response>) | null = null;
  let editAnswer: () => Response | Promise<Response> = () => new Response(JSON.stringify(editState({ rev: 12 })), { status: 200 });
  const fetcher = vi.fn(async (path: string, init?: RequestInit): Promise<Response> => {
    log.push(path);
    if (path.includes("/stream")) {
      if (streamAnswer !== null) return streamAnswer();
      let ctl!: ReadableStreamDefaultController<Uint8Array>;
      const body = new ReadableStream<Uint8Array>({
        start: c => {
          ctl = c;
          init?.signal?.addEventListener("abort", () => {
            try {
              c.error(new DOMException("aborted", "AbortError"));
            } catch {
              /* already closed */
            }
          });
        },
      });
      streams.push({ send: t => ctl.enqueue(enc.encode(t)), close: () => ctl.close() });
      return new Response(body, { status: 200, headers: { "Content-Type": "text/event-stream" } });
    }
    return editAnswer();
  });
  return {
    log,
    streams,
    fetcher,
    streamRequests: () => log.filter(p => p.includes("/stream")).length,
    editRequests: () => log.filter(p => p.includes("/edit")).length,
    answerStream: (fn: () => Response | Promise<Response>) => (streamAnswer = fn),
    answerEdit: (fn: () => Response | Promise<Response>) => (editAnswer = fn),
  };
}

function connect(over: { hidden?: () => boolean } = {}) {
  const s = server();
  const unauthorized = vi.fn();
  const events: LiveEvent[] = [];
  const modes: LiveMode[] = [];
  const conn = createLiveConnection({ base: "/ws/w1/sheets/b1", client: "c1", fetcher: s.fetcher, onEvent: e => events.push(e), onMode: m => modes.push(m), isHidden: over.hidden, onUnauthorized: unauthorized });
  return { s, events, modes, conn, unauthorized };
}

const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);

describe("live connection: the stream", () => {
  it("asks for the stream with the client id and reports `stream` once hello arrives", async () => {
    const { s, events, modes, conn } = connect();
    conn.start();
    await tick(0);
    expect(s.log).toEqual(["/ws/w1/sheets/b1/stream?client=c1"]);
    s.streams[0]!.send(hello(10));
    await tick(0);
    expect(modes.at(-1)).toBe("stream");
    expect(events.map(e => e.event)).toEqual(["hello"]);
    await tick(120_000);
    expect(s.editRequests()).toBe(0);
    expect(s.streamRequests()).toBe(1);
  });

  it("delivers events cut across chunks, with comment lines between, and ignores an unknown event", async () => {
    const { s, events, conn } = connect();
    conn.start();
    await tick(0);
    const st = s.streams[0]!;
    st.send(hello());
    st.send(": keep-alive\n\nevent: pres");
    st.send('ence\ndata: {}\n\nevent: rev\ndata: {"rev":11,"version":3,"layout_rev":2,');
    st.send('"doc_rev":4,"refresh_min_ms":1000}\n\n');
    await tick(0);
    expect(events.map(e => e.event)).toEqual(["hello", "rev"]);
  });

  it("no hello within 5 s: polls GET …/edit at once and then every 5 s", async () => {
    const { s, events, modes, conn } = connect();
    conn.start();
    await tick(4900);
    expect(modes.at(-1)).not.toBe("polling");
    await tick(200);
    expect(modes.at(-1)).toBe("polling");
    expect(s.editRequests()).toBe(1);
    expect(events.map(e => e.event)).toEqual(["state"]);
    await tick(5000);
    expect(s.editRequests()).toBe(2);
    await tick(10_000);
    expect(s.editRequests()).toBe(4);
    expect(s.log.find(p => p.includes("/edit"))).toBe("/ws/w1/sheets/b1/edit?client=c1");
  });

  it("polling retries the stream after 60 s and goes back to the stream, with no more polls, when hello comes", async () => {
    const { s, modes, conn } = connect();
    conn.start();
    await tick(5100); // no hello: polling
    expect(s.streamRequests()).toBe(1);
    await tick(55_000);
    expect(s.streamRequests()).toBe(1); // 60 s after polling began, not after start
    await tick(5000);
    expect(s.streamRequests()).toBe(2);
    s.streams[1]!.send(hello());
    await tick(0);
    expect(modes.at(-1)).toBe("stream");
    const polls = s.editRequests();
    await tick(60_000);
    expect(s.editRequests()).toBe(polls);
  });

  it("two failed connections in a row start polling; one failure is retried after a second", async () => {
    const { s, modes, conn } = connect();
    s.answerStream(() => {
      throw new TypeError("network");
    });
    conn.start();
    await tick(0);
    expect(s.streamRequests()).toBe(1);
    expect(modes.at(-1)).not.toBe("polling");
    await tick(1000);
    expect(s.streamRequests()).toBe(2);
    expect(modes.at(-1)).toBe("polling");
    expect(s.editRequests()).toBe(1);
  });

  it("a 429 (too many streams) polls at once and shows nothing", async () => {
    const { s, modes, conn } = connect();
    s.answerStream(() => {
      throw new ApiError(429, "too many", "too_many_streams");
    });
    conn.start();
    await tick(0);
    expect(modes.at(-1)).toBe("polling");
    expect(s.editRequests()).toBe(1);
  });

  it("a 503 stream_not_ready is temporary: retried after a second, then polling covers the gap, the stream is tried again later; never off, never signed out", async () => {
    const { s, modes, conn, events, unauthorized } = connect();
    s.answerStream(() => {
      throw new ApiError(503, "not ready", "stream_not_ready");
    });
    conn.start();
    await tick(0);
    expect(s.streamRequests()).toBe(1);
    await tick(1000);
    expect(s.streamRequests()).toBe(2);
    expect(modes.at(-1)).toBe("polling");
    expect(s.editRequests()).toBe(1);
    await tick(5000);
    expect(s.editRequests()).toBe(2);
    await tick(60_000);
    expect(s.streamRequests()).toBeGreaterThanOrEqual(3);
    expect(modes).not.toContain("off");
    expect(unauthorized).not.toHaveBeenCalled();
    expect(events.some(e => e.event === "revoked" || e.event === "trashed")).toBe(false);
  });

  it.each([501, 404])("a %i from the stream turns the live view off: one request, no polling, no retry, ever", async status => {
    const { s, events, modes, conn } = connect();
    s.answerStream(() => {
      throw new ApiError(status, "no");
    });
    conn.start();
    await tick(10 * 60_000);
    expect(modes.at(-1) ?? "off").toBe("off");
    expect(modes).not.toContain("polling");
    expect(s.log).toHaveLength(1);
    expect(events).toEqual([]);
    conn.visibilityChanged();
    conn.input();
    await tick(10 * 60_000);
    expect(s.log).toHaveLength(1);
  });

  it.each([501, 404])("a %i from a poll turns the live view off too", async status => {
    const { s, modes, conn } = connect();
    s.answerEdit(() => {
      throw new ApiError(status, "no");
    });
    conn.start();
    await tick(5100);
    await tick(10 * 60_000);
    expect(modes.at(-1)).toBe("off");
    expect(s.editRequests()).toBe(1);
    expect(s.streamRequests()).toBe(1);
  });

  it("a 401 from a poll stops the polling at once and tells the app it is signed out, once", async () => {
    const { s, modes, conn, unauthorized } = connect();
    s.answerStream(() => {
      throw new TypeError("network");
    });
    s.answerEdit(() => {
      throw new UnauthorizedError();
    });
    conn.start();
    await tick(5100);
    await tick(10 * 60_000);
    expect(modes.at(-1)).toBe("off");
    expect(s.editRequests()).toBe(1);
    expect(unauthorized).toHaveBeenCalledTimes(1);
    // Nothing more is asked, not even by a flip of the tab or input.
    conn.visibilityChanged();
    conn.input();
    await tick(10 * 60_000);
    expect(s.editRequests()).toBe(1);
  });

  it("a 401 on the stream itself is the signed-out path too, with no retry and no polling", async () => {
    const { s, modes, conn, unauthorized } = connect();
    s.answerStream(() => {
      throw new UnauthorizedError();
    });
    conn.start();
    await tick(10 * 60_000);
    expect(modes).not.toContain("polling");
    expect(s.streamRequests()).toBe(1);
    expect(s.editRequests()).toBe(0);
    expect(unauthorized).toHaveBeenCalledTimes(1);
  });

  it("bye reconnects after retry_ms with no failure counted; a stream that ended after hello reconnects after a second", async () => {
    const { s, modes, conn } = connect();
    conn.start();
    await tick(0);
    s.streams[0]!.send(hello() + frame("bye", { retry_ms: 3000 }));
    s.streams[0]!.close();
    await tick(2900);
    expect(s.streamRequests()).toBe(1);
    await tick(200);
    expect(s.streamRequests()).toBe(2);
    s.streams[1]!.send(hello());
    await tick(0);
    s.streams[1]!.close();
    await tick(1100);
    expect(s.streamRequests()).toBe(3);
    expect(modes).not.toContain("polling");
  });

  it.each(["trashed", "revoked"] as const)("%s ends the stream for good: no reconnect, no polling", async kind => {
    const { s, events, modes, conn } = connect();
    conn.start();
    await tick(0);
    s.streams[0]!.send(hello() + frame(kind, {}));
    s.streams[0]!.close();
    await tick(10 * 60_000);
    expect(events.map(e => e.event)).toEqual(["hello", kind]);
    expect(s.log).toHaveLength(1);
    expect(modes.at(-1)).toBe("off");
  });

  it("stop aborts the stream and nothing is asked again", async () => {
    const { s, conn } = connect();
    conn.start();
    await tick(0);
    conn.stop();
    await tick(10 * 60_000);
    expect(s.log).toHaveLength(1);
  });
});

describe("live connection: hidden tabs and idle", () => {
  it("a hidden tab closes the stream and asks nothing; shown again it reconnects and catches up from hello", async () => {
    let hidden = false;
    const { s, modes, conn } = connect({ hidden: () => hidden });
    conn.start();
    await tick(0);
    s.streams[0]!.send(hello());
    await tick(0);
    hidden = true;
    conn.visibilityChanged();
    await tick(10 * 60_000);
    expect(s.log).toHaveLength(1);
    expect(modes.at(-1)).toBe("off");
    hidden = false;
    conn.visibilityChanged();
    await tick(0);
    expect(s.streamRequests()).toBe(2);
    s.streams[1]!.send(hello(20));
    await tick(0);
    expect(modes.at(-1)).toBe("stream");
  });

  it("a hidden tab shown again at once (a quick flip, before the closed stream has finished) still reconnects", async () => {
    let hidden = false;
    const { s, modes, conn } = connect({ hidden: () => hidden });
    conn.start();
    await tick(0);
    s.streams[0]!.send(hello());
    await tick(0);
    hidden = true;
    conn.visibilityChanged();
    hidden = false;
    conn.visibilityChanged();
    await tick(0);
    expect(s.streamRequests()).toBe(2);
    s.streams[1]!.send(hello(20));
    await tick(0);
    expect(modes.at(-1)).toBe("stream");
    // The first, aborted stream does not count as a failure or start a third one.
    await tick(10 * 60_000);
    expect(s.streamRequests()).toBe(2);
  });

  it("polling stops while the tab is hidden and goes on when it is shown", async () => {
    let hidden = false;
    const { s, conn } = connect({ hidden: () => hidden });
    conn.start();
    await tick(5100);
    const polls = s.editRequests();
    hidden = true;
    conn.visibilityChanged();
    await tick(60_000);
    expect(s.editRequests()).toBe(polls);
    expect(s.streamRequests()).toBe(1);
  });

  it("polling stops after 30 minutes without input, and input starts it again", async () => {
    const { s, modes, conn } = connect();
    s.answerStream(() => {
      throw new TypeError("network");
    });
    conn.start();
    await tick(29 * 60_000);
    conn.input(); // at 29 min: the idle clock restarts
    await tick(29 * 60_000);
    const during = s.editRequests();
    expect(during).toBeGreaterThan(300);
    await tick(2 * 60_000);
    await tick(10 * 60_000);
    const after = s.editRequests();
    expect(after).toBeLessThan(during + 40);
    await tick(10 * 60_000);
    expect(s.editRequests()).toBe(after);
    expect(modes.at(-1)).toBe("off");
    const before = s.streamRequests();
    conn.input();
    await tick(1500);
    expect(s.streamRequests()).toBeGreaterThan(before);
    expect(s.editRequests()).toBeGreaterThan(after);
  });
});
