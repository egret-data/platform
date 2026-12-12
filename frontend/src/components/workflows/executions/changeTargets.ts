import type { ExecutionDto, ExecutionListItemDto } from "@/api/generated/model";
import { isTerminalState } from "@/components/workflows/executionState";

/**
 * The small rules the flow list's bulk bar shares with the execution page.
 * Kept apart from `actions.ts` so the list does not pull that file (and the
 * long reasons in it) into the flow list's chunk.
 */

export type LoopFields = Pick<ExecutionListItemDto, "parent_execution_id" | "loop_index">;

/** A loop iteration: a child with a `loop_index`. A subflow child has a parent but no index. */
export function isLoopIteration(execution: LoopFields): boolean {
  return execution.parent_execution_id != null && execution.loop_index != null;
}

/** The four states a state change can set (`StateChangeTarget`), in the order the select lists them. */
const CHANGE_TARGETS = ["SUCCESS", "WARNING", "FAILED", "CANCELLED"] as const;
export type ChangeTarget = (typeof CHANGE_TARGETS)[number];

/** The targets a select offers: the four, minus the state the run or execution is in. */
export function changeTargets(current: string): ChangeTarget[] {
  return CHANGE_TARGETS.filter((s) => s !== current);
}

/** Change status and Change state: an ended execution, `KILLED` excepted (D11). */
export function showsChangeStatus(execution: Pick<ExecutionDto, "state">): boolean {
  return isTerminalState(execution.state) && execution.state !== "KILLED";
}
