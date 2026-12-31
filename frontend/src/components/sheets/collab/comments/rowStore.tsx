import { createContext, useContext, useState, useSyncExternalStore, type ReactNode } from "react";
import type { CommentThread } from "@/api/generated/model";
import type { ViewColumn } from "../../doc/docOps";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import type { LoadedRows, RowValues } from "./rowKey";
import type { Comments } from "./useComments";

/** The rows of a connected table as its grid reads them. */
export interface RowSource extends LoadedRows {
  session: () => string | null;
  subscribe: (onChange: () => void) => () => void;
}

/** A connected table on screen: a data tab, or a table inside a sheet. Its grid keeps this up to date. */
export interface TableOnScreen {
  /** The data tab's key or the object's id. */
  object: string;
  name: string;
  source: RowSource;
  /** All its columns, hidden ones too. */
  columns: readonly ViewColumn[];
  /** The columns its source declares unique. */
  declared: ReadonlySet<string>;
  /** The row of its selected cell. */
  row: number | null;
  /** It is what the person works in: the pane shows its rows. */
  active: boolean;
  /** Selects the table and this row, and brings the row into view; null: the table alone. */
  show: (row: number | null) => void;
}

export type RowKeyState = { status: "loading" | "off" | "error" } | { status: "ready"; columns: readonly string[] };

/** A row picked for a new comment, with all it could be named by: the key may be chosen, or changed, while the text waits. */
export interface RowTarget {
  object: string;
  row: number;
  values: RowValues;
}

/** The comments on the rows of one table. */
export interface RowSession {
  object: string;
  key: RowKeyState;
  comments: Comments;
  /** There is something to show for this person: they may comment, there is a thread, or the threads could not be read. */
  shown: boolean;
  create: (target: RowTarget, body: string, mentions: string[]) => Promise<string | null>;
  /** Null when saved, else the sentence to show. */
  saveKey: (columns: string[]) => Promise<string | null>;
  peopleForRow: (target: RowTarget) => FindPeople | null;
  peopleForThread: (thread: string) => FindPeople;
}

interface State {
  tables: Readonly<Record<string, TableOnScreen>>;
  sessions: Readonly<Record<string, RowSession>>;
  /** Goes up when the comments may have changed on the server. */
  changes: number;
  /** The last "Comment on this row": the pane answers each new number once. */
  asked: { object: string; seq: number } | null;
  /** The thread a `?comment=` link named, until its table has shown it. */
  linked: CommentThread | null;
}

/** What the grids, the comments pane and the screen know of the connected tables; outside a workbook there is none. */
export class RowStore {
  private state: State = { tables: {}, sessions: {}, changes: 0, asked: null, linked: null };
  private readonly listeners = new Set<() => void>();
  private seq = 0;
  private openPane: () => void = () => undefined;

  readonly get = (): State => this.state;
  readonly subscribe = (onChange: () => void): (() => void) => {
    this.listeners.add(onChange);
    return () => this.listeners.delete(onChange);
  };

  private set(next: Partial<State>): void {
    this.state = { ...this.state, ...next };
    for (const listener of this.listeners) listener();
  }

  putTable(table: TableOnScreen): void {
    this.set({ tables: { ...this.state.tables, [table.object]: table } });
  }

  /** A table scrolled out of view leaves the screen; its session, with a text being written, stays. */
  dropTable(object: string): void {
    const { [object]: gone, ...tables } = this.state.tables;
    if (gone !== undefined) this.set({ tables });
  }

  putSession(session: RowSession): void {
    this.set({ sessions: { ...this.state.sessions, [session.object]: session } });
  }

  refresh(): void {
    this.set({ changes: this.state.changes + 1 });
  }

  /** How the screen opens the comments pane. */
  opensPane(open: () => void): void {
    this.openPane = open;
  }

  /** "Comment on this row": the pane opens, with the row key first when there is none. */
  comment(object: string): void {
    this.seq += 1;
    this.set({ asked: { object, seq: this.seq } });
    this.openPane();
  }

  /** The pane has taken this one: it is not answered again when the pane is opened later. */
  answered(seq: number): void {
    if (seq !== 0 && this.state.asked?.seq === seq) this.set({ asked: null });
  }

  link(thread: CommentThread | null): void {
    this.set({ linked: thread });
  }
}

const Context = createContext<RowStore | null>(null);

export function RowCommentsProvider({ children }: { children: ReactNode }) {
  const [store] = useState(() => new RowStore());
  return <Context.Provider value={store}>{children}</Context.Provider>;
}

export const useRowStore = (): RowStore | null => useContext(Context);

const NO_STORE = () => () => undefined;

/** A part of the store; `pick` must answer the same value while nothing it reads has changed. */
export function useRowState<T>(store: RowStore | null, pick: (state: State) => T, none: T): T {
  const read = () => (store === null ? none : pick(store.get()));
  return useSyncExternalStore(store?.subscribe ?? NO_STORE, read, read);
}

/** The table whose rows the pane is about. */
export function activeTable(state: State): TableOnScreen | null {
  return Object.values(state.tables).find(t => t.active) ?? null;
}
