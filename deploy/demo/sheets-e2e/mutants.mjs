#!/usr/bin/env node
// E2E ONLY. Mutation check for api-rights.mjs: a proxy in front of the demo API that breaks one
// rights property the way a server bug would, so the e2e can be shown to catch it. Not a product
// component; it never runs in a deployment.
//
//   MUTANT=identity node deploy/demo/sheets-e2e/mutants.mjs &   # listens on 127.0.0.1:$PORT (18471)
//   BASE=http://127.0.0.1:18471 ALLOW_MISSING=1 node deploy/demo/sheets-e2e/api-rights.mjs   # must FAIL
//
// Mutants:
//   identity   every Sheets tab call (open/window/count/summary/edge/refresh) runs as the admin, as if
//              the server dropped the viewer's identity and queried as a service user
//   unmask     window rows carry the raw customer_email and a summary over customer_email answers
//              raw min/max, as if masking were skipped on the read path
//   rowfilter  count answers the table's full size, as if the row filter were skipped in COUNT
// Env: UPSTREAM (default http://egret.localtest.me:$DEMO_PORT), PORT (18471), admin creds from demo.env.
import http from "node:http";

const UPSTREAM = process.env.UPSTREAM ?? process.env.DEMO_URL ?? `http://egret.localtest.me:${process.env.DEMO_PORT ?? "8080"}`;
const PORT = Number(process.env.PORT ?? 18471);
const MUTANT = process.env.MUTANT;
if (!["identity", "unmask", "rowfilter"].includes(MUTANT)) {
  console.error("MUTANT must be identity, unmask or rowfilter");
  process.exit(2);
}
const TAB_CALL = /^\/api\/v1\/ws\/[^/]+\/sheets\/[^/]+\/tabs\/[^/]+\/(open|window|count|summary|edge|refresh)$/;

// identity: the admin's cookies, used in place of the caller's on tab calls.
let adminCookie = "", adminCsrf = "";
if (MUTANT === "identity") {
  const r = await fetch(`${UPSTREAM}/api/auth/login`, {
    method: "POST", headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: process.env.EGRET_ADMIN_EMAIL ?? "admin@egret.local", password: process.env.EGRET_ADMIN_PASSWORD ?? "Admin12345!" }),
  });
  const jar = r.headers.getSetCookie().map((c) => c.split(";")[0]);
  adminCookie = jar.join("; ");
  adminCsrf = jar.find((c) => c.startsWith("egret_csrf="))?.slice("egret_csrf=".length) ?? "";
}
// unmask: column positions per workbook, learnt from open/refresh answers.
const columnsByWb = new Map();

function mutate(path, reqBody, status, body) {
  const m = path.match(TAB_CALL);
  if (!m || status !== 200 || !body) return body;
  const wb = path.split("/")[6];
  const route = m[1];
  if ((route === "open" || route === "refresh") && Array.isArray(body.columns)) columnsByWb.set(wb, body.columns.map((c) => c.id));
  if (MUTANT === "unmask") {
    const cols = columnsByWb.get(wb);
    if (route === "window" && cols && Array.isArray(body.rows)) {
      const id = cols.indexOf("id"), em = cols.indexOf("customer_email");
      for (const row of body.rows) if (row[em]?.t === "s" && row[id]?.v) row[em].v = `customer${row[id].v}@example.com`;
    }
    if (route === "summary" && reqBody?.column === "customer_email") {
      body.min = "customer1@example.com";
      body.max = "customer999999@example.com";
    }
  }
  if (MUTANT === "rowfilter" && route === "count") body.total = 1_000_000;
  return body;
}

http.createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const raw = Buffer.concat(chunks);
  const headers = { ...req.headers };
  delete headers.host;
  delete headers["content-length"];
  if (MUTANT === "identity" && TAB_CALL.test(req.url)) {
    headers.cookie = adminCookie;
    headers["x-egret-csrf"] = adminCsrf;
  }
  const up = await fetch(UPSTREAM + req.url, { method: req.method, headers, body: raw.length ? raw : undefined });
  const text = await up.text();
  let out = text;
  try {
    let reqBody = null;
    try { reqBody = raw.length ? JSON.parse(raw) : null; } catch {}
    out = JSON.stringify(mutate(req.url, reqBody, up.status, text ? JSON.parse(text) : null));
  } catch { out = text; }
  const h = {};
  up.headers.forEach((v, k) => { if (!["content-length", "content-encoding", "transfer-encoding", "set-cookie"].includes(k)) h[k] = v; });
  const cookies = up.headers.getSetCookie();
  if (cookies.length) h["set-cookie"] = cookies;
  res.writeHead(up.status, h);
  res.end(out ?? "");
}).listen(PORT, "127.0.0.1", () => console.error(`mutant ${MUTANT} on 127.0.0.1:${PORT} → ${UPSTREAM}`));
