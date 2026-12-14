import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { useId, useMemo, useState, type ReactNode } from "react";
import { LocalDateTimeField } from "@/components/ui/date-time-picker";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { ChevronDown, ChevronLeft, ChevronRight, Download, History, RotateCw } from "lucide-react";
import dayjs from "dayjs";
import {
  getWorkflowExportExecutionsCsvUrl,
  useWorkflowListExecutionNamespaceFlows,
  useWorkflowListExecutionNamespaces,
  workflowListExecutions,
} from "@/api/generated/workflow/workflow";
import type { ExecutionListItemDto, WorkflowExportExecutionsCsvParams } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { EmptyState } from "@/components/explore/EmptyState";
import { FacetSelect, FACET_ALL } from "@/components/explore/FacetSelect";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { ListToolbarButton } from "@/components/explore/ListToolbarButton";
import { SummaryStrip, type SummaryStripItem } from "@/components/explore/SummaryStrip";
import { BulkActionBar } from "@/components/workflows/executions/BulkActionBar";
import { queryFilterParams } from "@/components/workflows/executions/bulkModel";
import { StateChip } from "@/components/workflows/StateChip";
import { WorkerOffNotice } from "@/components/workflows/WorkerOffNotice";
import { formatDuration, isTerminalState } from "@/components/workflows/executionState";
import {
  ESTIMATED_DURATION_TITLE,
  executionDuration,
  executionStart,
  startTitle,
} from "@/components/workflows/executions/timing";
import { useNow } from "@/components/workflows/executions/polling";
import { TriggerLabel } from "@/components/workflows/executions/trigger";
import { timeAgo } from "@/lib/relativeTime";
import {
  clearedFilters,
  EXECUTION_STATE_NAMES,
  isFiltering,
  LIST_POLL_MS,
  PAGE_SIZE,
  pageCount,
  readFilters,
  TIME_PRESETS,
  toQueryParams,
  withFilters,
  type ExecutionFilters,
} from "@/routes/workflows/executionsListModel";
import { workflowsKeys } from "@/routes/workflows/queryKeys";
import { ENTITY_LINK_CLASS } from "@/components/ui/entity-link";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";

/** One page as the list shows it: the rows, the whole match's size, and whether the server's worker runs. */
interface ListPage {
  rows: ExecutionListItemDto[];
  total: number;
  workerEnabled: boolean;
}

/**
 * Reads one page. The time preset becomes `since` HERE, at fetch time, so each
 * poll asks for the window ending now while the query key (the filters, not
 * the timestamps) stays put. That is why this calls the orval fetcher inside
 * `useQuery` rather than `useWorkflowListExecutions`, whose params, and so
 * whose `since`, are fixed at render.
 */
async function fetchPage(
  ws: string,
  filters: ExecutionFilters,
  pins: { pinnedFlowId?: string; pinnedNamespace?: string },
  signal: AbortSignal,
): Promise<ListPage> {
  // `customInstance` throws `ApiError` on a non-2xx answer; the check narrows the union.
  // FE-DATA-2 exception: a generated fetcher called directly, for parameters computed at fetch time (`since` from the time preset).
  const res = await workflowListExecutions(ws, toQueryParams(filters, Date.now(), pins), { signal });
  if (res.status !== 200) throw new Error("The executions could not be loaded.");
  return { rows: res.data.rows, total: res.data.total, workerEnabled: res.data.worker_enabled };
}

const errorMessage = (e: unknown) => (e instanceof Error && e.message ? e.message : "the request failed");

/** `SUCCESS` → `Success`, the chip's own word. */
const stateWord = (s: string) => s.charAt(0).toUpperCase() + s.slice(1).toLowerCase();

