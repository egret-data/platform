import type {
  DbtChangeRequestDto,
  DbtPlanningBoard,
  DbtPlanningCloseReason,
  DbtPlanningIssue,
  DbtPlanningIssueLink,
  DbtProjectDto,
  DbtPlanningIssueDetail,
  DbtPlanningIssuePage,
  DbtPlanningLabel,
  DbtPlanningMilestone,
  DbtPlanningMilestoneList,
  DbtPlanningMilestoneRef,
  DbtPlanningPerson,
  DbtPlanningPullRef,
  DbtPlanningStatus,
  DbtPlanningSubIssueCounts,
  DbtPlanningTimelineEntry,
  DbtPlanningTimelinePage,
} from "@/api/generated/model";

/**
 * Canned answers of the planning API for the tests and the Playwright mock (T4a).
 * They carry the generated types and nothing else: no search, no tree, no versions,
 * no counting. A test names which answer comes for which request and passes the
 * counts openly.
 */

const NOW = Date.now();
const DAY = 86_400_000;

export const ago = (days: number): string => new Date(NOW - days * DAY).toISOString();

export const person = (over: Partial<DbtPlanningPerson> = {}): DbtPlanningPerson => ({
  id: "00000000-0000-0000-0000-000000000001",
  display_name: "minh",
  hint: null,
  ...over,
});

export const PERSON = {
  lan: person({ id: "00000000-0000-0000-0000-000000000001", display_name: "lan" }),
  minh: person({ id: "00000000-0000-0000-0000-000000000002", display_name: "minh" }),
  ha: person({ id: "00000000-0000-0000-0000-000000000003", display_name: "ha" }),
};

export const label = (over: Partial<DbtPlanningLabel> = {}): DbtPlanningLabel => ({
  id: "label-1",
  name: "airflow",
  color: "teal",
  ...over,
});

export const LABELS: DbtPlanningLabel[] = [
  label({ id: "label-airflow", name: "airflow", color: "teal" }),
  label({ id: "label-dbt", name: "dbt", color: "orange" }),
  label({ id: "label-finance", name: "finance", color: "blue" }),
  label({ id: "label-ingest", name: "ingest", color: "green" }),
  label({ id: "label-quality", name: "quality", color: "purple" }),
  label({ id: "label-urgent", name: "urgent", color: "red" }),
];

const LABEL_BY_NAME = new Map(LABELS.map((l) => [l.name, l]));

const labels = (...names: string[]): DbtPlanningLabel[] =>
  names.map((n) => {
    const found = LABEL_BY_NAME.get(n);
    if (!found) throw new Error(`fixture has no label ${n}`);
    return found;
  });

export const milestoneRef = (m: DbtPlanningMilestone): DbtPlanningMilestoneRef => ({
  id: m.id,
  title: m.title,
  due_date: m.due_date,
});

export const milestone = (over: Partial<DbtPlanningMilestone> = {}): DbtPlanningMilestone => ({
  id: "milestone-1",
  title: "2027-01",
  due_date: "2027-01-31",
  description: "",
  closed: false,
  open_issues: 0,
  closed_issues: 0,
  ...over,
});

export const MILESTONES: DbtPlanningMilestone[] = [
  milestone({ id: "m-2027-01", title: "2027-01", due_date: "2027-01-31", open_issues: 3, closed_issues: 1 }),
  milestone({ id: "m-2027-02", title: "2027-02", due_date: "2027-02-28", open_issues: 1, closed_issues: 0 }),
];

const MILESTONE_BY_TITLE = new Map(MILESTONES.map((m) => [m.title, m]));

const milestoneOf = (title: string | undefined): DbtPlanningMilestoneRef | null => {
  if (!title) return null;
  const found = MILESTONE_BY_TITLE.get(title);
  if (!found) throw new Error(`fixture has no milestone ${title}`);
  return milestoneRef(found);
};

export const PR_50: DbtPlanningPullRef = {
  project: { id: "p1", name: "Core data" },
  number: 50,
  title: "Book refunds on the order day",
  state: "open",
  delivery: null,
  reverted_by: null,
  from_description: true,
  href: "/pipelines/acme/changes/p1/50",
};

export const PR_45: DbtPlanningPullRef = {
  project: { id: "p1", name: "Core data" },
  number: 45,
  title: "Add not_negative test to fct_revenue",
  state: "merged",
  delivery: null,
  reverted_by: null,
  from_description: true,
  href: "/pipelines/acme/changes/p1/45",
};

