import { describe, expect, it } from "vitest";
import type { ObjectLineage } from "@/api/generated/model";
import { buildGraph, downstreamOf, nodeKey, MAX_DEPTH, canExpand, type NodeRef } from "@/routes/governance/lineage/lineageGraph";

const ref = (name: string, catalog = "ice", schema = "sales"): NodeRef => ({ catalog, schema, name });
const reader = (name: string, over = {}) => ({ catalog: "ice", schema: "sales", name, kind: "view" as const, matchedBy: "lineage" as const, ...over });
const view = (bases: NodeRef[], over = {}) => ({
  securityMode: "definer" as const,
  owner: "svc",
  ownerCleared: false,
  lineageState: "computed" as const,
  bases: bases.map((b) => ({ catalog: b.catalog, schema: b.schema, table: b.name })),
  ...over,
});

function loaded(entries: [NodeRef, ObjectLineage][]) {
  return new Map(entries.map(([r, l]) => [nodeKey(r), l]));
}

describe("buildGraph", () => {
  it("holds only the root when nothing else is known", () => {
    const g = buildGraph(ref("orders"), loaded([[ref("orders"), { readers: [] }]]));
    expect(g.nodes.map((n) => n.ref.name)).toEqual(["orders"]);
    expect(g.edges).toEqual([]);
    expect(g.nodes[0]).toMatchObject({ isRoot: true, loaded: true, depth: 0 });
  });

  it("draws readers downstream and a view's bases upstream", () => {
    const g = buildGraph(
      ref("v_orders"),
      loaded([[ref("v_orders"), { readers: [reader("v_sum")], view: view([ref("orders")]) }]]),
    );
    expect(g.edges).toEqual(
      expect.arrayContaining([
        { from: nodeKey(ref("orders")), to: nodeKey(ref("v_orders")) },
        { from: nodeKey(ref("v_orders")), to: nodeKey(ref("v_sum")) },
      ]),
    );
    expect(g.nodes.find((n) => n.ref.name === "v_sum")).toMatchObject({ kind: "view", loaded: false, depth: 1 });
  });

  it("does not read bases of a view whose lineage was not computed", () => {
    const g = buildGraph(
      ref("v"),
      loaded([[ref("v"), { readers: [], view: view([ref("orders")], { lineageState: "failed" }) }]]),
    );
    expect(g.nodes).toHaveLength(1);
  });

  it("carries readersIncomplete onto the node that reported it", () => {
    const g = buildGraph(ref("orders"), loaded([[ref("orders"), { readers: [], readersIncomplete: { detail: "not an egret catalog" } }]]));
    expect(g.nodes[0].incomplete).toBe("not an egret catalog");
  });

  it("does not duplicate a node reached by two paths", () => {
    const g = buildGraph(
      ref("a"),
      loaded([
        [ref("a"), { readers: [reader("b"), reader("c")] }],
        [ref("b"), { readers: [reader("d")] }],
        [ref("c"), { readers: [reader("d")] }],
      ]),
    );
    expect(g.nodes.filter((n) => n.ref.name === "d")).toHaveLength(1);
    expect(g.nodes.find((n) => n.ref.name === "d")!.depth).toBe(2);
  });
});

describe("downstreamOf", () => {
  it("lists every object that reads the selection, nearest first, with its distance", () => {
    const g = buildGraph(
      ref("a"),
      loaded([
        [ref("a"), { readers: [reader("b")] }],
        [ref("b"), { readers: [reader("c")] }],
      ]),
    );
    expect(downstreamOf(g, nodeKey(ref("a"))).map((d) => [d.node.ref.name, d.hops])).toEqual([["b", 1], ["c", 2]]);
    expect(downstreamOf(g, nodeKey(ref("c")))).toEqual([]);
  });

  it("does not loop on a cycle", () => {
    const g = buildGraph(
      ref("a"),
      loaded([
        [ref("a"), { readers: [reader("b")] }],
        [ref("b"), { readers: [reader("a")] }],
      ]),
    );
    expect(downstreamOf(g, nodeKey(ref("a"))).map((d) => d.node.ref.name)).toEqual(["b"]);
  });
});

describe("canExpand", () => {
  const known = new Set(["ice"]);
  it("refuses a node that is already loaded, one past the depth cap, and a catalog the registry lacks", () => {
    const g = buildGraph(ref("a"), loaded([[ref("a"), { readers: [reader("b"), reader("x", { catalog: "other" })] }]]));
    const b = g.nodes.find((n) => n.ref.name === "b")!;
    const x = g.nodes.find((n) => n.ref.name === "x")!;
    expect(canExpand(b, g, known)).toEqual({ ok: true });
    expect(canExpand(g.nodes[0], g, known)).toEqual({ ok: false, reason: "Already expanded" });
    expect(canExpand(x, g, known)).toEqual({ ok: false, reason: "This catalog is not in the registry, so egret cannot read its lineage" });
    expect(canExpand({ ...b, depth: MAX_DEPTH }, g, known)).toEqual({ ok: false, reason: `Depth limit reached (${MAX_DEPTH} hops from the starting object)` });
  });
});