/**
 * The executions list (W7b spec §4.1), at `executions` and, with
 * `pinnedFlowId`, as the flow detail's Executions tab.
 *
 * - Every filter, the child switch and the page live in the URL
 *   (`executionsListModel.ts`, FE-PAGE-2).
 * - By default it hides loop iterations and subflow and flow-trigger
 *   children (`root_only`); a `CREATE_NEW_EXECUTION` retry stays, labelled
 *   Retry. "Show child executions" adds the hidden ones.
 * - It polls every 5 s while a row on the page is not terminal, and only while
 *   the browser tab is visible: react-query skips an interval tick while the
 *   document is hidden (`refetchIntervalInBackground: false`).
 * - On the flow's tab it has no page frame (the flow page owns the `h1`), no
 *   flow column, and no flow or namespace filter.
 * - With `pinnedNamespace`, as a namespace's Executions tab (W7d spec §4.2),
 *   it has no page frame either. It asks for the namespace and its children
 *   (`namespace_prefix`), shows no namespace filter, and keeps the flow
 *   column and a flow filter offering the namespace's flows.
 */
export default function ExecutionsList({
  pinnedFlowId,
  pinnedNamespace,
}: {
  pinnedFlowId?: string;
  pinnedNamespace?: string;
}) {
  const ws = useParams().workspace!;
  const base = `${legacyWorkflowsBase(ws)}`;
  const flowPinned = pinnedFlowId !== undefined;
  const namespacePinned = pinnedNamespace !== undefined;
  const embedded = flowPinned || namespacePinned;

  const [params, setParams] = useSearchParams();
  const filters = useMemo(
    () => readFilters(params, { pinned: flowPinned, pinnedNamespace: namespacePinned }),
    [params, flowPinned, namespacePinned],
  );
  // A picker pushes an entry, so Back undoes it; the time inputs replace theirs.
  const setFilters = (patch: Partial<ExecutionFilters>, replace = false) =>
    setParams((p) => withFilters(p, patch), { replace });

  // The pickers read the distinct namespaces and flow keys executions exist in
  // (7e #5). The flow's tab shows neither; a namespace's tab only the flow
  // picker, over its own flows; elsewhere the flow picker follows the chosen namespace.
  const namespacesQuery = useWorkflowListExecutionNamespaces(ws, {
    query: { queryKey: workflowsKeys.executionNamespaces(ws), enabled: !embedded },
  });
  const namespaces = namespacesQuery.data?.status === 200 ? namespacesQuery.data.data : [];
  const flowNamespace = pinnedNamespace ?? filters.namespace;
  const flowKeysQuery = useWorkflowListExecutionNamespaceFlows(ws, flowNamespace, {
    // A namespace's own tab takes its keys from the executions it has loaded (below): the distinct
    // endpoint answers for the exact namespace only, and that tab includes the child namespaces.
    query: {
      queryKey: workflowsKeys.executionFlows(ws, flowNamespace),
      enabled: !flowPinned && !namespacePinned && flowNamespace !== "",
    },
  });
  const endpointFlowKeys = flowKeysQuery.data?.status === 200 ? flowKeysQuery.data.data : [];

  const query = useQuery({
    queryKey: workflowsKeys.executions(ws, {
      ...filters,
      pinnedFlowId: pinnedFlowId ?? null,
      // Only when pinned, so the other lists' keys are as they were.
      ...(namespacePinned ? { pinnedNamespace } : {}),
    }),
    queryFn: ({ signal }) => fetchPage(ws, filters, { pinnedFlowId, pinnedNamespace }, signal),
    // A new page or filter keeps the old rows on screen until the answer lands.
    placeholderData: keepPreviousData,
    refetchInterval: (q) => (q.state.data?.rows.some((r) => !isTerminalState(r.state)) ? LIST_POLL_MS : false),
    refetchIntervalInBackground: false,
  });
  const page = query.data;
  // The distinct flow keys of every page this tab has loaded, kept across filters so that picking
  // a flow does not narrow the picker to it.
  const [seen, setSeen] = useState<{ from: ListPage | undefined; keys: string[] }>({ from: undefined, keys: [] });
  if (namespacePinned && page && seen.from !== page) {
    // Adjusted during render, the pattern React documents for state derived from a changed value.
    const keys = new Set(seen.keys);
    for (const r of page.rows) keys.add(r.flow_key);
    setSeen({ from: page, keys: [...keys].sort() });
  }
  const seenKeys = seen.keys;
  const flowKeys = namespacePinned ? seenKeys : endpointFlowKeys;
  const now = useNow();

  // Row selection (package 7f). The chosen rows are kept whole, so their states still decide the toolbar
  // when the user pages on; `allMatching` widens the action from the chosen rows to the whole filter.
  const [selected, setSelected] = useState<Map<string, ExecutionListItemDto>>(new Map());
  const [allMatching, setAllMatching] = useState(false);
  const filterKey = JSON.stringify({ ...filters, page: 0 });
  const [selectionFor, setSelectionFor] = useState(filterKey);
  if (selectionFor !== filterKey) {
    // A new filter is a new population: the old choice no longer describes it (adjusted during render).
    setSelectionFor(filterKey);
    setSelected(new Map());
    setAllMatching(false);
  }
  const clearSelection = () => {
    setSelected(new Map());
    setAllMatching(false);
  };
  const toggleRow = (row: ExecutionListItemDto, on: boolean) => {
    setAllMatching(false);
    setSelected((prev) => {
      const next = new Map(prev);
      if (on) next.set(row.id, row);
      else next.delete(row.id);
      return next;
    });
  };
  const togglePage = (rows: ExecutionListItemDto[], on: boolean) => {
    setAllMatching(false);
    setSelected((prev) => {
      const next = new Map(prev);
      for (const r of rows) {
        if (on) next.set(r.id, r);
        else next.delete(r.id);
      }
      return next;
    });
  };

  // The CSV carries the list's filters, not its page; a time preset's window ends at the clock's tick.
  const exportParams: WorkflowExportExecutionsCsvParams = toQueryParams(filters, now, { pinnedFlowId, pinnedNamespace });
  // The export takes no paging: a page's `limit` and `offset` are dropped.
  delete (exportParams as { limit?: number }).limit;
  delete (exportParams as { offset?: number }).offset;
  const exportHref = getWorkflowExportExecutionsCsvUrl(ws, exportParams);

  const refresh = (
    <>
      {page ? (
        <span data-testid="executions-updated" className="text-sm text-muted-foreground tabular-nums">
          Updated {formatDuration(now - query.dataUpdatedAt)} ago
        </span>
      ) : null}
      <ListToolbarButton icon={RotateCw} label="Refresh" onClick={() => void query.refetch()} />
      <Button asChild variant="outline" size="sm">
        <a href={exportHref} download>
          <Download aria-hidden />
          Export CSV
        </a>
      </Button>
    </>
  );

  const body = (
    <>
      {/* KI-013. Not on the flow's tab: the flow page above it says so already. */}
      {page && !page.workerEnabled && !flowPinned ? <WorkerOffNotice className="mb-3" /> : null}
      <FilterBar
        showNamespace={!embedded}
        showFlow={!flowPinned}
        filters={filters}
        setFilters={setFilters}
        namespaces={namespaces}
        flowKeys={flowKeys}
        flowDisabled={flowNamespace === ""}
        trailing={embedded ? refresh : null}
      />
      {renderContent()}
    </>
  );

  function renderContent(): ReactNode {
    // Error first (FE-STATE-1), while nothing has loaded. Once a page has
    // loaded, a failed refresh keeps it on screen and says so (spec §4.1).
    if (query.isError && !page) {
      return (
        <Alert variant="destructive">
          <AlertDescription className="flex flex-wrap items-center gap-3">
            <span>The executions could not be loaded: {errorMessage(query.error)}. Try again.</span>
            <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
              <RotateCw aria-hidden />
              Retry
            </Button>
          </AlertDescription>
        </Alert>
      );
    }
    if (!page) return <ListSkeleton cols={flowPinned ? 7 : 8} />;

    const refreshError = query.isError ? (
      <Alert variant="destructive" className="mb-3">
        <AlertDescription className="flex flex-wrap items-center gap-3">
          <span>
            The executions could not be refreshed: {errorMessage(query.error)}. What is shown was read at{" "}
            {new Date(query.dataUpdatedAt).toLocaleTimeString()}.
          </span>
          <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
            <RotateCw aria-hidden />
            Retry
          </Button>
        </AlertDescription>
      </Alert>
    ) : null;

    if (page.rows.length === 0) {
      let empty: ReactNode;
      if (page.total > 0) {
        // A shared link to a page that no longer exists.
        empty = (
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-sm text-muted-foreground">This page is past the end of the list.</p>
            <Button variant="outline" size="sm" onClick={() => setFilters({ page: 1 })}>
              Go to the first page
            </Button>
          </div>
        );
      } else if (isFiltering(filters)) {
        empty = (
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-sm text-muted-foreground">No executions match the current filters.</p>
            <Button variant="outline" size="sm" onClick={() => setFilters(clearedFilters(filters))}>
              Clear filters
            </Button>
          </div>
        );
      } else if (namespacePinned) {
        empty = (
          <EmptyState
            variant="dashed"
            icon={History}
            title="No executions in this namespace yet"
            description="Each run of a flow in this namespace, or in a namespace below it, appears here."
          />
        );
      } else if (embedded) {
        empty = (
          <EmptyState
            variant="dashed"
            icon={History}
            title="This flow has not run yet"
            description="Each run of this flow appears here: from its Run button, a schedule, a webhook or another flow."
          />
        );
      } else {
        empty = (
          <EmptyState
            variant="dashed"
            icon={History}
            title="No executions yet"
            description="An execution appears here each time a flow runs: from its Run button, a schedule, a webhook or another flow."
            action={
              <Button asChild>
                <Link to={`${base}/flows`}>Go to flows</Link>
              </Button>
            }
          />
        );
      }
      return (
        <>
          {refreshError}
          {empty}
        </>
      );
    }

    return (
      <>
        {refreshError}
        <div className="mb-3" data-testid="executions-summary">
          <SummaryStrip items={summaryItems(page, filters, setFilters)} />
        </div>
        {selected.size > 0 ? (
          <>
            <SelectAllBanner page={page} selected={selected.size} pageFull={pageChecked(page.rows, selected) === true} allMatching={allMatching} onAll={() => setAllMatching(true)} onClear={clearSelection} />
            <BulkActionBar
              ws={ws}
              rows={[...selected.values()]}
              count={allMatching ? page.total : selected.size}
              mode={allMatching ? "query" : "ids"}
              filter={() => queryFilterParams(filters, Date.now(), { pinnedFlowId, pinnedNamespace })}
              onDone={clearSelection}
            />
          </>
        ) : null}
        <div aria-busy={query.isPlaceholderData} className={query.isPlaceholderData ? "opacity-60" : undefined}>
          <Table data-testid="executions-table">
            <TableHeader>
              <TableRow>
                <TableHead className="w-10">
                  <Checkbox
                    aria-label="Select all executions on this page"
                    checked={pageChecked(page.rows, selected)}
                    onCheckedChange={(c) => togglePage(page.rows, c === true)}
                  />
                </TableHead>
                <TableHead>ID</TableHead>
                {flowPinned ? null : <TableHead>Flow</TableHead>}
                <TableHead>Namespace</TableHead>
                <TableHead>State</TableHead>
                <TableHead>Start</TableHead>
                <TableHead>Duration</TableHead>
                <TableHead>Trigger</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {page.rows.map((row) => (
                <ExecutionRow
                  key={row.id}
                  row={row}
                  base={base}
                  showFlow={!flowPinned}
                  now={now}
                  selection={{ checked: selected.has(row.id), onChange: (on) => toggleRow(row, on) }}
                />
              ))}
            </TableBody>
          </Table>
        </div>
        <Pager page={page} filters={filters} setFilters={setFilters} />
      </>
    );
  }

  if (embedded) return <div className="grid gap-0">{body}</div>;
  // The server refused the page's own read: the shared refusal, not a red
  // box with "forbidden" under a title bar that offers actions (KI-231).
  if (!embedded && isForbidden(query.error)) {
    return <Forbidden reason={refusalReason(query.error, "Workflows need the workflow:read permission in this workspace.")} />;
  }

  return (
    <ListPageShell title="Executions" toolbar={refresh}>
      {body}
    </ListPageShell>
  );
}

