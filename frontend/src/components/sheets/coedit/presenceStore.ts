import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { sheetsSendPresence } from "@/api/generated/sheets/sheets";
import type { CellRange, Person, PresenceEvent, PresenceRequest } from "@/api/generated/model";

/** A tab that has sent nothing for this long is gone (the plan's time limit). */
export const PRESENCE_GONE_MS = 30_000;
/** How long a name tag stays after a person's selection moves. */
export const PRESENCE_TAG_MS = 3_000;
/** At most five requests a second. */
export const PRESENCE_SEND_INTERVAL_MS = 200;
/** The latest place is sent again this often, so a tab that does not move stays here (the limit is 10–15 s). */
export const PRESENCE_KEEPALIVE_MS = 12_000;
/** A tab that timed out quietly and comes back within this long is not announced as joining again. */
export const PRESENCE_QUIET_REJOIN_MS = 60_000;
/** A screen reader hears who joined or left at most once in this long. */
export const PRESENCE_ANNOUNCE_COOLDOWN_MS = 10_000;
export const PRESENCE_COLOR_COUNT = 8;
export const PRESENCE_INK = "var(--presence-ink)";

export const presenceColorVar = (index: number): string =>
  `var(--presence-${((Math.trunc(index) % PRESENCE_COLOR_COUNT) + PRESENCE_COLOR_COUNT) % PRESENCE_COLOR_COUNT})`;

export interface PresenceEntry {
  client: string;
  user: Person | null;
  name: string;
  color: number;
  tab: string | null;
  sel: CellRange | null;
  object: string | null;
  editing: boolean;
  status: "editing" | "viewing";
  /** This person's other browser tab (same signed-in user, a different client). */
  myOtherTab: boolean;
  updatedAt: number;
}

export interface PresenceRosterPerson {
  client: string;
  user: Person | null;
  name: string;
  color: number;
  tab: string | null;
  editing: boolean;
  status: "editing" | "viewing";
  myOtherTab: boolean;
}

export interface PresenceAnnouncement {
  text: string;
  seq: number;
}

export interface PresencePlace {
  sel: CellRange | null;
  object: string | null;
}

/**
 * Where a person's cursor is on the sheet. T12 replaces this one lookup with `remap(position, steps)` so a selection
 * moves with rows inserted, deleted or moved since the event arrived; the rest of the presence code only asks this.
 */
export function placeOf(entry: PresenceEntry): PresencePlace {
  return { sel: entry.sel, object: entry.object };
}

/** The person's fixed colour (0..7) when the server sent none: a stable hash of their id. */
export function hashPresenceColor(userId: string): number {
  let h = 2166136261;
  for (let i = 0; i < userId.length; i++) {
    h ^= userId.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0) % PRESENCE_COLOR_COUNT;
}

/** The first colour from `userId`'s hash that nobody else has; after 8 people it wraps. */
export function assignPresenceColor(userId: string, taken: ReadonlySet<number>): number {
  const start = hashPresenceColor(userId);
  for (let n = 0; n < PRESENCE_COLOR_COUNT; n++) {
    const c = (start + n) % PRESENCE_COLOR_COUNT;
    if (!taken.has(c)) return c;
  }
  return start;
}

interface Stored extends PresenceEntry {
  userKey: string;
}

export interface PresenceStoreOptions {
  ownClient: string;
  ownUserId?: string | null;
  now?: () => number;
  goneMs?: number;
  announceCooldownMs?: number;
}

type Listener = () => void;

const EMPTY_ROSTER: readonly PresenceRosterPerson[] = [];
const EMPTY_ENTRIES: readonly PresenceEntry[] = [];

/**
 * Presence of the other browser tabs on one workbook. A cursor move only notifies the cursor channel (the canvas painter);
 * the React roster snapshot and its subscribers see joins, leaves, sheet and editing changes only, so moving cursors
 * causes no React render. With co-editing off the store is disabled: it takes no events and runs no timers.
 */
