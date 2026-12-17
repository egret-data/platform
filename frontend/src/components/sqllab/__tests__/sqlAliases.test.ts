import { describe, it, expect } from "vitest";
import {
  aliasesAt,
  currentStatement,
  qualifierAt,
} from "@/components/sqllab/sqlAliases";

const aliasMap = (sql: string, offset = sql.length) =>
  Object.fromEntries([...aliasesAt(sql, offset)].map(([alias, ref]) => [alias, ref ? ref.parts.join(".") : null]));

describe("sql alias resolver — negatives first", () => {
  it("finds no alias without FROM/JOIN", () => {
    expect(aliasMap("SELECT 1")).toEqual({});
    expect(aliasMap("SELECT o. FROM")).toEqual({});
  });

  it("never treats clauses or join keywords as aliases", () => {
    expect(aliasMap("SELECT * FROM orders WHERE id = 1")).toEqual({});
    expect(aliasMap("SELECT * FROM orders GROUP BY id")).toEqual({});
    expect(aliasMap("SELECT * FROM orders ORDER BY id")).toEqual({});
    expect(aliasMap("SELECT * FROM orders LIMIT 10")).toEqual({});
    expect(aliasMap("SELECT * FROM orders o WHERE id = 1")).toEqual({ o: "orders" });
    expect(aliasMap("SELECT * FROM a JOIN b ON a.id = b.id")).toEqual({});
    expect(aliasMap("SELECT * FROM a LEFT JOIN b ON a.id = b.id")).toEqual({});
    expect(aliasMap("SELECT * FROM a JOIN b USING (id)")).toEqual({});
    expect(aliasMap("SELECT * FROM a JOIN b b ON a.id = b.id")).toEqual({ b: "b" });
    expect(aliasMap("SELECT * FROM orders AS")).toEqual({});
    expect(aliasMap("SELECT * FROM orders AS where")).toEqual({});
  });

  it("ignores FROM x y inside comments and string literals", () => {
    expect(aliasMap("SELECT * -- FROM x y\n FROM orders o")).toEqual({ o: "orders" });
    expect(aliasMap("/* FROM x y */ SELECT * FROM orders o")).toEqual({ o: "orders" });
    expect(aliasMap("/* outer /* FROM x y */ inner */ SELECT * FROM orders o")).toEqual({ o: "orders" });
    expect(aliasMap("SELECT 'FROM x y', 'it''s FROM x y' FROM orders o")).toEqual({ o: "orders" });
    expect(aliasMap("SELECT 'a;b' FROM orders o")).toEqual({ o: "orders" });
  });

  it("records a subquery alias with no table instead of crashing or leaking its inner name", () => {
    expect(aliasMap("SELECT s. FROM (SELECT * FROM orders o) s")).toEqual({ s: null });
    expect(aliasMap("SELECT s. FROM (SELECT * FROM orders o) AS s")).toEqual({ s: null });
    expect(aliasMap("SELECT s. FROM (SELECT * FROM orders o) s JOIN customers c ON s.id = c.id"))
      .toEqual({ s: null, c: "customers" });
  });

  it("scopes aliases to the statement under the cursor", () => {
    const sql = "SELECT o. FROM orders o; SELECT c. FROM customers c";
    expect(aliasMap(sql, "SELECT o.".length)).toEqual({ o: "orders" });
    expect(aliasMap(sql, sql.indexOf("SELECT c.") + "SELECT c.".length)).toEqual({ c: "customers" });
    expect(aliasMap(sql, sql.length)).toEqual({ c: "customers" });
    // An alias in the first statement must not leak into a later statement.
    expect(aliasMap("SELECT o. FROM orders o; SELECT 1", "SELECT o. FROM orders o; SELECT 1".length)).toEqual({});
  });

  it("quotes and keywords", () => {
    expect(aliasMap('SELECT * FROM orders "o"')).toEqual({ o: "orders" });
    expect(aliasMap('SELECT * FROM orders AS "o"')).toEqual({ o: "orders" });
    expect(aliasMap("SELECT * FROM orders `o`")).toEqual({ o: "orders" });
    expect(aliasMap('SELECT * FROM orders AS "where"')).toEqual({ where: "orders" });
    expect(aliasMap('SELECT * FROM "sales"."orders" AS "o"')).toEqual({ o: "sales.orders" });
  });

  it("accepts every table-reference and alias form", () => {
    expect(aliasMap("SELECT * FROM orders o")).toEqual({ o: "orders" });
    expect(aliasMap("SELECT * FROM orders AS o")).toEqual({ o: "orders" });
    expect(aliasMap("SELECT * FROM schema1.orders o")).toEqual({ o: "schema1.orders" });
    expect(aliasMap("SELECT * FROM tpch.tiny.orders o")).toEqual({ o: "tpch.tiny.orders" });
    expect(aliasMap("SELECT * FROM catalog.schema1.t AS alias")).toEqual({ alias: "catalog.schema1.t" });
    expect(aliasMap("SELECT * FROM a x JOIN schema1.b AS y ON x.id = y.id")).toEqual({ x: "a", y: "schema1.b" });
    expect(aliasMap("SELECT * FROM orders o, customers c")).toEqual({ o: "orders", c: "customers" });
    expect(aliasMap("SELECT * FROM a x LEFT JOIN b y ON x.id = y.id")).toEqual({ x: "a", y: "b" });
    expect(aliasMap("SELECT * FROM orders O")).toEqual({ o: "orders" });
  });

  it("keeps an alias that equals a table name mapped to its own table", () => {
    expect(aliasMap("SELECT * FROM customers orders")).toEqual({ orders: "customers" });
    expect(aliasMap("SELECT * FROM customers AS orders")).toEqual({ orders: "customers" });
    expect(aliasMap("SELECT * FROM customers orders JOIN orders o ON 1 = 1"))
      .toEqual({ orders: "customers", o: "orders" });
  });

  it("finds aliases declared later when the cursor is earlier in the statement", () => {
    const sql = "SELECT o. FROM orders o";
    expect(aliasMap(sql, "SELECT o.".length)).toEqual({ o: "orders" });
  });

  it("resolves an alias declared inside a CTE or subquery that contains the cursor", () => {
    const cte = "WITH x AS (SELECT * FROM orders o WHERE o.)";
    expect(aliasMap(cte, cte.length - 1)).toEqual({ o: "orders" });

    const sub = "SELECT * FROM (SELECT o. FROM orders o) s";
    expect(aliasMap(sub, sub.indexOf("o. FROM") + 2)).toEqual({ o: "orders", s: null });
  });

  it("collects aliases from nested enclosing scopes outward", () => {
    const sql = "SELECT * FROM (SELECT * FROM (SELECT o. FROM orders o JOIN customers c ON 1 = 1) i) y";
    expect(aliasMap(sql, sql.indexOf("o. FROM orders") + 2))
      .toEqual({ o: "orders", c: "customers", i: null, y: null });
  });

  it("does not leak an alias from a sibling subquery", () => {
    const sql = "SELECT * FROM (SELECT * FROM orders o) s1, (SELECT o. FROM customers c) s2";
    const map = aliasMap(sql, sql.indexOf("o. FROM") + 2);
    expect(map).not.toHaveProperty("o");
    expect(map).toEqual({ c: "customers", s1: null, s2: null });
  });

  it("lets an inner alias shadow an outer alias with the same name", () => {
    const sql = "SELECT * FROM orders o WHERE EXISTS (SELECT * FROM customers o WHERE o.)";
    expect(aliasMap(sql, sql.lastIndexOf("WHERE o.") + "WHERE o.".length)).toEqual({ o: "customers" });
  });

  it("does not treat a CTE name used as a table as an alias", () => {
    const sql = "WITH x AS (SELECT * FROM orders o) SELECT x. FROM x";
    expect(aliasMap(sql, sql.indexOf("x. FROM") + 2)).toEqual({});
  });

  it("does not take PIVOT as an alias and reads an alias after TABLESAMPLE", () => {
    expect(aliasMap("SELECT * FROM orders PIVOT (SUM(total) FOR status IN ('a'))")).toEqual({});
    expect(aliasMap("SELECT * FROM orders TABLESAMPLE BERNOULLI (10) t")).toEqual({ t: "orders" });
    expect(aliasMap("SELECT * FROM orders TABLESAMPLE BERNOULLI (10) AS t")).toEqual({ t: "orders" });
  });

  it("currentStatement branches on semicolons outside strings and comments", () => {
    const sql = "SELECT 1 FROM a x; SELECT 'a;b' FROM b y";
    expect(currentStatement(sql, "SELECT 1".length).trim()).toBe("SELECT 1 FROM a x");
    expect(currentStatement(sql, sql.length).trim()).toBe("SELECT 'a;b' FROM b y");
  });
});