/**
 * The strip: the whole match's size, then the states on this page. A state
 * count is a quick filter, as Kestra's state chip is: it narrows the list to
 * that state, and a second press clears it.
 */
function summaryItems(
  page: ListPage,
  filters: ExecutionFilters,
  setFilters: (patch: Partial<ExecutionFilters>) => void,
): SummaryStripItem[] {
  const counts = new Map<string, number>();
  for (const r of page.rows) counts.set(r.state, (counts.get(r.state) ?? 0) + 1);
  const order = (s: string) => {
    const i = (EXECUTION_STATE_NAMES as readonly string[]).indexOf(s);
    return i < 0 ? EXECUTION_STATE_NAMES.length : i;
  };
  const items: SummaryStripItem[] = [{ label: "executions", singular: "execution", value: page.total }];
  if (page.total > page.rows.length) items.push({ label: "on this page", value: page.rows.length });
  for (const [state, n] of [...counts].sort((a, b) => order(a[0]) - order(b[0]) || a[0].localeCompare(b[0]))) {
    const only = filters.states.length === 1 && filters.states[0] === state;
    items.push({
      label: state.toLowerCase(),
      value: n,
      active: only,
      onClick: () => setFilters({ states: only ? [] : [state] }),
    });
  }
  return items;
}

/**
 * One row of the list. Exported for the namespace Overview's recent executions
 * (W7d), which show the same columns.
 */