export class PresenceStore {
  private readonly ownClient: string;
  private ownUserId: string | null;
  private readonly now: () => number;
  private readonly goneMs: number;
  private readonly announceCooldownMs: number;
  private enabled = false;
  private disposed = false;
  private readonly byClient = new Map<string, Stored>();
  private readonly userTabs = new Map<string, Set<string>>();
  private readonly userColors = new Map<string, number>();
  private readonly quietRejoins = new Map<string, { userKey: string; until: number }>();
  private expiryTimer: ReturnType<typeof setTimeout> | null = null;
  private announceTimer: ReturnType<typeof setTimeout> | null = null;
  private announceQueue: string[] = [];
  private lastAnnouncedAt: number | null = null;
  private announcement: PresenceAnnouncement = { text: "", seq: 0 };
  private entriesCache: readonly PresenceEntry[] | null = null;
  private rosterCache: readonly PresenceRosterPerson[] | null = null;
  private rosterDirty = true;
  private readonly cursorListeners = new Set<Listener>();
  private readonly rosterListeners = new Set<Listener>();
  private readonly announcementListeners = new Set<Listener>();

  constructor(options: PresenceStoreOptions) {
    this.ownClient = options.ownClient;
    this.ownUserId = options.ownUserId ?? null;
    this.now = options.now ?? (() => Date.now());
    this.goneMs = options.goneMs ?? PRESENCE_GONE_MS;
    this.announceCooldownMs = options.announceCooldownMs ?? PRESENCE_ANNOUNCE_COOLDOWN_MS;
  }

  setOwnUserId(ownUserId: string | null): void {
    this.ownUserId = ownUserId;
  }

  setEnabled(enabled: boolean): void {
    if (this.disposed || this.enabled === enabled) return;
    this.enabled = enabled;
    if (!enabled) {
      this.clearTimers();
      this.announceQueue = [];
      this.quietRejoins.clear();
      if (this.byClient.size > 0) {
        this.byClient.clear();
        this.userTabs.clear();
        this.userColors.clear();
        this.entriesCache = null;
        this.rosterDirty = true;
        this.notifyCursor();
        this.notifyRoster();
      }
      return;
    }
    this.armExpiry();
    this.flushAnnouncement(this.now());
  }

  isEnabled(): boolean {
    return this.enabled;
  }

  dispose(): void {
    this.disposed = true;
    this.enabled = false;
    this.clearTimers();
  }

  apply(event: PresenceEvent): void {
    if (!this.enabled || this.disposed) return;
    // My own tab's echo. Another person can send this tab's client id, so the user counts too.
    if (!event.left && event.client === this.ownClient && (this.ownUserId === null || event.user?.id === this.ownUserId)) return;
    const now = this.now();
    if (event.left) {
      this.quietRejoins.delete(event.client);
      this.removeClient(event.client, now);
      return;
    }
    const userKey = event.user?.id ?? `client:${event.client}`;
    const myOtherTab = this.ownUserId !== null && event.user !== null && event.user.id === this.ownUserId;
    const name = myOtherTab ? "You, another tab" : (event.user?.name ?? "Someone");
    const previouslyQuiet = this.quietRejoins.get(event.client);
    const quiet = previouslyQuiet !== undefined && previouslyQuiet.userKey === userKey && previouslyQuiet.until > now;
    if (previouslyQuiet !== undefined) this.quietRejoins.delete(event.client);
    const previous = this.byClient.get(event.client);
    if (previous !== undefined && previous.userKey !== userKey) this.detachUser(event.client, previous.userKey);
    const wasNewUser = !this.userTabs.has(userKey);
    const color = this.colorFor(event.client, userKey, event.color, previous?.color ?? null);
    const next: Stored = {
      client: event.client,
      user: event.user,
      name,
      color,
      tab: event.tab,
      sel: event.sel,
      object: event.object,
      editing: event.editing,
      status: event.editing ? "editing" : "viewing",
      myOtherTab,
      updatedAt: now,
      userKey,
    };
    let tabs = this.userTabs.get(userKey);
    if (tabs === undefined) {
      tabs = new Set();
      this.userTabs.set(userKey, tabs);
    }
    tabs.add(event.client);
    const rosterChanged = previous === undefined || rosterKey(previous) !== rosterKey(next);
    this.byClient.set(event.client, next);
    this.entriesCache = null;
    if (rosterChanged) this.rosterDirty = true;
    this.notifyCursor();
    if (rosterChanged) this.notifyRoster();
    this.armExpiry();
    if (wasNewUser && !quiet) this.queueAnnouncement(`${name} joined`);
  }

