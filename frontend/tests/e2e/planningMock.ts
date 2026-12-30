import type { Page } from "@playwright/test";
import type {
  DbtPlanningIssueDetail,
  DbtPlanningIssuePage,
  DbtPlanningLabel,
  DbtPlanningMilestone,
  DbtPlanningPerson,
  DbtPlanningTimelineEntry,
} from "../../src/api/generated/model";
import {
  BOARD,
  CLOSED_ISSUES,
  ISSUES,
  LABELS,
  MILESTONES,
  OPEN_ISSUES,
  PERSON,
  issueDetail,
  issuePage,
  milestoneList,
  timelinePage,
} from "../../src/routes/pipelines/planning/__tests__/planData";

export const WS = "acme";

/** One request the page made, so a test can name the search the page sent. */
export interface PlanningRequest {
  method: string;
  /** Without the `/api` prefix, e.g. `/ws/acme/dbt/plan/issues`. */
  path: string;
  query: URLSearchParams;
  body: unknown;
}

export interface Reply {
  status?: number;
  body?: unknown;
}

export interface PlanningAnswer {
  /** Any canned answer for a specific request (errors and 409 included). */
  answer?: (req: PlanningRequest) => Reply | undefined;
  /** The canned answer for `GET …/issues`; the default is the open page of the mock. */
  issues?: (req: PlanningRequest) => Reply;
  /** The canned answer for `POST …/issues`. */
  create?: (req: PlanningRequest) => Reply;
  /** The canned answer for `GET …/issues/{n}`. */
  issue?: (req: PlanningRequest) => Reply;
  /** The canned answer for `PATCH …/issues/{n}`. */
  patch?: (req: PlanningRequest) => Reply;
  /** The canned answer for `GET …/issues/{n}/timeline`. */
  timeline?: (req: PlanningRequest) => Reply;
  /** The canned answer for `POST …/issues/{n}/comments`. */
  comment?: (req: PlanningRequest) => Reply;
  /** The canned answer for `PATCH …/comments/{comment}`. */
  updateComment?: (req: PlanningRequest) => Reply;
  /** The canned answer for `DELETE …/comments/{comment}`. */
  deleteComment?: (req: PlanningRequest) => Reply;
  /** The canned answer for `DELETE …/issues/{n}`. */
  deleteIssue?: (req: PlanningRequest) => Reply;
}

/**
 * The canned planning API for the Playwright specs: fixed answers named by the
 * test, never a second search parser. The auth endpoints are answered here so
 * the screen opens in a workspace whose feature `dbt` and permissions the test
 * chose.
 */
export class PlanningMock implements PlanningAnswer {
  requests: PlanningRequest[] = [];
  permissions = ["dbt:read", "dbt:plan:read", "dbt:plan:write"];
  features = ["dbt"];
  labels: DbtPlanningLabel[] = LABELS;
  milestones: DbtPlanningMilestone[] = MILESTONES;
  people: DbtPlanningPerson[] = [PERSON.lan, PERSON.minh, PERSON.ha];
  answer?: (req: PlanningRequest) => Reply | undefined;
  issues: (req: PlanningRequest) => Reply = () => ({ body: issuePage(OPEN_ISSUES, 6, 2) });
  create: (req: PlanningRequest) => Reply = (req) => {
    const body = (req.body ?? {}) as { title?: string; description?: string; type?: DbtPlanningIssueDetail["type"] };
    return {
      status: 201,
      body: issueDetail({
        number: 11,
        key: "EG-11",
        title: body.title ?? "An issue",
        description: body.description ?? "",
        type: body.type ?? null,
      }),
    };
  };
  issue: (req: PlanningRequest) => Reply = (req) => {
    const number = Number(/\/issues\/(\d+)$/.exec(req.path)?.[1]);
    const found = ISSUES.find((i) => i.number === number);
    if (!found) return { status: 404, body: { error: "No such issue", code: "not_found" } };
    return {
      body: issueDetail({
        ...found,
        description: found.number === 3 ? "Refunds are booked on the day they are paid. See EG-9 and #9." : "",
        children: ISSUES.filter((i) => i.number !== found.number).slice(0, 2),
      }),
    };
  };
  patch: (req: PlanningRequest) => Reply = () => ({
    status: 404,
    body: { error: "not mocked", code: "not_found" },
  });
  timeline: (req: PlanningRequest) => Reply = () => ({ body: timelinePage([]) });
  comment: (req: PlanningRequest) => Reply = (req) => {
    const body = (req.body ?? {}) as { body_md?: string };
    const created: DbtPlanningTimelineEntry = {
      id: `comment-${this.requests.length}`,
      kind: "comment",
      actor: PERSON.lan,
      event: null,
      data: null,
      pull_request: null,
      body_md: body.body_md ?? "",
      mentions: [],
      created_at: new Date().toISOString(),
      edited_at: null,
      deleted: false,
      can_edit: true,
      can_delete: true,
    };
    return { status: 201, body: created };
  };
  updateComment: (req: PlanningRequest) => Reply = (req) => {
    const body = (req.body ?? {}) as { body_md?: string };
    return {
      status: 200,
      body: {
        id: /\/comments\/([^/]+)$/.exec(req.path)?.[1] ?? "comment",
        kind: "comment",
        actor: PERSON.lan,
        event: null,
        data: null,
        pull_request: null,
        body_md: body.body_md ?? "",
        mentions: [],
        created_at: new Date().toISOString(),
        edited_at: new Date().toISOString(),
        deleted: false,
        can_edit: true,
        can_delete: true,
      },
    };
  };
  deleteComment: () => Reply = () => ({ status: 204 });
  deleteIssue: () => Reply = () => ({ status: 204 });

