import { UnauthorizedError } from "@/api/client";
import type { EditsEvent, PresenceEvent, ResyncEvent } from "@/api/generated/model";
import type { EditState, LiveEvent, RevEvent } from "./types";

export interface RawEvent {
  event: string;
  data: string;
  id: string | null;
}

function frameOf(frame: string): RawEvent | null {
  let event = "";
  let id: string | null = null;
  const data: string[] = [];
  for (const line of frame.split("\n")) {
    if (line === "" || line.startsWith(":")) continue;
    const colon = line.indexOf(":");
    const field = colon < 0 ? line : line.slice(0, colon);
    const value = colon < 0 ? "" : line.slice(colon + 1).replace(/^ /, "");
    if (field === "event") event = value;
    else if (field === "data") data.push(value);
    else if (field === "id") id = value;
  }
  if (event === "" && data.length === 0) return null;
  return { event: event === "" ? "message" : event, data: data.join("\n"), id };
}

/**
 * The `text/event-stream` framing of the WHATWG spec: blocks end at a blank line, lines end in LF, CRLF or CR (a CR at the
 * end of a chunk waits for the next one, which may begin with its LF), `:` lines are comments, several `data:` lines join
 * with a newline. A chunk may cut anywhere; an event is returned once its blank line has arrived.
 */
export function createSseParser(): { push: (chunk: string) => RawEvent[] } {
  let buffer = "";
  return {
    push(chunk) {
      buffer += chunk;
      const held = buffer.endsWith("\r") ? "\r" : "";
      const ready = (held === "" ? buffer : buffer.slice(0, -1)).replace(/\r\n|\r/g, "\n");
      const blocks = ready.split("\n\n");
      buffer = (blocks.pop() ?? "") + held;
      const out: RawEvent[] = [];
      for (const block of blocks) {
        const raw = frameOf(block);
        if (raw !== null) out.push(raw);
      }
      return out;
    },
  };
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const num = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);

export function parseEditState(v: unknown): EditState | null {
  return isObject(v) && typeof v.status === "string" && num(v.rev) && num(v.layout_rev) && num(v.doc_rev) ? (v as unknown as EditState) : null;
}

/** One frame as an S5 event, or null for an event this client does not know (a later spec adds some) or data of the wrong shape. */
export function parseLiveEvent(raw: RawEvent): LiveEvent | null {
  let data: unknown;
  if (raw.data === "") data = {};
  else {
    try {
      data = JSON.parse(raw.data);
    } catch {
      return null;
    }
  }
  switch (raw.event) {
    case "hello":
    case "state": {
      const state = parseEditState(data);
      return state === null ? null : { event: raw.event, data: state };
    }
    case "rev":
      return isObject(data) && num(data.rev) && num(data.layout_rev) && num(data.doc_rev) ? { event: "rev", data: data as unknown as RevEvent } : null;
    case "refresh":
      return isObject(data) ? { event: "refresh", data: { refresh_point_at: typeof data.refresh_point_at === "string" ? data.refresh_point_at : null } } : null;
    case "comments":
    case "trashed":
    case "revoked":
      return isObject(data) ? { event: raw.event, data: {} } : null;
    case "edits":
      return isObject(data) && num(data.rev) && num(data.refresh_min_ms) && isObject(data.author) && typeof data.client === "string" && Array.isArray(data.steps)
        ? { event: "edits", data: data as unknown as EditsEvent }
        : null;
    case "presence":
      return isObject(data) && typeof data.client === "string" && typeof data.left === "boolean" ? { event: "presence", data: data as unknown as PresenceEvent } : null;
    case "resync":
      return isObject(data) && typeof data.reason === "string" ? { event: "resync", data: data as unknown as ResyncEvent } : null;
    case "bye":
      return isObject(data) && num(data.retry_ms) ? { event: "bye", data: { retry_ms: data.retry_ms } } : null;
    default:
      return null;
  }
}

export type LiveMode = "stream" | "polling" | "off";