  current(client: string): PresenceEntry | null {
    return this.byClient.get(client) ?? null;
  }

  entries(): readonly PresenceEntry[] {
    if (this.entriesCache === null) {
      this.entriesCache = this.byClient.size === 0 ? EMPTY_ENTRIES : [...this.byClient.values()];
    }
    return this.entriesCache;
  }

  getRosterSnapshot(): readonly PresenceRosterPerson[] {
    if (this.rosterCache !== null && !this.rosterDirty) return this.rosterCache;
    this.rosterCache =
      this.byClient.size === 0
        ? EMPTY_ROSTER
        : [...this.byClient.values()].map(({ client, user, name, color, tab, editing, status, myOtherTab }) => ({
            client,
            user,
            name,
            color,
            tab,
            editing,
            status,
            myOtherTab,
          }));
    this.rosterDirty = false;
    return this.rosterCache;
  }

  getAnnouncement(): PresenceAnnouncement {
    return this.announcement;
  }

  subscribeCursor(listener: Listener): () => void {
    this.cursorListeners.add(listener);
    return () => {
      this.cursorListeners.delete(listener);
    };
  }

  subscribeRoster(listener: Listener): () => void {
    this.rosterListeners.add(listener);
    return () => {
      this.rosterListeners.delete(listener);
    };
  }

  subscribeAnnouncement(listener: Listener): () => void {
    this.announcementListeners.add(listener);
    return () => {
      this.announcementListeners.delete(listener);
    };
  }

  private colorFor(client: string, userKey: string, preferred: number | null, existingColor: number | null): number {
    const known = this.userColors.get(userKey);
    if (known !== undefined) return known;
    const used = new Set<number>();
    for (const entry of this.byClient.values()) {
      if (entry.client !== client && entry.userKey !== userKey) used.add(entry.color);
    }
    let color =
      existingColor ?? (preferred !== null && Number.isInteger(preferred) && preferred >= 0 && preferred < PRESENCE_COLOR_COUNT ? preferred : hashPresenceColor(userKey));
    for (let n = 0; n < PRESENCE_COLOR_COUNT && used.has(color); n++) color = (color + 1) % PRESENCE_COLOR_COUNT;
    this.userColors.set(userKey, color);
    return color;
  }

  private removeClient(client: string, now: number): void {
    const entry = this.byClient.get(client);
    if (entry === undefined) return;
    this.byClient.delete(client);
    const lastTab = this.detachUser(client, entry.userKey);
    this.entriesCache = null;
    this.rosterDirty = true;
    this.notifyCursor();
    this.notifyRoster();
    this.armExpiry();
    if (lastTab) this.queueAnnouncement(`${entry.name} left`);
    void now;
  }

  /** Takes one tab off its person; true when it was that person's last tab. */
  private detachUser(client: string, userKey: string): boolean {
    const tabs = this.userTabs.get(userKey);
    if (tabs === undefined) return false;
    tabs.delete(client);
    if (tabs.size > 0) return false;
    this.userTabs.delete(userKey);
    this.userColors.delete(userKey);
    return true;
  }