export function ExecutionRow({
  row,
  base,
  showFlow,
  now,
  selection,
}: {
  row: ExecutionListItemDto;
  base: string;
  showFlow: boolean;
  now: number;
  /** The list's row checkbox; the namespace Overview's recent executions show none. */
  selection?: { checked: boolean; onChange: (on: boolean) => void };
}) {
  const start = executionStart(row);
  const duration = executionDuration(row, now);
  return (
    <TableRow data-state={selection?.checked ? "selected" : undefined}>
      {selection ? (
        <TableCell className="w-10">
          <Checkbox
            aria-label={`Select execution ${row.id.slice(0, 8)}`}
            checked={selection.checked}
            onCheckedChange={(c) => selection.onChange(c === true)}
          />
        </TableCell>
      ) : null}
      <TableCell>
        <Link
          className="font-mono text-xs hover:underline"
          to={`${base}/executions/${encodeURIComponent(row.id)}`}
          title={row.id}
        >
          {row.id.slice(0, 8)}
        </Link>
      </TableCell>
      {showFlow ? (
        <TableCell>
          {row.flow_id ? (
            <Link className={ENTITY_LINK_CLASS} to={`${base}/flows/${encodeURIComponent(row.flow_id)}/edit`}>
              {row.flow_key}
            </Link>
          ) : (
            // A flow deleted for good is `flow_id: null`; its name is still what ran.
            row.flow_key
          )}
        </TableCell>
      ) : null}
      <TableCell className="text-muted-foreground">{row.namespace}</TableCell>
      <TableCell>
        <StateChip state={row.state} kind="execution" />
      </TableCell>
      <TableCell className="text-muted-foreground">
        <span title={startTitle(start)}>{start.kind === "created" ? "Not started" : timeAgo(start.iso)}</span>
      </TableCell>
      <TableCell className="tabular-nums">
        {duration === null ? (
          <span className="text-muted-foreground">—</span>
        ) : duration.estimated ? (
          <span title={ESTIMATED_DURATION_TITLE}>
            ≈ {formatDuration(duration.ms)}
            <span className="sr-only"> (estimated)</span>
          </span>
        ) : (
          formatDuration(duration.ms)
        )}
      </TableCell>
      <TableCell>
        <TriggerLabel row={row} />
      </TableCell>
    </TableRow>
  );
}

