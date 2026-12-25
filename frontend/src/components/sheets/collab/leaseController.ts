import { ApiError } from "@/api/client";
import type { EditGrant, EditRequest, EditState } from "@/api/generated/model";
import type { LeaseClient } from "./client";
import type { LeaseGate } from "./gate";
import { leaseCode, stateOf, type LeaseCode } from "./leaseErrors";
import { settleWrite, writeIdFor } from "./writeId";

/** Sentences of spec §9.4 (the server sends the same). */
export const TEXT = {
  another_tab: "You are editing this workbook in another tab.",
  lost: "You no longer have control of this workbook. Your unsent changes are kept in this tab.",
  take_over_forbidden: "Only the workbook owner or an admin can take over.",
  too_many_requests: "Too many people are asking to edit. Try again in a minute.",
  request_closed: "This request is no longer open.",
  unsaved: "Your changes are not saved yet, so control stays with you. Try again in a moment.",
  handover_unsaved: "Your changes could not be saved, so control was not handed over. They are still in this tab; control passes at the deadline unless Done editing saves them first.",
  handing_over: "Control is being handed over. Your change was not made.",
  forbidden: "You do not have permission to do that.",
  failed: "That did not work. Try again.",
} as const;

export type LeaseStatus = "unavailable" | "free" | "starting" | "holder" | "handover" | "other" | "other_tab" | "lost";

export interface LeaseSnapshot {
  status: LeaseStatus;
  /** What is known of the lease: the live view and this tab's own answers, the newest of them. */
  state: EditState | null;
  /** Typing can be committed now. False while someone else has control, while control is being handed over and while the latest revision loads. */
  canEdit: boolean;
  blocked: boolean;
  /** Control is granted and the workbook is being brought up to the revision the grant carries. */
  syncing: boolean;
  /** Who is editing, or who control is going to. */
  who: string | null;
  /** The holder is saving and handing control over to this person. */
  handingTo: string | null;
  /** This tab asked and waits for an answer. */
  asked: boolean;
  /** A sentence to show beside the bar: control lost, a refusal. */
  notice: string | null;
  /** Open asks, for the holder. */
  requests: EditRequest[];
}

export interface LeaseDeps {
  client: LeaseClient;
  /** Commit the open cell editor, send the queued ops, save the document. True when nothing is left unsent. */
  flushAll: () => Promise<boolean>;
  /** Bring the workbook up to this revision before typing is accepted (no-op when it already is). */
  syncTo: (rev: number) => Promise<void>;
  /** Nothing unsent and no open cell editor: control may be given up for being idle. */
  isQuiet: () => boolean;
  /** The page is hidden: the state is not re-read meanwhile. */
  isHidden?: () => boolean;
}

export const IDLE_RELEASE_MS = 10 * 60_000;
const IDLE_CHECK_MS = 30_000;
const FLUSH_RETRY_MS = 2_000;
const FLUSH_TRIES = 4;
const DEFAULT_RENEW_MS = 15_000;
/** A 404 or 405 on start is a proxy or a deploy that does not know the routes yet, not the server's own "not built" (501): ask again after this. */
const ROUTES_MISSING_RETRY_MS = 60_000;

const RECHECK_MS = 5_000;
/**
 * While someone else holds control the server sends no event when their lease runs out: the state is read again this often on
 * average, each time after 50 % to 150 % of it, so the viewers an event reached together do not all read together.
 */
const WATCH_MS = 3_000;
const watchDelay = () => WATCH_MS * (0.5 + Math.random());
/** Back on the page: the first read comes within this. */
const RESUME_MS = 1_000;
/** The re-read extends the login (a stream does not), so like the poll it stops after this long without input (spec §6). */
export const WATCH_IDLE_MS = 30 * 60_000;
const sleep = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));

const notBuilt = (error: unknown) => error instanceof ApiError && error.status === 501;
const routesMissing = (error: unknown) => error instanceof ApiError && (error.status === 404 || error.status === 405);