  private prune(now: number): void {
    let changed = false;
    const gone: string[] = [];
    for (const [client, quiet] of [...this.quietRejoins]) {
      if (quiet.until <= now) this.quietRejoins.delete(client);
    }
    for (const [client, entry] of [...this.byClient]) {
      if (entry.updatedAt + this.goneMs <= now) {
        this.byClient.delete(client);
        this.quietRejoins.set(client, { userKey: entry.userKey, until: now + PRESENCE_QUIET_REJOIN_MS });
        if (this.detachUser(client, entry.userKey)) gone.push(entry.name);
        changed = true;
      }
    }
    if (!changed) {
      this.armExpiry();
      return;
    }
    this.entriesCache = null;
    this.rosterDirty = true;
    this.notifyCursor();
    this.notifyRoster();
    this.armExpiry();
    for (const name of gone) this.queueAnnouncement(`${name} left`);
  }

  private armExpiry(): void {
    if (!this.enabled || this.disposed || this.byClient.size === 0) {
      if (this.expiryTimer !== null) clearTimeout(this.expiryTimer);
      this.expiryTimer = null;
      return;
    }
    // One timer for the earliest expiry; a newer update only moves its own deadline later, so an earlier timer firing
    // finds nothing gone and re-arms for the next one.
    if (this.expiryTimer !== null) return;
    let earliest = Infinity;
    for (const entry of this.byClient.values()) earliest = Math.min(earliest, entry.updatedAt + this.goneMs);
    const delay = Math.max(0, earliest - this.now());
    this.expiryTimer = setTimeout(() => {
      this.expiryTimer = null;
      this.prune(this.now());
    }, delay);
  }

  private queueAnnouncement(text: string): void {
    if (!this.enabled || this.disposed) return;
    this.announceQueue.push(text);
    this.flushAnnouncement(this.now());
    if (this.announceQueue.length === 0 || this.announceTimer !== null) return;
    const elapsed = this.lastAnnouncedAt === null ? this.announceCooldownMs : this.now() - this.lastAnnouncedAt;
    this.announceTimer = setTimeout(() => {
      this.announceTimer = null;
      this.flushAnnouncement(this.now());
    }, Math.max(0, this.announceCooldownMs - elapsed));
  }

  private flushAnnouncement(now: number): void {
    if (!this.enabled || this.disposed || this.announceQueue.length === 0) return;
    if (this.lastAnnouncedAt !== null && now - this.lastAnnouncedAt < this.announceCooldownMs) return;
    const text = this.announceQueue.splice(0).join(". ");
    this.lastAnnouncedAt = now;
    this.announcement = { text, seq: this.announcement.seq + 1 };
    for (const listener of [...this.announcementListeners]) listener();
  }

  private clearTimers(): void {
    if (this.expiryTimer !== null) clearTimeout(this.expiryTimer);
    if (this.announceTimer !== null) clearTimeout(this.announceTimer);
    this.expiryTimer = null;
    this.announceTimer = null;
  }

  private notifyCursor(): void {
    for (const listener of [...this.cursorListeners]) listener();
  }

  private notifyRoster(): void {
    for (const listener of [...this.rosterListeners]) listener();
  }
}

function rosterKey(entry: PresenceEntry): string {
  return [entry.client, entry.user?.id ?? "", entry.user?.name ?? "", entry.name, entry.color, entry.tab ?? "", entry.editing ? "1" : "0", entry.myOtherTab ? "1" : "0"].join("\u0001");
}

const EMPTY_ANNOUNCEMENT: PresenceAnnouncement = { text: "", seq: 0 };
const noopSubscribe = () => () => undefined;
const emptyRoster = () => EMPTY_ROSTER;
const emptyAnnouncement = () => EMPTY_ANNOUNCEMENT;

export function usePresenceRoster(store: PresenceStore | null): readonly PresenceRosterPerson[] {
  const subscribe = useCallback((cb: Listener) => (store === null ? () => undefined : store.subscribeRoster(cb)), [store]);
  const snapshot = useCallback(() => (store === null ? EMPTY_ROSTER : store.getRosterSnapshot()), [store]);
  return useSyncExternalStore(store === null ? noopSubscribe : subscribe, store === null ? emptyRoster : snapshot, store === null ? emptyRoster : snapshot);
}