/** The header checkbox: all, some (indeterminate) or none of this page's rows are chosen. */
function pageChecked(rows: ExecutionListItemDto[], selected: Map<string, ExecutionListItemDto>): boolean | "indeterminate" {
  const n = rows.filter((r) => selected.has(r.id)).length;
  return n === 0 ? false : n === rows.length ? true : "indeterminate";
}

/**
 * Gmail's "select all matching": with a whole page chosen and more rows behind it, offers to widen the
 * action to every execution the filter matches (the `by-query` routes), and says so once it has.
 */
function SelectAllBanner({
  page,
  selected,
  pageFull,
  allMatching,
  onAll,
  onClear,
}: {
  page: ListPage;
  selected: number;
  /** Every row of the CURRENT page is chosen (the header checkbox's basis, not the cross-page count). */
  pageFull: boolean;
  allMatching: boolean;
  onAll: () => void;
  onClear: () => void;
}) {
  if (allMatching) {
    return (
      <div className="mb-2 flex flex-wrap items-center gap-2 text-sm">
        <span className="tabular-nums">{`All ${page.total} executions matching this filter are selected.`}</span>
        <Button variant="link" size="sm" className="h-auto p-0" onClick={onClear}>
          Clear selection
        </Button>
      </div>
    );
  }
  if (!pageFull || page.total <= selected) return null;
  return (
    <div className="mb-2 flex flex-wrap items-center gap-2 text-sm">
      <span className="tabular-nums">{`${selected} selected.`}</span>
      <Button variant="link" size="sm" className="h-auto p-0 tabular-nums" onClick={onAll}>
        {`Select all ${page.total} matching this filter`}
      </Button>
    </div>
  );
}