/**
 * One browser tab's side of the edit lease (spec §4): it asks for control on the first edit, keeps it with renewals,
 * hands it over after saving, and gives it back on Done editing, idle or page close. It knows no React: the hook binds it
 * to the screen. A server without the routes (501) makes it `unavailable` for good, and then it sends nothing and blocks nothing.
 */
export class LeaseController implements LeaseGate {
  /** The server does not have the lease routes (501): for good. */
  private unavailable = false;
  /** A 404 or 405 on start: no lease until this time, then the next write asks again. */
  private unavailableUntil = 0;
  /** A hand-over whose saves all failed: it is not started again until the live view says the hand-over is over. */
  private handOverStalled = false;
  private leaseId: string | null = null;
  private view: EditState | null = null;
  private flight: Promise<boolean> | null = null;
  private syncing = false;
  private handingOut = false;
  private lostNotice: string | null = null;
  private lostPending = false;
  private notice: string | null = null;
  private askId: string | null = null;
  private startedFor = new Set<string>();
  private renewTimer: ReturnType<typeof setInterval> | null = null;
  private idleTimer: ReturnType<typeof setInterval> | null = null;
  private lastInput = Date.now();
  /** The last sign of a reader, scrolling included: only the re-read uses it, scrolling does not keep control. */
  private lastSeen = Date.now();
  /** Goes up with every state taken in: an answer to a read asked before the last of them is old and is dropped. */
  private heard = 0;
  private disposed = false;
  private watchTimer: ReturnType<typeof setTimeout> | null = null;
  private checkedAt = -RECHECK_MS;
  /** Counts `pagehide`s and unmounts: a lease granted after one of them is given back at once. */
  private leaves = 0;
  private listeners = new Set<() => void>();
  private snap: LeaseSnapshot;

  constructor(private deps: LeaseDeps) {
    this.snap = this.build();
  }

  /** The screen's latest callbacks (they close over state that changes on every render). */
  bind(next: Pick<LeaseDeps, "flushAll" | "syncTo" | "isQuiet">) {
    this.deps = { ...this.deps, ...next };
  }