export function usePresenceAnnouncement(store: PresenceStore | null): PresenceAnnouncement {
  const subscribe = useCallback((cb: Listener) => (store === null ? () => undefined : store.subscribeAnnouncement(cb)), [store]);
  const snapshot = useCallback(() => (store === null ? EMPTY_ANNOUNCEMENT : store.getAnnouncement()), [store]);
  return useSyncExternalStore(store === null ? noopSubscribe : subscribe, store === null ? emptyAnnouncement : snapshot, store === null ? emptyAnnouncement : snapshot);
}

/** One store per open workbook. Its enabled state is set from `useWorkbookLive`'s `onPresenceMode` as the mode arrives. */
export function usePresenceStore(ownClient: string, ownUserId: string | null): PresenceStore | null {
  const userIdRef = useRef(ownUserId);
  useEffect(() => {
    userIdRef.current = ownUserId;
  }, [ownUserId]);
  const [store, setStore] = useState<PresenceStore | null>(null);
  useEffect(() => {
    // Created in the effect: React's StrictMode dev mount disposes the first store, and the second is a fresh one.
    const made = new PresenceStore({ ownClient, ownUserId: userIdRef.current });
    setStore(made);
    return () => {
      made.dispose();
      setStore(prev => (prev === made ? null : prev));
    };
  }, [ownClient]);
  useEffect(() => {
    store?.setOwnUserId(ownUserId);
  }, [store, ownUserId]);
  return store;
}

export interface PresenceSenderPlace {
  tab: string;
  sel: CellRange | null;
  editing: boolean;
}

export interface PresenceSenderOptions {
  enabled: boolean;
  client: string;
  post: (req: PresenceRequest) => Promise<unknown> | unknown;
  intervalMs?: number;
  isHidden?: () => boolean;
  now?: () => number;
}

export interface PresenceSender {
  update: (place: PresenceSenderPlace) => void;
  setEnabled: (enabled: boolean) => void;
  visibilityChanged: () => void;
  dispose: () => void;
}

const placeKey = (place: PresenceSenderPlace): string => `${place.tab}\u0001${place.sel === null ? "" : `${place.sel.r0},${place.sel.c0},${place.sel.r1},${place.sel.c1}`}\u0001${place.editing ? "1" : "0"}`;

/**
 * Sends this tab's place at most five times a second, always ending with the latest place. While the page is visible
 * the latest place goes again every 10–15 s so an idle tab stays here; a hidden page sends no moved selection but
 * keeps itself here with one quiet message per interval (the same place it last showed). A failed request is never
 * retried (the next place or keep-alive replaces it).
 */