function Pager({
  page,
  filters,
  setFilters,
}: {
  page: ListPage;
  filters: ExecutionFilters;
  setFilters: (patch: Partial<ExecutionFilters>) => void;
}) {
  const pages = pageCount(page.total);
  if (pages <= 1 && filters.page <= 1) return null;
  const first = (filters.page - 1) * PAGE_SIZE + 1;
  const last = first + page.rows.length - 1;
  return (
    <div className="mt-3 text-sm text-muted-foreground">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="tabular-nums">{`Showing ${first}–${last} of ${page.total}`}</span>
        <div className="flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            disabled={filters.page <= 1}
            onClick={() => setFilters({ page: filters.page - 1 })}
          >
            <ChevronLeft aria-hidden />
            Previous
          </Button>
          <span className="tabular-nums">{`Page ${filters.page} of ${pages}`}</span>
          <Button
            variant="outline"
            size="sm"
            disabled={filters.page >= pages}
            onClick={() => setFilters({ page: filters.page + 1 })}
          >
            Next
            <ChevronRight aria-hidden />
          </Button>
        </div>
      </div>
    </div>
  );
}

/** A UTC instant as a `datetime-local` value, in the viewer's zone. */
const toLocalInput = (iso: string) => (iso ? dayjs(iso).format("YYYY-MM-DDTHH:mm") : "");
/** A `datetime-local` value, read in the viewer's zone, as a UTC instant. */
const fromLocalInput = (v: string) => {
  const d = v ? new Date(v) : null;
  return d && !Number.isNaN(d.getTime()) ? d.toISOString() : "";
};

/**
 * The filter row, Kestra's executions filters on egret's controls: state
 * (several), namespace with its child namespaces, flow, time window, and the
 * child switch.
 */
