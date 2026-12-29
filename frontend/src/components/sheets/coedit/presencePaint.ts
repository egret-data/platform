import type { CellRange } from "@/api/generated/model";
import { boxOf, makeAxis, type Axis } from "../objects/geometry";
import { PRESENCE_INK, PRESENCE_TAG_MS, placeOf, presenceColorVar, type PresenceEntry, type PresencePlace, type PresenceStore } from "./presenceStore";

/**
 * The grid's own sizes for placing outlines: column widths and row heights are already at the viewer's zoom, while
 * `defaultRowHeight` and `sizedRows` are at 100 % (the grid's own scale, as in HostObjects).
 */
export interface PresenceGeometry {
  columns: readonly { width: number }[];
  rowCount: number;
  defaultRowHeight: number;
  sizedRows: Readonly<Record<string, number>>;
  rowHeight: (row: number) => number;
  frozenRows: number;
  frozenCols: number;
  marker: number;
  header: number;
  zoom: number;
}

export interface PresencePaintOptions {
  layer: HTMLElement;
  scroller: HTMLElement;
  store: PresenceStore;
  tab: string;
  geometry: PresenceGeometry;
  /** The cells a table or pivot covers: its footprint (`footprintOf`, or the pivot's output range as this viewer sees it). */
  objectRange?: (id: string) => CellRange | null;
  /** Where an entry's cursor is. Defaults to `placeOf`, the one lookup T12 replaces. */
  place?: (entry: PresenceEntry) => PresencePlace;
}

export interface PresencePaintHandle {
  updateGeometry: (geometry: PresenceGeometry) => void;
  destroy: () => void;
}

interface RowPart {
  frozen: boolean;
  r0: number;
  r1: number;
}
interface ColPart {
  frozen: boolean;
  c0: number;
  c1: number;
}

interface TagState {
  node: HTMLElement;
  timer: ReturnType<typeof setTimeout> | null;
  key: string | null;
  visible: boolean;
}

const PART_NAMES = ["frozen-rows:frozen-cols", "frozen-rows:scroll-cols", "scroll-rows:frozen-cols", "scroll-rows:scroll-cols"] as const;

/**
 * Other people's selections over one sheet's grid canvas. It updates the DOM it owns imperatively: a cursor move
 * schedules one animation frame and touches only the moved outlines, never a React render. Each part sits in the
 * grid pane it belongs to (frozen rows or columns stay put; the rest scroll), and an object selection outlines its
 * whole table or pivot.
 */