export function createPresenceSender(options: PresenceSenderOptions): PresenceSender {
  const intervalMs = options.intervalMs ?? PRESENCE_SEND_INTERVAL_MS;
  const now = options.now ?? (() => Date.now());
  const isHidden = options.isHidden ?? (() => typeof document !== "undefined" && document.visibilityState === "hidden");
  let enabled = options.enabled;
  let disposed = false;
  let latest: PresenceSenderPlace | null = null;
  let lastSentKey: string | null = null;
  let lastSentPlace: PresenceSenderPlace | null = null;
  let lastSentAt = -Infinity;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let keepaliveTimer: ReturnType<typeof setTimeout> | null = null;

  const clearMoveTimer = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  };
  const clearKeepalive = () => {
    if (keepaliveTimer !== null) clearTimeout(keepaliveTimer);
    keepaliveTimer = null;
  };
  const clearTimers = () => {
    clearMoveTimer();
    clearKeepalive();
  };

  const armKeepalive = () => {
    clearKeepalive();
    if (!enabled || disposed || lastSentPlace === null) return;
    const delay = Math.max(0, lastSentAt + PRESENCE_KEEPALIVE_MS - now());
    keepaliveTimer = setTimeout(() => {
      keepaliveTimer = null;
      if (!enabled || disposed || lastSentPlace === null) return;
      // Hidden: the same quiet place goes out, never a selection moved behind the tab. Visible: the latest place.
      const place = isHidden() ? lastSentPlace : (latest ?? lastSentPlace);
      const wait = Math.max(0, intervalMs - (now() - lastSentAt));
      if (wait > 0) {
        timer = setTimeout(() => {
          timer = null;
          if (enabled && !disposed && lastSentPlace !== null) send(isHidden() ? lastSentPlace : (latest ?? lastSentPlace));
        }, wait);
        return;
      }
      send(place);
    }, delay);
  };

  const send = (place: PresenceSenderPlace) => {
    const at = now();
    lastSentKey = placeKey(place);
    lastSentPlace = { ...place };
    lastSentAt = at;
    const body: PresenceRequest = { client: options.client, tab: place.tab, sel: place.sel, editing: place.editing };
    try {
      void Promise.resolve(options.post(body)).catch(() => undefined);
    } catch {
      /* dropped: the next place or keep-alive replaces it; presence is never retried */
    }
    armKeepalive();
  };

  const kick = () => {
    clearMoveTimer();
    if (!enabled || disposed || latest === null) return;
    if (isHidden()) {
      if (lastSentPlace !== null) armKeepalive();
      return;
    }
    const key = placeKey(latest);
    if (key === lastSentKey) {
      if (lastSentPlace !== null && keepaliveTimer === null) armKeepalive();
      return;
    }
    const at = now();
    const wait = Math.max(0, intervalMs - (at - lastSentAt));
    if (wait > 0) {
      timer = setTimeout(() => {
        timer = null;
        kick();
      }, wait);
      return;
    }
    send(latest);
  };

  return {
    update(place) {
      latest = { ...place };
      if (!enabled || disposed) return;
      if (isHidden()) {
        if (lastSentPlace !== null) armKeepalive();
        return;
      }
      kick();
    },
    setEnabled(next) {
      if (disposed || enabled === next) return;
      enabled = next;
      if (!enabled) {
        clearTimers();
        return;
      }
      lastSentKey = null;
      if (latest !== null) kick();
    },
    visibilityChanged() {
      if (disposed) return;
      if (isHidden()) {
        clearMoveTimer();
        if (enabled && lastSentPlace !== null) armKeepalive();
        return;
      }
      if (enabled) kick();
    },
    dispose() {
      disposed = true;
      enabled = false;
      clearTimers();
      latest = null;
      lastSentPlace = null;
      lastSentKey = null;
    },
  };
}

/** The live presence sender for one open workbook: generated client, 5/s throttle, keep-alive, nothing moved while hidden. */
export function usePresenceSender(ws: string, id: string, client: string, enabled: boolean): (place: PresenceSenderPlace) => void {
  const ref = useRef<PresenceSender | null>(null);
  const enabledRef = useRef(enabled);
  useEffect(() => {
    enabledRef.current = enabled;
  }, [enabled]);
  useEffect(() => {
    // Created in the effect: React's StrictMode dev mount disposes the first object, and the second is a fresh one.
    const sender = createPresenceSender({
      enabled: enabledRef.current,
      client,
      // The generated fetcher directly (FE-DATA-2 exception): a throttled fire-and-forget POST from an effect, with no
      // query cache to invalidate or retry.
      post: async (body: PresenceRequest) => {
        await sheetsSendPresence(ws, id, body);
      },
    });
    ref.current = sender;
    const onVisibility = () => sender.visibilityChanged();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      sender.dispose();
      if (ref.current === sender) ref.current = null;
    };
  }, [ws, id, client]);
  useEffect(() => {
    ref.current?.setEnabled(enabled);
  }, [enabled]);
  return useCallback(
    (place: PresenceSenderPlace) => {
      ref.current?.update(place);
    },
    [],
  );
}