export const pullRef = (over: Partial<DbtPlanningPullRef> = {}): DbtPlanningPullRef => ({ ...PR_50, ...over });

export const subIssues = (total = 0, closed = 0): DbtPlanningSubIssueCounts => ({ total, closed });

export const issue = (over: Partial<DbtPlanningIssue> = {}): DbtPlanningIssue => ({
  number: 11,
  key: "EG-11",
  title: "An issue",
  state: "open",
  close_reason: null,
  status: "todo",
  parent: null,
  type: null,
  sub_issues: subIssues(),
  assignees: [],
  labels: [],
  milestone: null,
  author: PERSON.minh,
  closed_by: null,
  closed_at: null,
  pull_requests: [],
  pull_requests_count: 0,
  comments_count: 0,
  created_at: ago(2),
  updated_at: ago(2),
  ...over,
});

const closed = (
  base: Parameters<typeof issue>[0] & {
    number: number;
    title: string;
    reason?: DbtPlanningCloseReason;
    daysClosed?: number;
  },
): DbtPlanningIssue =>
  issue({
    ...base,
    status: "done",
    state: "closed",
    close_reason: base.reason ?? "completed",
    closed_by: base.closed_by ?? PERSON.lan,
    closed_at: base.closed_at ?? ago(base.daysClosed ?? 4),
  });

export const ISSUES: DbtPlanningIssue[] = [
  issue({
    number: 6,
    key: "EG-6",
    title: "Nightly import from the bank fails on Mondays",
    type: "bug",
    status: "in_progress",
    assignees: [PERSON.ha],
    author: PERSON.minh,
    labels: labels("airflow", "urgent"),
    milestone: milestoneOf("2027-01"),
    created_at: ago(1),
    updated_at: ago(1),
  }),
  issue({
    number: 1,
    key: "EG-1",
    title: "Revenue figures Finance can trust",
    type: "feature",
    status: "in_progress",
    sub_issues: subIssues(3, 1),
    assignees: [PERSON.minh],
    author: PERSON.minh,
    labels: labels("finance"),
    milestone: milestoneOf("2027-01"),
    created_at: ago(14),
    updated_at: ago(3),
  }),
  issue({
    number: 3,
    key: "EG-3",
    title: "Book refunds on the day of the order",
    type: "feature",
    status: "in_progress",
    sub_issues: subIssues(3, 1),
    assignees: [PERSON.lan, PERSON.minh],
    author: PERSON.minh,
    labels: labels("finance"),
    milestone: milestoneOf("2027-01"),
    comments_count: 1,
    created_at: ago(3),
    updated_at: ago(2),
  }),
  issue({
    number: 4,
    key: "EG-4",
    title: "Load exchange rates every day",
    type: "task",
    status: "todo",
    assignees: [PERSON.ha],
    author: PERSON.lan,
    labels: labels("airflow", "ingest"),
    milestone: milestoneOf("2027-02"),
    created_at: ago(2),
    updated_at: ago(2),
  }),
  closed({
    number: 7,
    key: "EG-7",
    title: "Test that revenue is never negative",
    type: "task",
    assignees: [PERSON.lan],
    author: PERSON.lan,
    labels: labels("dbt", "quality"),
    milestone: milestoneOf("2027-01"),
    pull_requests: [PR_45],
    pull_requests_count: 1,
    created_at: ago(7),
    daysClosed: 4,
  }),
  closed({
    number: 8,
    key: "EG-8",
    title: "Agree on the rule with Finance",
    type: "task",
    assignees: [PERSON.lan],
    author: PERSON.lan,
    created_at: ago(3),
    daysClosed: 2,
  }),
  issue({
    number: 9,
    key: "EG-9",
    title: "Change fct_revenue",
    type: "task",
    status: "in_review",
    assignees: [PERSON.minh],
    author: PERSON.lan,
    labels: labels("dbt"),
    milestone: milestoneOf("2027-01"),
    pull_requests: [PR_50],
    pull_requests_count: 1,
    created_at: ago(3),
    updated_at: ago(1),
  }),
  issue({
    number: 10,
    key: "EG-10",
    title: "Rebuild the last 90 days once",
    type: "task",
    status: "todo",
    assignees: [PERSON.ha],
    author: PERSON.lan,
    labels: labels("airflow"),
    created_at: ago(2),
    updated_at: ago(2),
  }),
];