  handle(method: string, url: URL, body: unknown): Reply {
    const path = url.pathname.replace(/^\/api(?=\/)/, "");
    const req: PlanningRequest = { method, path, query: url.searchParams, body };
    this.requests.push(req);
    const custom = this.answer?.(req);
    if (custom) return custom;
    if (path === `/ws/${WS}/dbt/plan/issues`) {
      return method === "POST" ? this.create(req) : this.issues(req);
    }
    const one = new RegExp(`^/ws/${WS}/dbt/plan/issues/(\\d+)$`).exec(path);
    if (one) {
      if (method === "GET") return this.issue(req);
      if (method === "PATCH") return this.patch(req);
      if (method === "DELETE") return this.deleteIssue(req);
    }
    const timeline = new RegExp(`^/ws/${WS}/dbt/plan/issues/(\\d+)/timeline$`).exec(path);
    if (method === "GET" && timeline) return this.timeline(req);
    const comments = new RegExp(`^/ws/${WS}/dbt/plan/issues/(\\d+)/comments$`).exec(path);
    if (method === "POST" && comments) return this.comment(req);
    const comment = new RegExp(`^/ws/${WS}/dbt/plan/comments/([^/]+)$`).exec(path);
    if (comment) {
      if (method === "PATCH") return this.updateComment(req);
      if (method === "DELETE") return this.deleteComment(req);
    }
    if (method === "GET" && path === `/ws/${WS}/dbt/plan/labels`) return { body: { items: this.labels } };
    if (method === "GET" && path === `/ws/${WS}/dbt/plan/milestones`) {
      return { body: milestoneList(this.milestones, this.milestones.filter((m) => !m.closed).length, 0) };
    }
    if (method === "GET" && path === `/ws/${WS}/dbt/plan/people`) {
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      const found = (q
        ? this.people.filter((p) => p.display_name.toLowerCase().includes(q))
        : this.people
      ).slice(0, 10);
      return { body: { people: found } };
    }
    if (method === "GET" && path === `/ws/${WS}/dbt/plan/board`) return { body: BOARD };
    return { status: 404, body: { error: "not mocked", code: "not_found" } };
  }

  issueRequests(): PlanningRequest[] {
    return this.requests.filter((r) => r.path === `/ws/${WS}/dbt/plan/issues`);
  }

  issueDetailRequests(): PlanningRequest[] {
    return this.requests.filter((r) => /^\/ws\/[^/]+\/dbt\/plan\/issues\/\d+$/.test(r.path));
  }
}

/** Routes `/api/**` into `mock`, with the signed-in user and the workspace of `WS`. */
export async function mockPlanning(page: Page, mock = new PlanningMock()): Promise<PlanningMock> {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") {
      return json({
        user_id: PERSON.lan.id,
        email: "lan@example.com",
        platform_roles: [],
        permissions: [],
      });
    }
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([
        {
          id: "w1",
          slug: WS,
          name: "Acme",
          status: "active",
          created_at: "2026-01-01T00:00:00Z",
          features: mock.features,
          permissions: mock.permissions,
        },
      ]);
    }
    const raw = req.postData();
    let body: unknown;
    try {
      body = raw ? JSON.parse(raw) : undefined;
    } catch {
      body = raw;
    }
    const reply = mock.handle(req.method(), url, body);
    return reply.body === undefined
      ? route.fulfill({ status: reply.status ?? 204 })
      : json(reply.body, reply.status ?? 200);
  });
  return mock;
}

/** A page with long Vietnamese and Arabic titles, 20 labels and 10 assignees. */
export function crowdedPage(): { issues: DbtPlanningIssuePage; labels: DbtPlanningLabel[]; people: DbtPlanningPerson[] } {
  const colors = ["gray", "red", "orange", "yellow", "green", "teal", "blue", "purple"] as const;
  const labels: DbtPlanningLabel[] = Array.from({ length: 20 }, (_, i) => ({
    id: `crowd-label-${i}`,
    name: `label-${String(i + 1).padStart(2, "0")} ${"dài".repeat(i % 3)}`,
    color: colors[i % colors.length]!,
  }));
  const people: DbtPlanningPerson[] = Array.from({ length: 10 }, (_, i) => ({
    id: `00000000-0000-0000-0000-0000000001${String(i).padStart(2, "0")}`,
    display_name: `person ${i + 1}`,
    hint: null,
  }));
  const titles = [
    "Sửa lỗi nhập dữ liệu ngân hàng vào thứ Hai khi không có tệp gửi đến, và ghi lại cảnh báo cho nhóm vận hành",
    "إصلاح استيراد البيانات المصرفية في أيام الاثنين عندما لا يرسل البنك أي ملف، مع إشعار فريق التشغيل",
    "A very long title that keeps going and going so that a narrow screen has to wrap it instead of pushing the page sideways",
    "Something shorter",
  ];
  const issues = titles.map((title, i) =>
    ({
      ...OPEN_ISSUES[i % OPEN_ISSUES.length]!,
      number: 100 + i,
      key: `EG-${100 + i}`,
      title,
      labels: labels.slice(0, 20),
      assignees: people,
      sub_issues: { total: 3, closed: i % 4 },
    }),
  );
  return { issues: issuePage(issues, 4, 0), labels, people };
}

export { CLOSED_ISSUES, ISSUES };
