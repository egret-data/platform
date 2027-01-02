/** `AirflowGrid` as rows and columns; pure, so the drawing only draws. */
import dayjs from "dayjs";
import type { AirflowGridRun, AirflowGridTask, AirflowTaskState } from "./airflowRunTypes";
import { GRID_LETTER } from "./runStates";

/** Above this many tasks a grid starts with its groups closed. */
export const CLOSED_ABOVE = 200;

export type Cell = AirflowTaskState | null;

export type GridRow =
  | { kind: "group"; id: string; label: string; depth: number; open: boolean; cells: Cell[] }
  | {
      kind: "task"; id: string; taskId: string; label: string; depth: number;
      hasCopies: boolean; copies: number | null; cells: Cell[];
    }
  | { kind: "divider" };

/** Worst first. A closed group shows the worst of its tasks. */
const ORDER = "futxrqcdewn?mks";
const WORST = new Map([...ORDER].map((letter, i) => [GRID_LETTER[letter], i]));

function cellOf(states: string, index: number): Cell {
  const letter = states[index];
  if (letter === undefined || letter === "-") return null;
  return Object.prototype.hasOwnProperty.call(GRID_LETTER, letter) ? GRID_LETTER[letter] : "unknown";
}

function worst(cells: Cell[]): Cell {
  let found: Cell = null;
  for (const c of cells) if (c !== null && (found === null || WORST.get(c)! < WORST.get(found)!)) found = c;
  return found;
}

type Node = { task: AirflowGridTask; index: number } | { group: string; id: string; children: Node[] };

function indexesOf(node: Node): number[] {
  return "task" in node ? [node.index] : node.children.flatMap(indexesOf);
}

export function buildRows(
  tasks: AirflowGridTask[],
  runs: AirflowGridRun[],
  open: Record<string, boolean>,
  chosen: number,
): GridRow[] {
  const root: Node[] = [];
  const outside: Node[] = [];
  const groups = new Map<string, Node[]>();
  tasks.forEach((task, index) => {
    if (!task.in_graph) {
      outside.push({ task, index });
      return;
    }
    let level = root;
    let path = "";
    for (const name of task.groups) {
      path = path ? `${path}/${name}` : name;
      let children = groups.get(path);
      if (!children) {
        children = [];
        groups.set(path, children);
        level.push({ group: name, id: path, children });
      }
      level = children;
    }
    level.push({ task, index });
  });

  const openByDefault = tasks.length <= CLOSED_ABOVE;
  const rows: GridRow[] = [];
  const add = (node: Node, depth: number) => {
    if ("task" in node) {
      const { task, index } = node;
      rows.push({
        kind: "task", id: `task:${task.task_id}`, taskId: task.task_id, label: task.display_name, depth,
        hasCopies: task.has_copies, copies: runs[chosen]?.copies[String(index)] ?? null,
        cells: runs.map((r) => cellOf(r.states, index)),
      });
      return;
    }
    const isOpen = open[node.id] ?? openByDefault;
    const indexes = indexesOf(node);
    rows.push({
      kind: "group", id: node.id, label: node.group, depth, open: isOpen,
      cells: runs.map((r) => worst(indexes.map((i) => cellOf(r.states, i)))),
    });
    if (isOpen) node.children.forEach((child) => add(child, depth + 1));
  };
  root.forEach((n) => add(n, 0));
  if (outside.length > 0) {
    rows.push({ kind: "divider" });
    outside.forEach((n) => add(n, 0));
  }
  return rows;
}

export function columnLabels(runs: AirflowGridRun[]): { day: string; time: string | null }[] {
  const days = runs.map((r) => dayjs(r.run.run_after).format("YYYY-MM-DD"));
  return runs.map((r, i) => ({
    day: dayjs(r.run.run_after).format("D"),
    time: days.indexOf(days[i]) !== days.lastIndexOf(days[i]) ? dayjs(r.run.run_after).format("HH:mm") : null,
  }));
}

export function axisLabel(seconds: number): string {
  if (seconds < 120) return `${Math.round(seconds)}s`;
  if (seconds < 7200) return `${Math.round(seconds / 60)}m`;
  return `${Math.round(seconds / 360) / 10}h`;
}

/** The states the grid holds, worst last as the legend reads: success first. */
export function legendStates(rows: GridRow[]): AirflowTaskState[] {
  const seen = new Set<AirflowTaskState>();
  for (const r of rows) {
    if (r.kind === "divider") continue;
    for (const c of r.cells) if (c !== null) seen.add(c);
  }
  return [...seen].sort((a, b) => (a === "success" ? -1 : b === "success" ? 1 : WORST.get(a)! - WORST.get(b)!));
}

export const ROW_PX = 28;
const OVERSCAN = 10;
const ALL_BELOW = 120;

/**
 * Which rows to draw: all of a short grid; of a long one those near the window, and the focused one. 1,000 tasks
 * by 50 runs is 50,000 buttons, which no browser draws in time. `top` is the body's top in the window.
 */
export function windowOf(count: number, top: number, height: number, focused: number): number[] {
  if (count <= ALL_BELOW) return Array.from({ length: count }, (_, i) => i);
  const first = Math.max(0, Math.min(count - 1, Math.floor(-top / ROW_PX) - OVERSCAN));
  const last = Math.max(0, Math.min(count - 1, Math.ceil((height - top) / ROW_PX) + OVERSCAN));
  const out = Array.from({ length: Math.max(0, last - first + 1) }, (_, i) => first + i);
  if (focused >= 0 && focused < count && (focused < first || focused > last)) out.push(focused);
  return out.sort((a, b) => a - b);
}