function FilterBar({
  showNamespace,
  showFlow,
  filters,
  setFilters,
  namespaces,
  flowKeys,
  flowDisabled,
  trailing,
}: {
  /** False on a flow's or a namespace's own tab. */
  showNamespace: boolean;
  /** False on a flow's own tab. */
  showFlow: boolean;
  filters: ExecutionFilters;
  setFilters: (patch: Partial<ExecutionFilters>, replace?: boolean) => void;
  /** The distinct namespaces executions exist in. */
  namespaces: string[];
  /** The distinct flow keys of the chosen (or pinned) namespace. */
  flowKeys: string[];
  /** No namespace is chosen yet, so there are no flows to offer. */
  flowDisabled: boolean;
  trailing: ReactNode;
}) {
  const id = useId();
  const namespaceOptions = useMemo(() => {
    const known = [...namespaces];
    // A shared link can name a namespace no execution lives in any more; it stays selectable.
    if (filters.namespace && !known.includes(filters.namespace)) known.push(filters.namespace);
    return known.map((ns) => ({ value: ns, label: ns }));
  }, [namespaces, filters.namespace]);
  const flowOptions = useMemo(() => {
    const keys = [...flowKeys];
    if (filters.flow && !keys.includes(filters.flow)) keys.push(filters.flow);
    return keys.map((k) => ({ value: k, label: k }));
  }, [flowKeys, filters.flow]);

  return (
    <div className="mb-3 flex flex-wrap items-center gap-2">
      <StatePicker states={filters.states} onChange={(states) => setFilters({ states })} />
      {showNamespace ? (
        <>
          <FacetSelect
            label="Namespace"
            value={filters.namespace || FACET_ALL}
            onChange={(v) => setFilters({ namespace: v === FACET_ALL ? "" : v, flow: "", subNamespaces: v === FACET_ALL ? false : filters.subNamespaces })}
            options={namespaceOptions}
          />
          {filters.namespace ? (
            <div className="flex items-center gap-1.5">
              <Checkbox
                id={`${id}-subns`}
                checked={filters.subNamespaces}
                onCheckedChange={(c) => setFilters({ subNamespaces: c === true })}
              />
              <Label htmlFor={`${id}-subns`} className="text-sm font-normal">
                Include child namespaces
              </Label>
            </div>
          ) : null}
        </>
      ) : null}
      {showFlow ? (
        <FacetSelect
          label="Flow"
          value={filters.flow || FACET_ALL}
          onChange={(v) => setFilters({ flow: v === FACET_ALL ? "" : v })}
          options={flowOptions}
          disabled={flowDisabled}
          disabledReason="Pick a namespace first"
        />
      ) : null}
      <FacetSelect
        label="Time"
        value={filters.time || FACET_ALL}
        onChange={(v) => setFilters({ time: v === FACET_ALL ? "" : (v as ExecutionFilters["time"]), since: "", until: "" })}
        options={[...TIME_PRESETS.map((p) => ({ value: p.value, label: p.label })), { value: "custom", label: "Custom" }]}
      />
      {filters.time === "custom" ? (
        <>
          <div className="flex items-center gap-1.5">
            <Label htmlFor={`${id}-since`} className="text-sm font-normal">
              From
            </Label>
            <LocalDateTimeField
              id={`${id}-since`}
              className="h-9 w-auto"
              value={toLocalInput(filters.since)}
              onChange={(v) => setFilters({ since: fromLocalInput(v), until: filters.until, time: "custom" }, true)}
            />
          </div>
          <div className="flex items-center gap-1.5">
            <Label htmlFor={`${id}-until`} className="text-sm font-normal">
              To
            </Label>
            <LocalDateTimeField
              id={`${id}-until`}
              className="h-9 w-auto"
              value={toLocalInput(filters.until)}
              onChange={(v) => setFilters({ until: fromLocalInput(v), since: filters.since, time: "custom" }, true)}
            />
          </div>
        </>
      ) : null}
      <div className="flex items-center gap-2">
        <Switch
          id={`${id}-child`}
          checked={filters.showChildren}
          onCheckedChange={(c) => setFilters({ showChildren: c })}
        />
        <Label htmlFor={`${id}-child`} className="text-sm font-normal">
          Show child executions
        </Label>
      </div>
      {trailing ? <div className="ml-auto flex items-center gap-2">{trailing}</div> : null}
    </div>
  );
}

/** Several states at once, sent as one comma list. The menu stays open while picking. */
function StatePicker({ states, onChange }: { states: string[]; onChange: (states: string[]) => void }) {
  const summary =
    states.length === 0 ? "All" : states.length <= 2 ? states.map(stateWord).join(", ") : `${states.length} selected`;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="outline" className="h-9">
          <span className="text-muted-foreground">State:</span>
          {summary}
          <ChevronDown aria-hidden className="opacity-50" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="max-h-80 overflow-y-auto">
        {states.length > 0 ? (
          <>
            <DropdownMenuItem onSelect={() => onChange([])}>Show all states</DropdownMenuItem>
            <DropdownMenuSeparator />
          </>
        ) : null}
        {EXECUTION_STATE_NAMES.map((s) => (
          <DropdownMenuCheckboxItem
            key={s}
            checked={states.includes(s)}
            onSelect={(e) => e.preventDefault()}
            onCheckedChange={(on) => onChange(on ? [...states, s] : states.filter((x) => x !== s))}
          >
            <StateChip state={s} kind="execution" />
          </DropdownMenuCheckboxItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
