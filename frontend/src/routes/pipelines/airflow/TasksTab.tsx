import { Link } from "react-router-dom";
import { ListStates } from "@/components/explore/ListStates";
import { ENTITY_LINK_CLASS } from "@/components/ui/entity-link";
import { StatusBadge } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { taskPath } from "./airflowPaths";
import { taskState, taskType } from "./runStates";
import { duration } from "./runTexts";
import { useTasks } from "./runsApi";

export function TasksTab({ ws, env, dag }: { ws: string; env: string; dag: string }) {
  const read = useTasks(ws, env, dag);
  const items = read.data?.items ?? [];
  return (
    <ListStates
      isLoading={read.isPending}
      isError={read.isError}
      error={read.error}
      errorText="The tasks could not be read."
      onRetry={() => void read.refetch()}
      hasData={items.length > 0}
      skeletonCols={4}
      empty={<p className="text-sm text-muted-foreground">No tasks.</p>}
    >
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Task</TableHead>
            <TableHead>Type</TableHead>
            <TableHead>Last state</TableHead>
            <TableHead>Median duration</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {items.map((t) => {
            const shown = t.last ? taskState(t.last.state) : null;
            return (
              <TableRow key={t.task_id}>
                <TableCell className="max-w-[20rem] break-all">
                  {t.last ? (
                    <Link className={ENTITY_LINK_CLASS} to={taskPath(ws, t.last.run, t.task_id, { tab: "log" })}>{t.display_name}</Link>
                  ) : t.display_name}
                </TableCell>
                <TableCell>{taskType(t)}</TableCell>
                <TableCell>
                  {shown ? <StatusBadge tone={shown.tone} icon={shown.icon}>{shown.label}</StatusBadge> : "Never run"}
                </TableCell>
                <TableCell className="tabular-nums">{duration(t.median_duration_s)}</TableCell>
              </TableRow>
            );
          })}
        </TableBody>
      </Table>
    </ListStates>
  );
}