export interface LiveConnectionOptions {
  /** `/v1/ws/{ws}/sheets/{id}`, without the `/api` prefix `apiFetch` adds. */
  base: string;
  client: string;
  /** Edited together: the rev to replay `edits` events after, when a connection opens. */
  from?: () => number | null;
  fetcher: (path: string, init?: RequestInit) => Promise<Response>;
  onEvent: (event: LiveEvent) => void;
  onMode: (mode: LiveMode) => void;
  isHidden?: () => boolean;
  /** The server says the person is signed out (a 401 on the stream or a poll): the connection is off for good; the app's normal signed-out path takes over. */
  onUnauthorized?: () => void;
}

export interface LiveConnection {
  start: () => void;
  stop: () => void;
  /** The tab became visible or hidden. */
  visibilityChanged: () => void;
  /** The person did something in the page (keeps polling alive). */
  input: () => void;
}

const HELLO_MS = 5000;
const POLL_MS = 5000;
const RETRY_STREAM_MS = 60_000;
const RECONNECT_MS = 1000;
const IDLE_MS = 30 * 60_000;
/** The server cannot or will not serve this reader (not built, gone, not allowed): ask no more. */
/** Not in it on purpose: a 503 `stream_not_ready` (the server is still warming up) is temporary, so it falls to `failed()`: retry, then polling covers the gap. */
const DEAD = new Set([403, 404, 501]);

function statusOf(error: unknown): number | null {
  if (error instanceof UnauthorizedError) return 401;
  return typeof error === "object" && error !== null && "status" in error && typeof (error as { status: unknown }).status === "number" ? (error as { status: number }).status : null;
}

/**
 * The live view's connection (spec §6.4): one stream per workbook; no `hello` in 5 s, two failed connections in a row or a
 * 429 poll `GET …/edit` every 5 s and retry the stream every 60 s; a hidden tab closes everything and catches up from
 * `hello` when shown; polling also stops after 30 minutes without input (a poll extends the session, a stream does not).
 * A 403, 404 or 501 turns it off for good with no retry and nothing shown: the server of B1 only answers 501.
 */