export function mountPresencePaint(options: PresencePaintOptions): PresencePaintHandle {
  const { layer, scroller, store, tab } = options;
  const placeOfEntry = options.place ?? placeOf;
  let geometry = options.geometry;
  let destroyed = false;
  let frame: number | null = null;

  const panes = new Map<string, HTMLElement>();
  for (const name of PART_NAMES) {
    const pane = document.createElement("div");
    pane.setAttribute("data-presence-pane", name);
    pane.style.position = "absolute";
    pane.style.overflow = "hidden";
    pane.style.pointerEvents = "none";
    pane.style.display = "none";
    layer.appendChild(pane);
    panes.set(name, pane);
  }
  const outlines = new Map<string, HTMLElement>();
  const tags = new Map<string, TagState>();
  /** What each person looked like at the last paint (view + place + colour + name), so an unchanged one is skipped. */
  const lastKey = new Map<string, string>();
  const lastParts = new Map<string, string[]>();
  let geometryVersion = 0;
  let axesCache: { geometry: PresenceGeometry; rows: Axis; cols: Axis } | null = null;

  const clearTagTimer = (state: TagState) => {
    if (state.timer !== null) clearTimeout(state.timer);
    state.timer = null;
  };

  const removeAllNodes = () => {
    for (const node of outlines.values()) node.remove();
    outlines.clear();
    for (const state of tags.values()) {
      clearTagTimer(state);
      state.node.remove();
    }
    tags.clear();
    for (const pane of panes.values()) pane.remove();
    panes.clear();
  };

  const dropClient = (client: string) => {
    for (const [key, node] of outlines) {
      if (key.startsWith(`${client}|`)) {
        node.remove();
        outlines.delete(key);
      }
    }
    const tag = tags.get(client);
    if (tag !== undefined) {
      clearTagTimer(tag);
      tag.node.remove();
      tags.delete(client);
    }
  };

  const ensureTag = (client: string, name: string, color: number): TagState => {
    let state = tags.get(client);
    if (state === undefined) {
      const node = document.createElement("div");
      node.setAttribute("data-presence-tag", client);
      node.className = "pointer-events-none absolute z-10 rounded px-1 text-xs leading-4 whitespace-nowrap shadow-sm select-none";
      node.style.display = "none";
      layer.appendChild(node);
      state = { node, timer: null, key: null, visible: false };
      tags.set(client, state);
    }
    state.node.textContent = name;
    state.node.style.backgroundColor = presenceColorVar(color);
    state.node.style.color = PRESENCE_INK;
    return state;
  };

  const ensureOutline = (client: string, partName: string): HTMLElement => {
    const key = `${client}|${partName}`;
    let node = outlines.get(key);
    if (node === undefined) {
      node = document.createElement("div");
      node.setAttribute("data-presence-client", client);
      node.setAttribute("data-presence-part", partName);
      node.style.position = "absolute";
      node.style.boxSizing = "border-box";
      node.style.pointerEvents = "none";
      node.style.display = "none";
      panes.get(partName)!.appendChild(node);
      outlines.set(key, node);
    }
    return node;
  };

  const paintNow = () => {
    if (destroyed) return;
    const scrollLeft = scroller.scrollLeft || 0;
    const scrollTop = scroller.scrollTop || 0;
    const viewW = scroller.clientWidth || 0;
    const viewH = scroller.clientHeight || 0;
    const currentGeometry = geometry;
    const zoom = currentGeometry.zoom || 1;
    if (axesCache === null || axesCache.geometry !== currentGeometry) {
      axesCache = {
        geometry: currentGeometry,
        rows: makeAxis(
          currentGeometry.rowCount,
          Math.round(currentGeometry.defaultRowHeight * zoom),
          new Map(Object.keys(currentGeometry.sizedRows).map(r => [Number(r), currentGeometry.rowHeight(Number(r))] as const)),
        ),
        cols: makeAxis(
          currentGeometry.columns.length,
          0,
          new Map(currentGeometry.columns.map((c, i) => [i, c.width] as const)),
        ),
      };
    }
    const rows = axesCache.rows;
    const cols = axesCache.cols;
    const viewKey = `${geometryVersion}|${scrollLeft}|${scrollTop}|${viewW}|${viewH}|${zoom}`;
    const frozenRows = Math.max(0, Math.min(currentGeometry.rowCount, currentGeometry.frozenRows));
    const frozenCols = Math.max(0, Math.min(currentGeometry.columns.length, currentGeometry.frozenCols));
    const frozenW = cols.offset(frozenCols);
    const frozenH = rows.offset(frozenRows);
    const scrollW = Math.max(0, viewW - currentGeometry.marker - frozenW);
    const scrollH = Math.max(0, viewH - currentGeometry.header - frozenH);

    const panesPlaced = new Map<string, { left: number; top: number; width: number; height: number }>();
    const paneSpec = (rowFrozen: boolean, colFrozen: boolean) => {
      const name = `${rowFrozen ? "frozen-rows" : "scroll-rows"}:${colFrozen ? "frozen-cols" : "scroll-cols"}`;
      const left = currentGeometry.marker + (colFrozen ? 0 : frozenW);
      const top = currentGeometry.header + (rowFrozen ? 0 : frozenH);
      const width = colFrozen ? frozenW : scrollW;
      const height = rowFrozen ? frozenH : scrollH;
      panesPlaced.set(name, { left, top, width, height });
      return name;
    };
    for (const rowFrozen of [true, false]) {
      for (const colFrozen of [true, false]) {
        const name = paneSpec(rowFrozen, colFrozen);
        const rect = panesPlaced.get(name)!;
        const pane = panes.get(name)!;
        const show = rect.width > 0 && rect.height > 0;
        pane.style.display = show ? "block" : "none";
        pane.style.left = `${rect.left}px`;
        pane.style.top = `${rect.top}px`;
        pane.style.width = `${rect.width}px`;
        pane.style.height = `${rect.height}px`;
      }
    }

    const present = new Set<string>();
    const overlap = new Map<string, number>();
    const visibleClients = new Set<string>();
    const usedOutlines = new Set<string>();

    const hideTag = (client: string) => {
      const existing = tags.get(client);
      if (existing !== undefined) existing.node.style.display = "none";
    };

    for (const entry of store.entries()) {
      const client = entry.client;
      present.add(client);
      const hideKey = `${viewKey}|x|${entry.name}|${entry.color}`;
      if (entry.tab !== tab) {
        if (lastKey.get(client) === hideKey) continue;
        lastKey.set(client, hideKey);
        lastParts.set(client, []);
        hideTag(client);
        continue;
      }
      const place = placeOfEntry(entry);
      let range: CellRange | null = null;
      let kind: "selection" | "object" = "selection";
      let objectId: string | null = null;
      if (place.object !== null) {
        range = options.objectRange?.(place.object) ?? null;
        kind = "object";
        objectId = place.object;
      } else if (place.sel !== null) {
        range = place.sel;
      }
      if (range === null) {
        if (lastKey.get(client) === hideKey) continue;
        lastKey.set(client, hideKey);
        lastParts.set(client, []);
        hideTag(client);
        continue;
      }
      const rangeKey = `${kind}:${objectId ?? `${range.r0},${range.c0},${range.r1},${range.c1}`}`;
      const overlapIndex = overlap.get(rangeKey) ?? 0;
      overlap.set(rangeKey, overlapIndex + 1);
      const offset = overlapIndex * 2;
      const placeKey = `${tab}\u0001${entry.editing ? "1" : "0"}\u0001${rangeKey}`;
      const entryKey = `${viewKey}|${placeKey}|${overlapIndex}|${entry.name}|${entry.color}`;
      if (lastKey.get(client) === entryKey) {
        const parts = lastParts.get(client) ?? [];
        if (parts.length > 0) {
          visibleClients.add(client);
          for (const name of parts) usedOutlines.add(`${client}|${name}`);
        }
        continue;
      }
      lastKey.set(client, entryKey);

      const rowParts: RowPart[] = [];
      if (frozenRows > 0 && range.r0 < frozenRows) {
        const fr1 = Math.min(range.r1, frozenRows - 1);
        if (fr1 >= range.r0) rowParts.push({ frozen: true, r0: Math.max(0, range.r0), r1: fr1 });
        if (range.r1 >= frozenRows) rowParts.push({ frozen: false, r0: frozenRows, r1: range.r1 });
      } else {
        rowParts.push({ frozen: false, r0: Math.max(0, range.r0), r1: range.r1 });
      }
      const colParts: ColPart[] = [];
      if (frozenCols > 0 && range.c0 < frozenCols) {
        const fc1 = Math.min(range.c1, frozenCols - 1);
        if (fc1 >= range.c0) colParts.push({ frozen: true, c0: Math.max(0, range.c0), c1: fc1 });
        if (range.c1 >= frozenCols) colParts.push({ frozen: false, c0: frozenCols, c1: range.c1 });
      } else {
        colParts.push({ frozen: false, c0: Math.max(0, range.c0), c1: range.c1 });
      }

      const shownParts: string[] = [];
      let tagX = 0;
      let tagY = 0;
      let tagFound = false;

      for (const rp of rowParts) {
        for (const cp of colParts) {
          const partName = `${rp.frozen ? "frozen-rows" : "scroll-rows"}:${cp.frozen ? "frozen-cols" : "scroll-cols"}`;
          const box = boxOf({ r0: rp.r0, c0: cp.c0, r1: rp.r1, c1: cp.c1 }, rows, cols);
          const pane = panesPlaced.get(partName);
          if (pane === undefined || pane.width <= 0 || pane.height <= 0) continue;
          const rawLeft = cp.frozen ? box.x : box.x - frozenW - scrollLeft;
          const rawTop = rp.frozen ? box.y : box.y - frozenH - scrollTop;
          const width = box.w - offset * 2;
          const height = box.h - offset * 2;
          if (width <= 0 || height <= 0) continue;
          const left = rawLeft + offset;
          const top = rawTop + offset;
          const visible = left < pane.width && left + width > 0 && top < pane.height && top + height > 0;
          const node = ensureOutline(client, partName);
          if (!visible) {
            node.style.display = "none";
            continue;
          }
          visibleClients.add(client);
          usedOutlines.add(`${client}|${partName}`);
          shownParts.push(partName);
          node.style.display = "block";
          node.style.left = `${left}px`;
          node.style.top = `${top}px`;
          node.style.width = `${width}px`;
          node.style.height = `${height}px`;
          node.style.borderWidth = "2px";
          node.style.borderStyle = entry.editing ? "dashed" : "solid";
          node.style.borderColor = presenceColorVar(entry.color);
          node.setAttribute("data-presence-kind", kind);
          if (objectId !== null) node.setAttribute("data-presence-object", objectId);
          else node.removeAttribute("data-presence-object");
          if (!tagFound) {
            tagFound = true;
            tagX = pane.left + Math.max(0, left);
            tagY = pane.top + Math.max(0, top);
          }
        }
      }
      lastParts.set(client, shownParts);

      const state = ensureTag(client, entry.name, entry.color);
      if (state.key !== placeKey) {
        state.key = placeKey;
        state.visible = true;
        clearTagTimer(state);
        state.timer = setTimeout(() => {
          state.timer = null;
          state.visible = false;
          state.node.style.display = "none";
        }, PRESENCE_TAG_MS);
      }
      if (visibleClients.has(client) && tagFound) {
        state.node.style.left = `${tagX}px`;
        state.node.style.top = `${Math.max(0, tagY - 18) + overlapIndex * 18}px`;
        state.node.style.display = state.visible ? "block" : "none";
      } else {
        state.node.style.display = "none";
      }
    }

    for (const client of [...tags.keys()]) {
      if (!present.has(client)) dropClient(client);
    }
    for (const [key, node] of [...outlines]) {
      const client = key.slice(0, key.indexOf("|"));
      if (!present.has(client)) {
        node.remove();
        outlines.delete(key);
        continue;
      }
      if (!usedOutlines.has(key)) node.style.display = "none";
    }
    for (const client of [...lastKey.keys()]) {
      if (!present.has(client)) {
        lastKey.delete(client);
        lastParts.delete(client);
      }
    }
    for (const entry of store.entries()) {
      if (!visibleClients.has(entry.client)) hideTag(entry.client);
    }
  };

  const schedule = () => {
    if (destroyed || frame !== null) return;
    if (typeof requestAnimationFrame !== "function") {
      paintNow();
      return;
    }
    let ran = false;
    const run = () => {
      frame = null;
      ran = true;
      paintNow();
    };
    const id = requestAnimationFrame(run);
    if (!ran) frame = id;
  };

  const unsubscribe = store.subscribeCursor(schedule);
  const onScroll = () => schedule();
  scroller.addEventListener("scroll", onScroll, { passive: true });
  const resize = typeof ResizeObserver !== "undefined" ? new ResizeObserver(() => schedule()) : null;
  resize?.observe(scroller);
  schedule();

  return {
    updateGeometry(next) {
      if (next !== geometry) geometryVersion += 1;
      geometry = next;
      schedule();
    },
    destroy() {
      if (destroyed) return;
      destroyed = true;
      unsubscribe();
      scroller.removeEventListener("scroll", onScroll);
      resize?.disconnect();
      if (frame !== null) cancelAnimationFrame(frame);
      frame = null;
      removeAllNodes();
    },
  };
}