describe("sql alias resolver — same alias reused across nested scopes", () => {
  it("keeps the outer alias when a nested FROM subquery reuses the same name", () => {
    const sql = "SELECT t. FROM (SELECT * FROM (SELECT a FROM x) t) t";
    expect(aliasMap(sql, "SELECT t.".length)).toEqual({ t: null });

    const orders = "SELECT t. FROM (SELECT * FROM orders t) t";
    expect(aliasMap(orders, "SELECT t.".length)).toEqual({ t: null });
  });

  it("resolves the same alias in the cursor's own scope rather than an outer or deeper scope", () => {
    const inner = "SELECT * FROM (SELECT t. FROM orders t) t";
    expect(aliasMap(inner, inner.indexOf("t. FROM") + 2)).toEqual({ t: "orders" });

    const derivedShadowsTable = "SELECT * FROM orders t WHERE EXISTS (SELECT 1 FROM (SELECT * FROM x) t WHERE t.)";
    expect(aliasMap(derivedShadowsTable, derivedShadowsTable.lastIndexOf("t.") + 2)).toEqual({ t: null });
  });

  it("resolves same-name aliases level by level across three nested levels", () => {
    const exists = "SELECT t. FROM orders t WHERE EXISTS (SELECT t. FROM customers t WHERE EXISTS (SELECT t. FROM products t))";
    expect(aliasMap(exists, exists.indexOf("t. FROM orders") + 2)).toEqual({ t: "orders" });
    expect(aliasMap(exists, exists.indexOf("t. FROM customers") + 2)).toEqual({ t: "customers" });
    expect(aliasMap(exists, exists.indexOf("t. FROM products") + 2)).toEqual({ t: "products" });

    const fromList = "SELECT * FROM (SELECT * FROM (SELECT t. FROM orders t) t) t";
    expect(aliasMap(fromList, fromList.indexOf("t. FROM orders") + 2)).toEqual({ t: "orders" });

    const middle = "SELECT * FROM (SELECT t. FROM (SELECT * FROM orders t) t) t";
    expect(aliasMap(middle, middle.indexOf("t. FROM") + 2)).toEqual({ t: null });
  });

  it("applies the cursor scope inside a nested JOIN subquery", () => {
    const outer = "SELECT t. FROM orders x JOIN (SELECT * FROM customers t) t ON 1 = 1";
    expect(aliasMap(outer, "SELECT t.".length)).toEqual({ x: "orders", t: null });

    const inner = "SELECT * FROM orders x JOIN (SELECT t. FROM customers t) t ON 1 = 1";
    expect(aliasMap(inner, inner.indexOf("t. FROM") + 2)).toEqual({ x: "orders", t: "customers" });

    const nested = "SELECT * FROM orders x JOIN (SELECT * FROM (SELECT t. FROM customers t) t) t ON 1 = 1";
    expect(aliasMap(nested, nested.indexOf("t. FROM") + 2)).toEqual({ x: "orders", t: "customers" });
  });

  it("does not leak a same-name alias out of sibling or nested subqueries", () => {
    const siblings = "SELECT x. FROM (SELECT * FROM orders t) x, (SELECT * FROM customers t) y";
    const siblingMap = aliasMap(siblings, "SELECT x.".length);
    expect(siblingMap).not.toHaveProperty("t");
    expect(siblingMap).toEqual({ x: null, y: null });

    const siblingCursor = "SELECT * FROM (SELECT * FROM orders t) x, (SELECT t. FROM customers t) y";
    expect(aliasMap(siblingCursor, siblingCursor.indexOf("t. FROM") + 2))
      .toEqual({ x: null, y: null, t: "customers" });

    const nestedOnly = "SELECT t. FROM (SELECT * FROM orders t) x";
    expect(aliasMap(nestedOnly, "SELECT t.".length)).toEqual({ x: null });

    const cte = "WITH t AS (SELECT * FROM orders t) SELECT t. FROM customers t";
    expect(aliasMap(cte, cte.indexOf("SELECT t.") + "SELECT t.".length)).toEqual({ t: "customers" });

    const cteInside = "WITH t AS (SELECT t. FROM orders t) SELECT t. FROM customers t";
    expect(aliasMap(cteInside, cteInside.indexOf("SELECT t.") + "SELECT t.".length)).toEqual({ t: "orders" });
    expect(aliasMap(cteInside, cteInside.indexOf("SELECT t. FROM customers") + "SELECT t.".length))
      .toEqual({ t: "customers" });
  });
});