export function createLiveConnection({ base, client, from, fetcher, onEvent, onMode, isHidden = () => false, onUnauthorized }: LiveConnectionOptions): LiveConnection {
  const query = `?client=${encodeURIComponent(client)}`;
  const streamQuery = () => {
    const at = from?.();
    return at !== null && at !== undefined ? `${query}&from=${encodeURIComponent(String(at))}` : query;
  };
  let mode: LiveMode = "off";
  let running = false;
  let dead = false;
  let idle = false;
  let polling = false;
  let failures = 0;
  let lastInput = Date.now();
  let attempt: { ctl: AbortController; why: "quit" | "no_hello" | null } | null = null;
  let helloTimer: ReturnType<typeof setTimeout> | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;

  const setMode = (next: LiveMode) => {
    if (next === mode) return;
    mode = next;
    onMode(next);
  };
  const clear = (t: ReturnType<typeof setTimeout> | null) => {
    if (t !== null) clearTimeout(t);
    return null;
  };
  const quitAttempt = () => {
    if (attempt !== null) {
      attempt.why = "quit";
      attempt.ctl.abort();
      // Let go of it now: a stream asked for right after (a tab hidden and shown in one breath) must not wait for this one's tail.
      attempt = null;
    }
    helloTimer = clear(helloTimer);
  };
  const quiet = () => {
    quitAttempt();
    reconnectTimer = clear(reconnectTimer);
    pollTimer = clear(pollTimer);
    retryTimer = clear(retryTimer);
    polling = false;
  };
  const goOff = (forGood: boolean) => {
    quiet();
    if (forGood) dead = true;
    setMode("off");
  };

  const stopPolling = () => {
    pollTimer = clear(pollTimer);
    retryTimer = clear(retryTimer);
    polling = false;
  };

  const signedOut = () => {
    goOff(true);
    onUnauthorized?.();
  };

  const poll = async (): Promise<void> => {
    pollTimer = null;
    if (!running || dead || !polling) return;
    if (isHidden()) return; // shown again: visibilityChanged starts over
    if (Date.now() - lastInput > IDLE_MS) {
      idle = true;
      goOff(false);
      return;
    }
    try {
      const res = await fetcher(`${base}/edit${query}`);
      if (!running || dead || !polling) return;
      const state = parseEditState(await res.json());
      if (state !== null) onEvent({ event: "state", data: state });
    } catch (error) {
      if (!running || dead || !polling) return;
      const status = statusOf(error);
      if (status === 401) return signedOut();
      if (status !== null && DEAD.has(status)) return goOff(true);
    }
    if (running && !dead && polling) pollTimer = setTimeout(() => void poll(), POLL_MS);
  };

  const startPolling = () => {
    setMode("polling");
    if (polling) return;
    polling = true;
    void poll();
    const retry = () => {
      if (!running || dead || !polling) return;
      if (attempt === null && !isHidden()) void connect();
      retryTimer = setTimeout(retry, RETRY_STREAM_MS);
    };
    retryTimer = setTimeout(retry, RETRY_STREAM_MS);
  };

  const failed = () => {
    failures += 1;
    if (failures >= 2) startPolling();
    else reconnectTimer = setTimeout(() => void connect(), RECONNECT_MS);
  };

  const connect = async (): Promise<void> => {
    if (!running || dead || attempt !== null) return;
    reconnectTimer = clear(reconnectTimer);
    const mine = { ctl: new AbortController(), why: null as "quit" | "no_hello" | null };
    attempt = mine;
    let gotHello = false;
    let end: "bye" | "terminal" | null = null;
    let retryMs = RECONNECT_MS;
    helloTimer = setTimeout(() => {
      if (!gotHello) {
        mine.why = "no_hello";
        mine.ctl.abort();
      }
    }, HELLO_MS);
    let outcome: "ended" | "error" = "ended";
    let status: number | null = null;
    try {
      const res = await fetcher(`${base}/stream${streamQuery()}`, { headers: { Accept: "text/event-stream" }, signal: mine.ctl.signal });
      const parser = createSseParser();
      const decoder = new TextDecoder();
      const take = (chunk: string) => {
        if (attempt !== mine) return; // this stream was closed (a hidden tab, a stop): what it still held is not heard
        for (const raw of parser.push(chunk)) {
          const event = parseLiveEvent(raw);
          if (event === null) continue;
          if (event.event === "hello") {
            gotHello = true;
            failures = 0;
            helloTimer = clear(helloTimer);
            stopPolling();
            setMode("stream");
          } else if (event.event === "bye") {
            end = "bye";
            retryMs = event.data.retry_ms;
          } else if (event.event === "trashed" || event.event === "revoked") end = "terminal";
          onEvent(event);
        }
      };
      const reader = res.body?.getReader();
      if (reader === undefined) take(await res.text());
      else
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          take(decoder.decode(value, { stream: true }));
        }
    } catch (error) {
      outcome = "error";
      status = statusOf(error);
    }
    if (mine.why !== "quit") helloTimer = clear(helloTimer); // a closed attempt's timer was cleared when it closed; the new attempt's is not its to clear
    if (attempt === mine) attempt = null;
    if (mine.why === "quit" || !running || dead) return;
    if (mine.why === "no_hello") return startPolling();
    if (outcome === "error") {
      if (status === 401) return signedOut();
      if (status !== null && DEAD.has(status)) return goOff(true);
      if (status === 429) return startPolling();
      return failed();
    }
    if (end === "terminal") return goOff(true);
    if (end === "bye") reconnectTimer = setTimeout(() => void connect(), retryMs);
    else if (gotHello) reconnectTimer = setTimeout(() => void connect(), RECONNECT_MS);
    else failed();
  };

  const begin = () => {
    if (!running || dead || idle) return;
    if (isHidden()) {
      setMode("off");
      return;
    }
    failures = 0;
    void connect();
  };

  return {
    start() {
      if (running) return;
      running = true;
      lastInput = Date.now();
      begin();
    },
    stop() {
      running = false;
      goOff(false);
    },
    visibilityChanged() {
      if (!running || dead) return;
      quiet();
      if (isHidden()) setMode("off");
      else begin();
    },
    input() {
      lastInput = Date.now();
      if (!idle) return;
      idle = false;
      quiet();
      begin();
    },
  };
}
