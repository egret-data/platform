import type { WorkbookDoc } from "@/api/generated/model";
import { fillTable, tableTab } from "../../doc/objects";
import { FakeObjectsServer, migrated } from "./fakeObjectsServer";
import { baseDoc, FakeSheetsServer, type Reply } from "./fakeSheetsServer";

/** A schema-2 document in the words of schema 1: a filled sheet is the data tab it came from. */
export function asDataTabs(doc: WorkbookDoc): WorkbookDoc {
  if (doc.schema !== 2) return doc;
  const keys = new Map<string, string>();
  const tabs = (doc.tabs ?? []).map(tab => {
    const table = fillTable(tab);
    if (table === null) return tab;
    keys.set(tab.key, table.id);
    return { ...tableTab(table), name: tab.name };
  });
  return { ...doc, schema: 1, tabs, active_tab: keys.get(doc.active_tab) ?? doc.active_tab };
}

/**
 * The server of `sheets.doc_schema = 2` for tests written for schema 1: every document set on it is migrated as the real one is,
 * and `puts` lists every change of the document, whether it came as a save or as an op, in the words of schema 1. What still
 * differs is what a person would see change on the day schema 2 is switched on.
 */
class MigratedServer extends FakeObjectsServer {
  constructor() {
    super(migrated(baseDoc()));
  }

  private own(doc: WorkbookDoc): WorkbookDoc {
    return doc.schema === 1 ? migrated(doc) : doc;
  }

  override handle(method: string, url: string, body?: unknown, headers: Headers = new Headers()): Reply {
    this.workbook = { ...this.workbook, doc: this.own(this.workbook.doc) };
    const path = url.split("?")[0]!;
    const seen = this.puts.length;
    const table = path.endsWith("/cells") && (body as { ops: { op: string }[] }).ops.every(o => o.op.startsWith("object_"));
    const override = table ? (this.putOverride?.() ?? null) : null;
    const reply = override ?? super.handle(method, url, body, headers);
    this.workbook = { ...this.workbook, doc: this.own(this.workbook.doc) };
    if (table) this.puts.push({ name: this.workbook.name, doc: this.workbook.doc, ifMatch: `"${(headers.get("If-Match") ?? "").replace(/"/g, "")}"` });
    if (this.puts.length > seen) this.puts[seen] = { ...this.puts[seen]!, doc: asDataTabs(this.puts[seen]!.doc) };
    const answered = reply.body as { doc?: WorkbookDoc } | undefined;
    return answered?.doc === undefined ? reply : { ...reply, body: { ...answered, doc: this.own(answered.doc) } };
  }
}

/** 2 in the test files that run a data-tab suite again over the migrated document; 1 otherwise. */
export const dataTabSchema = (): 1 | 2 => ((globalThis as { __sheetsSchema?: 1 | 2 }).__sheetsSchema ?? 1);

/** The one-data-tab workbook, on a server of the schema under test. */
export const dataTabServer = (): FakeSheetsServer => (dataTabSchema() === 2 ? new MigratedServer() : new FakeSheetsServer());
