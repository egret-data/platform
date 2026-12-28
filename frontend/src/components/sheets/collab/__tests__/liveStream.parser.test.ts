import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createSseParser, parseLiveEvent } from "../liveStream";
import { editState } from "./fixtures";

const frame = (event: string, data: unknown, id = 1) => `id: ${id}\nevent: ${event}\ndata: ${JSON.stringify(data)}\n\n`;

describe("SSE parser", () => {
  it("returns an event only once its blank line has arrived, whatever the chunking", () => {
    const text = frame("rev", { rev: 11 }, 7);
    for (let cut = 1; cut < text.length; cut++) {
      const p = createSseParser();
      const first = p.push(text.slice(0, cut));
      const second = p.push(text.slice(cut));
      expect([...first, ...second]).toEqual([{ event: "rev", data: '{"rev":11}', id: "7" }]);
      expect(first).toEqual([]);
    }
  });

  it("splits several events of one chunk and keeps the unfinished tail for the next", () => {
    const p = createSseParser();
    const out = p.push(frame("comments", {}, 1) + frame("refresh", { refresh_point_at: null }, 2) + "event: rev\nda");
    expect(out.map(e => e.event)).toEqual(["comments", "refresh"]);
    expect(p.push('ta: {"rev":1}\n\n').map(e => e.event)).toEqual(["rev"]);
  });

  it("reads CRLF and lone CR line ends, also when the pair is split between chunks", () => {
    const p = createSseParser();
    const text = 'event: rev\r\ndata: {"rev":2}\r\n\r\n';
    const got = [...p.push(text.slice(0, text.indexOf("\r\n\r\n") + 1)), ...p.push(text.slice(text.indexOf("\r\n\r\n") + 1))];
    expect(got).toEqual([{ event: "rev", data: '{"rev":2}', id: null }]);
    // A CR at the very end of a chunk waits for a possible LF, so the lone-CR frame is returned with the next bytes.
    const lone = createSseParser();
    expect(lone.push("event: comments\rdata: {}\r\r")).toEqual([]);
    expect(lone.push(": next\n")).toEqual([{ event: "comments", data: "{}", id: null }]);
  });

  it("ignores comment lines (keep-alives) and a frame that holds only comments", () => {
    const p = createSseParser();
    expect(p.push(": keep-alive\n\n")).toEqual([]);
    expect(p.push(': ping\nevent: comments\ndata: {}\n: another\n\n')).toEqual([{ event: "comments", data: "{}", id: null }]);
  });

  it("joins several data lines with a newline, and strips one leading space only", () => {
    const [e] = createSseParser().push("event: x\ndata: a\ndata:  b\n\n");
    expect(e!.data).toBe("a\n b");
  });

  it("an event without a name is a message and has no meaning here", () => {
    expect(parseLiveEvent({ event: "message", data: "{}", id: null })).toBeNull();
  });

  it("parses each known event with its data and drops an unknown event or bad JSON", () => {
    const hello = editState({ rev: 3 });
    expect(parseLiveEvent({ event: "hello", data: JSON.stringify(hello), id: "1" })).toEqual({ event: "hello", data: hello });
    expect(parseLiveEvent({ event: "bye", data: '{"retry_ms":5000}', id: null })).toEqual({ event: "bye", data: { retry_ms: 5000 } });
    expect(parseLiveEvent({ event: "trashed", data: "{}", id: null })).toEqual({ event: "trashed", data: {} });
    expect(parseLiveEvent({ event: "weather", data: "{}", id: null })).toBeNull();
    expect(parseLiveEvent({ event: "rev", data: "{not json", id: null })).toBeNull();
    expect(parseLiveEvent({ event: "rev", data: '{"rev":"x"}', id: null })).toBeNull();
    expect(parseLiveEvent({ event: "hello", data: "null", id: null })).toBeNull();
  });

  it("parses the co-editing events of the API document as they are, and drops one of the wrong shape", () => {
    const api = JSON.parse(readFileSync("../openapi.json", "utf8"));
    const examples: Record<string, { value: string }> = api.paths["/api/v1/ws/{ws}/sheets/{id}/stream"].get.responses["200"].content["text/event-stream"].examples;
    expect(Object.keys(examples).sort()).toEqual(["edits", "presence", "presence_left", "resync"]);
    for (const { value } of Object.values(examples)) {
      const [raw] = createSseParser().push(value);
      expect(parseLiveEvent(raw!)).toEqual({ event: raw!.event, data: JSON.parse(raw!.data) });
    }
    for (const [event, data] of [
      ["edits", {}],
      ["edits", { rev: 1, author: null, client: "c", steps: [], refresh_min_ms: 250 }],
      ["edits", { rev: 1, author: { id: "1", name: "Lan" }, client: "c", refresh_min_ms: 250 }],
      ["presence", {}],
      ["presence", { client: "c" }],
      ["resync", {}],
    ] as const) {
      expect(parseLiveEvent({ event, data: JSON.stringify(data), id: null })).toBeNull();
    }
  });
});
