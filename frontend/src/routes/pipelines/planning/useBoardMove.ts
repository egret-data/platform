import { useCallback, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { dbtUpdateIssue } from "@/api/generated/dbt/dbt";
import type {
  DbtPlanningBoard,
  DbtPlanningBoardColumn,
  DbtPlanningIssue,
  DbtPlanningStatus,
  DbtPlanningUpdateIssue,
} from "@/api/generated/model";
import { planningKeys } from "@/api/planning";
import { planErrorMessage } from "./planUi";

type IssueState = Pick<
  DbtPlanningIssue,
  "status" | "state" | "close_reason" | "closed_by" | "closed_at"
>;

export interface BoardMoveOverride {
  number: number;
  to: DbtPlanningStatus;
  seq: number;
  prevStatus: DbtPlanningStatus;
  prev: IssueState;
  restore?: IssueState;
}

export interface BoardMoveRequest {
  number: number;
  tick: number;
}

/**
 * The board as it is shown while a move is in flight: the card sits in its new
 * column at once and the columns' totals follow; the server's answer settles it.
 */
export function applyBoardMoves(
  board: DbtPlanningBoard,
  overrides: ReadonlyMap<number, BoardMoveOverride>,
): DbtPlanningBoard {
  if (overrides.size === 0) return board;
  const columns: DbtPlanningBoardColumn[] = board.columns.map((column) => ({
    ...column,
    items: [...column.items],
  }));
  const ordered = [...overrides.values()].sort((a, b) => a.seq - b.seq);
  for (const move of ordered) {
    let source: DbtPlanningBoardColumn | undefined;
    let issue: DbtPlanningIssue | undefined;
    for (const column of columns) {
      const found = column.items.find((item) => item.number === move.number);
      if (found) {
        source = column;
        issue = found;
        break;
      }
    }
    if (!source || !issue || source.status === move.to) continue;
    source.items = source.items.filter((item) => item.number !== move.number);
    source.total = Math.max(0, source.total - 1);
    const target = columns.find((column) => column.status === move.to);
    if (!target) continue;
    const state: IssueState =
      move.restore ??
      (move.to === "done"
        ? {
            status: "done",
            state: "closed",
            close_reason: "completed",
            closed_by: issue.closed_by,
            closed_at: issue.closed_at ?? new Date().toISOString(),
          }
        : {
            status: move.to,
            state: "open",
            close_reason: null,
            closed_by: null,
            closed_at: null,
          });
    const moved: DbtPlanningIssue = { ...issue, ...state, updated_at: new Date().toISOString() };
    target.items = [moved, ...target.items.filter((item) => item.number !== moved.number)];
    if (target.items.length > 50) target.items = target.items.slice(0, 50);
    target.total += 1;
  }
  return { ...board, columns };
}

function findIssue(
  qc: ReturnType<typeof useQueryClient>,
  ws: string,
  q: string,
  number: number,
): DbtPlanningIssue | undefined {
  const direct = qc.getQueryData<{ data?: DbtPlanningBoard }>(planningKeys.board(ws, q))?.data;
  const boards = direct
    ? [direct]
    : qc
        .getQueriesData<{ data?: DbtPlanningBoard }>({ queryKey: planningKeys.boardRoot(ws) })
        .map(([, value]) => value?.data)
        .filter((value): value is DbtPlanningBoard => Boolean(value));
  for (const board of boards) {
    for (const column of board.columns) {
      const found = column.items.find((item) => item.number === number);
      if (found) return found;
    }
  }
  return undefined;
}

interface WorkspaceMoves {
  overrides: ReadonlyMap<number, BoardMoveOverride>;
  pending: ReadonlySet<number>;
  error: string | null;
  focusRequest: BoardMoveRequest | null;
  latestSeq: Map<number, number>;
  chains: Map<number, Promise<void>>;
  seq: number;
  tick: number;
}

const EMPTY_MOVES: WorkspaceMoves = {
  overrides: new Map(),
  pending: new Set(),
  error: null,
  focusRequest: null,
  latestSeq: new Map(),
  chains: new Map(),
  seq: 0,
  tick: 0,
};

/**
 * Moving a card: optimistic on screen, one request per card in order, the request
 * cancelled on a refusal and the card put back with the server's sentence. A
 * running board refresh is cancelled first so it cannot bring the card back.
 * Its state is kept per workspace.
 */
export function useBoardMove(ws: string, q: string) {
  const qc = useQueryClient();
  const store = useRef(new Map<string, WorkspaceMoves>());
  const [, setVersion] = useState(0);
  const bump = useCallback(() => setVersion((version) => version + 1), []);
  const stateFor = useCallback((workspace: string): WorkspaceMoves => {
    let state = store.current.get(workspace);
    if (state === undefined) {
      state = {
        overrides: new Map(),
        pending: new Set(),
        error: null,
        focusRequest: null,
        latestSeq: new Map(),
        chains: new Map(),
        seq: 0,
        tick: 0,
      };
      store.current.set(workspace, state);
    }
    return state;
  }, []);

  const move = useCallback(
    (number: number, to: DbtPlanningStatus) => {
      const state = stateFor(ws);
      const existing = state.overrides.get(number);
      const found = findIssue(qc, ws, q, number);
      const currentStatus = existing?.to ?? found?.status;
      if (!currentStatus || currentStatus === to) return;
      void qc.cancelQueries({ queryKey: planningKeys.boardRoot(ws) });

      const previousStatus = existing ? existing.to : found!.status;
      const previous: IssueState = existing
        ? existing.to === "done"
          ? {
              status: "done",
              state: "closed",
              close_reason: existing.prev.close_reason ?? "completed",
              closed_by: existing.prev.closed_by,
              closed_at: existing.prev.closed_at,
            }
          : {
              status: existing.to,
              state: "open",
              close_reason: null,
              closed_by: null,
              closed_at: null,
            }
        : {
            status: found!.status,
            state: found!.state,
            close_reason: found!.close_reason,
            closed_by: found!.closed_by,
            closed_at: found!.closed_at,
          };
      const nextSeq = ++state.seq;
      state.latestSeq.set(number, nextSeq);
      const override: BoardMoveOverride = {
        number,
        to,
        seq: nextSeq,
        prevStatus: previousStatus,
        prev: previous,
      };
      state.overrides = new Map(state.overrides).set(number, override);
      state.pending = new Set(state.pending).add(number);
      state.error = null;
      state.focusRequest = { number, tick: ++state.tick };
      bump();

      const payload: DbtPlanningUpdateIssue =
        to === "done" ? { status: "done", close_reason: "completed" } : { status: to };

      const run = async () => {
        try {
          await dbtUpdateIssue(ws, number, payload);
          if (state.latestSeq.get(number) !== nextSeq) return;
          const pending = new Set(state.pending);
          pending.delete(number);
          state.pending = pending;
          bump();
          await qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
          if (state.latestSeq.get(number) === nextSeq) {
            const overrides = new Map(state.overrides);
            overrides.delete(number);
            state.overrides = overrides;
            bump();
          }
        } catch (e) {
          if (state.latestSeq.get(number) !== nextSeq) return;
          const pending = new Set(state.pending);
          pending.delete(number);
          state.pending = pending;
          state.error = planErrorMessage(e, "Could not move the card. Try again.");
          state.overrides = new Map(state.overrides).set(number, {
            ...override,
            to: previousStatus,
            restore: previous,
            seq: nextSeq,
          });
          state.focusRequest = { number, tick: ++state.tick };
          bump();
          await qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
          if (state.latestSeq.get(number) === nextSeq) {
            const overrides = new Map(state.overrides);
            overrides.delete(number);
            state.overrides = overrides;
            bump();
          }
        }
      };

      const chain = (state.chains.get(number) ?? Promise.resolve()).then(run, run);
      state.chains.set(number, chain);
    },
    [qc, q, ws, stateFor, bump],
  );

  const dismissError = useCallback(() => {
    const state = stateFor(ws);
    if (state.error === null) return;
    state.error = null;
    bump();
  }, [ws, stateFor, bump]);

  const current = store.current.get(ws) ?? EMPTY_MOVES;
  return {
    move,
    pending: current.pending,
    overrides: current.overrides,
    error: current.error,
    dismissError,
    focusRequest: current.focusRequest,
  };
}