describe("sql qualifier at cursor", () => {
  it("reads plain, quoted and backtick qualifiers", () => {
    expect(qualifierAt("SELECT o.", "SELECT o.".length)).toEqual(["o"]);
    expect(qualifierAt('SELECT "o".', 'SELECT "o".'.length)).toEqual(["o"]);
    expect(qualifierAt("SELECT `o`.", "SELECT `o`.".length)).toEqual(["o"]);
    expect(qualifierAt("SELECT o.col", "SELECT o.col".length)).toEqual(["o"]);
    expect(qualifierAt("SELECT count(o.", "SELECT count(o.".length)).toEqual(["o"]);
    expect(qualifierAt("SELECT tpch.tiny.", "SELECT tpch.tiny.".length)).toEqual(["tpch", "tiny"]);
    expect(qualifierAt("SELECT tpch.tiny.orders.", "SELECT tpch.tiny.orders.".length))
      .toEqual(["tpch", "tiny", "orders"]);
  });

  it("is not fooled by strings, comments or numbers", () => {
    const q = "SELECT 'a.b'";
    expect(qualifierAt(q, q.length)).toBeNull();
    const lc = "SELECT 1 -- o.";
    expect(qualifierAt(lc, lc.length)).toBeNull();
    const bc = "SELECT /* o. */ 1";
    expect(qualifierAt(bc, bc.length)).toBeNull();
    const num = "SELECT 1.5";
    expect(qualifierAt(num, num.length)).toBeNull();
    expect(qualifierAt("SELECT o", "SELECT o".length)).toBeNull();
  });
});