  // --- external store ---------------------------------------------------------------------------------------------------
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };
  getSnapshot = (): LeaseSnapshot => this.snap;

  private emit() {
    this.snap = this.build();
    for (const listener of this.listeners) listener();
  }

  private viewStatus(): LeaseStatus {
    const v = this.view;
    if (v === null || v.status === "free") return v?.handover?.this_client === true ? "starting" : "free";
    // The view says this very tab holds control, but this tab holds none (it gave it up, or the event is older than its release):
    // a late event must not lock the tab out of its own workbook. The next write asks again and the server decides.
    // While this tab's own start is still in flight the stream can already say so (its event beats the response): not "other".
    if (v.holder !== null && v.holder.you && v.holder.this_client && this.leaseId === null) return this.flight === null ? "free" : "starting";
    if (v.handover?.this_client === true) return "starting";
    if (v.holder !== null && v.holder.you && !v.holder.this_client) return "other_tab";
    if (v.holder === null && v.handover?.reason === "own_tab") return "other_tab";
    return "other";
  }

  /** No lease routes now: for good (501) or for a minute (404, 405). */
  private off(): boolean {
    return this.unavailable || Date.now() < this.unavailableUntil;
  }

  private status(): LeaseStatus {
    if (this.off()) return "unavailable";
    if (this.leaseId !== null) return this.handingOut ? "handover" : "holder";
    if (this.lostNotice !== null) return "lost";
    if (this.flight !== null) return "starting";
    return this.viewStatus();
  }

  blocked = (): boolean => {
    if (this.off()) return false;
    // Handing control over: this tab still holds the lease (its own saves go through) but typing is off, the toolbars too.
    if (this.leaseId !== null) return this.handingOut;
    if (this.lostPending) return true;
    const s = this.viewStatus();
    return s === "other" || s === "other_tab";
  };

  lost = (): boolean => !this.off() && this.leaseId === null && this.lostNotice !== null;

  private who(): string | null {
    return this.view?.holder?.user.name ?? this.view?.handover?.to.name ?? null;
  }

  refusal = (): string | null => {
    if (!this.blocked()) return null;
    if (this.leaseId !== null) return TEXT.handing_over;
    if (this.lostPending) return TEXT.lost;
    if (this.viewStatus() === "other_tab") return TEXT.another_tab;
    return `${this.who() ?? "Someone"} is editing this workbook.`;
  };

  private build(): LeaseSnapshot {
    const status = this.status();
    const blocked = this.blocked();
    const view = this.view;
    return {
      status,
      state: view,
      blocked,
      syncing: this.syncing,
      canEdit: !blocked && !this.handingOut && !this.syncing,
      who: this.who(),
      handingTo: this.handingOut ? (view?.handover?.to.name ?? null) : null,
      asked: this.askId !== null,
      notice: this.notice ?? this.lostNotice,
      requests: this.leaseId !== null && view !== null ? view.requests : [],
    };
  }

  /** Waits for the holder to let go: until the grace is over, or the live view says control is ready (or no longer coming). */
  private waker: (() => void) | null = null;
  private untilReady(ms: number): Promise<void> {
    return new Promise<void>(resolve => {
      const done = () => {
        clearTimeout(timer);
        if (this.waker === done) this.waker = null;
        resolve();
      };
      const timer = setTimeout(done, ms);
      this.waker = done;
    });
  }

  private setView(state: EditState) {
    this.view = state;
    this.heard += 1;
    // Any state of the server answers what a loss without one left open.
    this.lostPending = false;
    if (this.waker !== null && (state.handover?.this_client !== true || state.handover.ready)) this.waker();
    if (state.handover === null || state.handover === undefined) this.handOverStalled = false;
    if (this.askId !== null && !state.requests.some(r => r.id === this.askId)) this.askId = null;
    this.emit();
    this.watchOther();
  }

  /** Reads the lease. Null when something newer was heard while the answer was on its way. */
  private async read(): Promise<EditState | null> {
    const asked = this.heard;
    const state = await this.deps.client.get();
    return this.heard === asked ? state : null;
  }

  /** Nobody looks at this page: it is hidden, or had no input for 30 minutes. */
  private unwatched(): boolean {
    return this.deps.isHidden?.() === true || Date.now() - this.lastSeen >= WATCH_IDLE_MS;
  }

  /** Another person holds control: read the state again soon, for a lease that ran out sends nothing. */
  private watchOther(delay = watchDelay()) {
    if (this.disposed || this.off() || this.leaseId !== null || this.viewStatus() !== "other" || this.unwatched()) {
      if (this.watchTimer !== null) clearTimeout(this.watchTimer);
      this.watchTimer = null;
      return;
    }
    if (this.watchTimer !== null) return;
    this.watchTimer = setTimeout(() => {
      this.watchTimer = null;
      if (this.unwatched()) return;
      this.checkedAt = Date.now();
      this.read().then(
        state => {
          if (state === null) this.watchOther();
          else this.setLive(state);
        },
        () => this.watchOther(),
      );
    }, delay);
  }

  /** The page was hidden or shown. */
  visibilityChanged() {
    this.watchOther(Math.random() * RESUME_MS);
  }

  /** The person scrolled or did anything else on the page. */
  noteSeen() {
    const away = this.unwatched();
    this.lastSeen = Date.now();
    if (away) this.watchOther(Math.random() * RESUME_MS);
  }

  // --- the gate the writers use -----------------------------------------------------------------------------------------
  ensure = (): Promise<boolean> => {
    if (this.off() || this.disposed) return Promise.resolve(true);
    if (this.flight !== null) return this.flight;
    if (this.leaseId !== null) return Promise.resolve(true);
    if (this.blocked()) return this.recheck();
    return this.begin();
  };

  /**
   * Blocked by another person's lease: the view may be older than the server (a lease that expired sends no event, and a
   * stream's `hello` can carry an earlier snapshot). Read the state once per 5 s before refusing; the server decides.
   */
  private async recheck(): Promise<boolean> {
    if ((!this.lostPending && this.viewStatus() !== "other") || this.leaseId !== null || Date.now() - this.checkedAt < RECHECK_MS) return false;
    this.checkedAt = Date.now();
    try {
      const state = await this.read();
      if (this.disposed) return false;
      if (state !== null) this.setView(state);
    } catch {
      return false;
    }
    if (this.flight !== null) return this.flight;
    if (this.leaseId !== null) return true;
    return this.blocked() ? false : this.begin();
  }

  headers = (owner: object, slot = 0): Record<string, string> => {
    if (this.off()) return {};
    const headers: Record<string, string> = { "X-Egret-Sheet-Write": writeIdFor(owner, slot) };
    if (this.leaseId !== null) headers["X-Egret-Sheet-Lease"] = this.leaseId;
    return headers;
  };

  settle = (owner: object): void => settleWrite(owner);

  refused = (code: LeaseCode, body: unknown): void => {
    const state = stateOf(body);
    if (code === "edit_lost") this.lose(state);
    else if (state !== null) this.setView(state);
  };

  // --- getting control --------------------------------------------------------------------------------------------------
  private begin(): Promise<boolean> {
    const flight: Promise<boolean> = this.run().finally(() => {
      if (this.flight === flight) {
        this.flight = null;
        this.emit();
      }
    });
    this.flight = flight;
    this.emit();
    return flight;
  }

  private async run(): Promise<boolean> {
    let grant: EditGrant | null = null;
    const left = this.leaves;
    for (let tries = 0; grant === null; tries++) {
      try {
        grant = await this.deps.client.start();
      } catch (error) {
        if (this.disposed) return false;
        if (notBuilt(error)) {
          this.goUnavailable();
          return true;
        }
        if (routesMissing(error)) {
          this.unavailableUntil = Date.now() + ROUTES_MISSING_RETRY_MS;
          this.emit();
          return true;
        }
        if (error instanceof ApiError && error.status === 409) {
          const state = stateOf(error.body);
          if (state !== null) this.setView(state);
          const handover = state?.handover;
          // Control is coming to this tab: wait for the holder to finish (or the deadline) and ask again.
          if (handover?.this_client === true && !handover.ready && tries < 3) {
            await this.untilReady(handover.remaining_ms + 100);
            continue;
          }
          return false;
        }
        if (error instanceof ApiError && error.status === 403) {
          this.notice = TEXT.forbidden;
          this.emit();
          return false;
        }
        // The network or the server failed: the write goes without a lease and the next one asks again.
        return true;
      }
    }
    if (this.disposed || this.leaves !== left) {
      // The page or screen went away while the server was answering: the lease exists there and nobody will renew or release it.
      this.deps.client.releaseOnLeave(grant.lease_id);
      return false;
    }
    this.leaseId = grant.lease_id;
    this.lostNotice = null;
    this.lostPending = false;
    this.notice = null;
    this.lastInput = Date.now();
    this.setView(grant.state);
    this.startTimers(grant.renew_every_ms > 0 ? grant.renew_every_ms : DEFAULT_RENEW_MS);
    this.syncing = true;
    this.emit();
    try {
      await this.deps.syncTo(grant.state.rev);
    } catch {
      // The screen reads the latest again on its own; control is ours either way.
    } finally {
      this.syncing = false;
      this.emit();
    }
    return true;
  }

  private goUnavailable() {
    this.unavailable = true;
    this.stopTimers();
    this.emit();
  }

  private startTimers(renewMs: number) {
    this.stopTimers();
    this.renewTimer = setInterval(() => void this.renew(), renewMs);
    this.idleTimer = setInterval(() => {
      if (this.leaseId !== null && !this.handingOut && Date.now() - this.lastInput >= IDLE_RELEASE_MS && this.deps.isQuiet()) void this.done();
    }, IDLE_CHECK_MS);
  }

  private stopTimers() {
    if (this.renewTimer !== null) clearInterval(this.renewTimer);
    if (this.idleTimer !== null) clearInterval(this.idleTimer);
    this.renewTimer = null;
    this.idleTimer = null;
  }

  private async renew() {
    const lease = this.leaseId;
    if (lease === null) return;
    try {
      const state = await this.deps.client.renew(lease);
      if (this.leaseId === lease) this.setView(state);
    } catch (error) {
      if (this.leaseId !== lease) return;
      if (error instanceof ApiError && ((error.status === 409 && leaseCode(error) === "edit_lost") || error.status === 403)) this.lose(stateOf(error.body));
    }
  }

  /** Control is gone (renewal or a write said so): typing stops at once; what was typed stays in the tab. */
  private lose(state: EditState | null) {
    this.stopTimers();
    this.leaseId = null;
    this.handingOut = false;
    // A hand-over notice says control is still held: it is not true now, and it must not hide the lost message.
    this.notice = null;
    this.handOverStalled = false;
    this.lostNotice = TEXT.lost;
    this.lostPending = state === null;
    if (state !== null) this.view = state;
    // No state came with it: what this tab knew said it held the lease, which is no longer true. Until the lease is read again
    // only `lostPending` blocks typing, and the refusal says why.
    else if (this.view !== null) this.view = { ...this.view, status: "free", holder: null };
    this.heard += 1;
    this.emit();
    if (state === null) {
      void this.read().then(
        fresh => {
          if (fresh !== null) this.setView(fresh);
        },
        // Not known yet: the next live state or the next write's own read says.
        () => undefined,
      );
    }
  }

  // --- the live view tells ----------------------------------------------------------------------------------------------
  setLive(state: EditState | null) {
    if (state === null || this.off() || this.disposed) return;
    this.setView(state);
    if (this.leaseId !== null) {
      this.maybeHandOver();
      return;
    }
    if (state.handover?.this_client === true && this.flight === null && !this.lostPending) void this.begin();
    // An ask nobody answered for long enough: this tab may begin a hand-over itself.
    const mine = this.askId === null ? undefined : state.requests.find(r => r.id === this.askId);
    if (mine?.can_start === true && !this.startedFor.has(mine.id) && this.flight === null) {
      this.startedFor.add(mine.id);
      void this.begin();
    }
  }

  noteInput() {
    this.lastInput = Date.now();
    this.noteSeen();
  }

  // --- giving control up ------------------------------------------------------------------------------------------------
  private async saved(): Promise<boolean> {
    try {
      return await this.deps.flushAll();
    } catch {
      return false;
    }
  }

  private async giveUp(lease: string) {
    try {
      await this.deps.client.release(lease);
    } catch {
      // Already gone, or the network failed: the time to live ends it.
    }
    if (this.leaseId !== lease) return;
    this.stopTimers();
    this.leaseId = null;
    this.handingOut = false;
    if (this.view !== null) this.view = { ...this.view, status: this.view.handover === null ? "free" : "reserved", holder: null };
    this.emit();
  }

  private maybeHandOver() {
    const handover = this.view?.handover;
    if (this.leaseId !== null && !this.handingOut && !this.handOverStalled && handover !== null && handover !== undefined && !handover.this_client) void this.handOver();
  }

  private async handOver() {
    const lease = this.leaseId;
    if (lease === null) return;
    this.handingOut = true;
    this.emit();
    // The save may fail (offline, a conflict): control is not released before the deadline; the server grants it to the receiver then
    // and the next write or renewal says `edit_lost`. What was not saved stays in this tab.
    for (let i = 0; i < FLUSH_TRIES; i++) {
      if (await this.saved()) {
        if (this.leaseId === lease) await this.giveUp(lease);
        return;
      }
      if (this.leaseId !== lease) return;
      await sleep(FLUSH_RETRY_MS);
    }
    // Nothing was saved. This tab keeps its lease (the server hands control over at the deadline, and the next renewal says so),
    // but it must not sit in "handover" with Done editing hidden: the person gets the bar back and is told.
    if (this.leaseId === lease) {
      this.handingOut = false;
      this.handOverStalled = true;
      this.notice = TEXT.handover_unsaved;
      this.emit();
    }
  }

  /** Done editing. */
  done = async (): Promise<void> => {
    const lease = this.leaseId;
    if (lease === null || this.handingOut) return;
    this.handingOut = true;
    this.notice = null;
    this.emit();
    if (await this.saved()) {
      if (this.leaseId === lease) await this.giveUp(lease);
      return;
    }
    if (this.leaseId === lease) {
      this.handingOut = false;
      this.notice = TEXT.unsaved;
      this.emit();
    }
  };

  /** `pagehide`: give control up in a request that outlives the page. */
  leave = (): void => {
    this.leaves++;
    const lease = this.leaseId;
    if (lease === null) return;
    this.deps.client.releaseOnLeave(lease);
    // The server has the release now. A page restored from the back-forward cache must not go on with a dead lease (renewals
    // and writes would answer `edit_lost`): it holds none, and the next write asks for a new one.
    this.stopTimers();
    this.leaseId = null;
    this.handingOut = false;
    if (this.view !== null) this.view = { ...this.view, status: this.view.handover === null ? "free" : "reserved", holder: null };
    this.emit();
  };

  /** The screen mounted it (again: StrictMode runs an effect, cleans it up and runs it again on the same controller). */
  activate() {
    this.disposed = false;
  }

  dispose() {
    if (this.disposed) return;
    this.leave();
    this.disposed = true;
    this.stopTimers();
    if (this.watchTimer !== null) clearTimeout(this.watchTimer);
    this.watchTimer = null;
  }

  // --- the person's buttons ---------------------------------------------------------------------------------------------
  private async act(request: () => Promise<EditState>): Promise<boolean> {
    this.notice = null;
    try {
      const state = await request();
      this.setView(state);
      return true;
    } catch (error) {
      if (error instanceof ApiError) {
        const body = stateOf(error.body);
        if (body !== null) this.setView(body);
        this.notice = (TEXT as Record<string, string>)[error.code ?? ""] ?? (error.status === 403 ? TEXT.forbidden : TEXT.failed);
      } else this.notice = TEXT.failed;
      this.emit();
      return false;
    }
  }

  takeOver = async (): Promise<void> => {
    if (await this.act(() => this.deps.client.takeOver())) void this.begin();
  };

  moveHere = async (): Promise<void> => {
    if (await this.act(() => this.deps.client.moveHere())) void this.begin();
  };

  ask = async (): Promise<void> => {
    this.notice = null;
    try {
      const request = await this.deps.client.ask();
      this.askId = request.id;
      this.emit();
    } catch (error) {
      this.notice = error instanceof ApiError ? ((TEXT as Record<string, string>)[error.code ?? ""] ?? TEXT.failed) : TEXT.failed;
      this.emit();
    }
  };

  cancelAsk = async (): Promise<void> => {
    const id = this.askId;
    if (id === null) return;
    this.askId = null;
    this.emit();
    try {
      await this.deps.client.cancelAsk(id);
    } catch {
      // Closed already.
    }
  };

  answer = async (request: string, give: boolean): Promise<void> => {
    const lease = this.leaseId;
    if (lease === null) return;
    const ok = await this.act(() => this.deps.client.answer(request, lease, give));
    if (ok) this.maybeHandOver();
    if (!ok && this.view !== null) {
      this.view = { ...this.view, requests: this.view.requests.filter(r => r.id !== request) };
      this.emit();
    }
  };

  dismissNotice = (): void => {
    this.notice = null;
    this.lostNotice = null;
    this.emit();
  };
}