export const OPEN_ISSUES: DbtPlanningIssue[] = [ISSUES[0]!, ISSUES[1]!, ISSUES[2]!, ISSUES[3]!, ISSUES[6]!, ISSUES[7]!];
export const CLOSED_ISSUES: DbtPlanningIssue[] = [ISSUES[4]!, ISSUES[5]!];

export const issuePage = (
  items: DbtPlanningIssue[],
  open: number,
  closed: number,
  next_cursor: string | null = null,
): DbtPlanningIssuePage => ({ items, open, closed, next_cursor });

export const issueDetail = (over: Partial<DbtPlanningIssueDetail> = {}): DbtPlanningIssueDetail => {
  const base = issue();
  return {
    ...base,
    description: "",
    text_version: 1,
    parent: null,
    children: [],
    branches: [],
    mentions: [],
    viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false, branch_projects: null, branch_name: null },
    ...over,
  };
};

export const milestoneList = (items: DbtPlanningMilestone[], open = 0, closed = 0): DbtPlanningMilestoneList => ({
  items,
  open,
  closed,
});

const column = (status: DbtPlanningStatus, total: number, items: DbtPlanningIssue[]) => ({ status, total, items });

export const BOARD: DbtPlanningBoard = {
  name: "Data platform",
  columns: [
    column("todo", 2, [ISSUES[3]!, ISSUES[7]!]),
    column("in_progress", 3, [ISSUES[0]!, ISSUES[1]!, ISSUES[2]!]),
    column("in_review", 1, [ISSUES[6]!]),
    column("done", 2, [ISSUES[4]!, ISSUES[5]!]),
  ],
};

export const timelineEntry = (over: Partial<DbtPlanningTimelineEntry> = {}): DbtPlanningTimelineEntry => ({
  id: "entry-1",
  kind: "comment",
  actor: PERSON.minh,
  event: null,
  data: null,
  pull_request: null,
  body_md: "Finance closes the month on the 10th, so this has to be live before that.",
  mentions: [],
  created_at: ago(2),
  edited_at: null,
  deleted: false,
  can_edit: false,
  can_delete: false,
  ...over,
});

export const timelinePage = (
  items: DbtPlanningTimelineEntry[] = [timelineEntry()],
  next_cursor: string | null = null,
): DbtPlanningTimelinePage => ({ items, next_cursor });

export const projectDto = (over: Partial<DbtProjectDto> = {}): DbtProjectDto => ({
  id: "p1",
  name: "Core data",
  repo_url: "https://github.com/acme/shop",
  default_branch: "main",
  subdirectory: "",
  git_secret_id: null,
  engine_database_id: "db1",
  engine_kind: "trino",
  capabilities: { personal_schema: true, write_audit_publish: true, data_diff: true, preview: true },
  dev_catalog: "dev",
  dbt_version: "1.11",
  created_at: ago(30),
  updated_at: ago(2),
  ...over,
});

export const changeRequest = (over: Partial<DbtChangeRequestDto> = {}): DbtChangeRequestDto => ({
  id: "cr-50",
  number: 50,
  title: "Book refunds on the order day",
  description: null,
  status: "open",
  draft: false,
  head_branch: "feature/refunds",
  base_branch: "main",
  head_sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
  base_sha: "ffee0011",
  host: { kind: "github", url: "https://github.com/acme/shop/pull/50", mergeable: true },
  author: { user: PERSON.minh, host_login: "minh" },
  created_at: ago(3),
  updated_at: ago(1),
  merged_at: null,
  merged_sha: null,
  closed_at: null,
  closed_by: null,
  ci: { state: "passed", run_id: null, run_head_sha: null, finished_at: null } as DbtChangeRequestDto["ci"],
  schema: { name: "ci_cr50", state: "active" },
  sync: { state: "ok", last_synced_at: ago(1) },
  release_ids: [],
  viewer_can: { edit: true, close: true, reopen: false, rerun_ci: false, preview: false },
  ...over,
});

export const issueLink = (
  over: Partial<{ issue: Partial<Omit<DbtPlanningIssueLink["issue"], "status">>; from_description: boolean }> = {},
): { issue: Omit<DbtPlanningIssueLink["issue"], "status">; from_description: boolean } => {
  const base: Omit<DbtPlanningIssueLink["issue"], "status"> = {
    number: 9,
    key: "EG-9",
    title: "Change fct_revenue",
    state: "open",
    close_reason: null,
  };
  return { issue: { ...base, ...over.issue }, from_description: over.from_description ?? false };
};
