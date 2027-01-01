import { useState } from "react";
import { Link } from "react-router-dom";
import { Plus, Wind } from "lucide-react";
import dayjs from "dayjs";

import { useAirflowListInstances, useAirflowOptions } from "@/api/generated/airflow/airflow";
import type { AirflowMissing } from "@/api/generated/model";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListStates } from "@/components/explore/ListStates";
import { PageContainer } from "@/components/layout/PageContainer";
import { PageTitle } from "@/components/layout/PageTitle";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ENTITY_LINK_CLASS } from "@/components/ui/entity-link";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { fullTimestamp } from "@/lib/relativeTime";
import { Forbidden, isForbidden } from "@/routes/Forbidden";
import { CreateInstanceDialog } from "./CreateInstanceDialog";
import { StateBadge } from "./StateBadge";
import { refreshInterval, useAirflowCan } from "./airflowQueries";
import { tierText } from "./airflowTexts";

const HELM_VALUE: Record<AirflowMissing, string> = {
  enabled: "airflow.enabled",
  namespaces: "airflow.namespaces",
  image: "airflow.image",
  database_egress: "airflow.database.egress",
  logs_egress: "airflow.logs.egress",
};

export const AIRFLOW_DOCS_URL = "https://egret-data.github.io/docs/platform/control-plane/airflow";

export default function AirflowInstances() {
  const [creating, setCreating] = useState(false);
  const can = useAirflowCan();
  const list = useAirflowListInstances({
    query: {
      retry: false,
      refetchInterval: (q) => refreshInterval(q.state.data?.status === 200 ? q.state.data.data.instances : [], q.state.error),
    },
  });
  const optionsQ = useAirflowOptions({ query: { retry: false } });
  const options = optionsQ.data?.status === 200 ? optionsQ.data.data : undefined;
  const instances = list.data?.status === 200 ? list.data.data.instances : [];

  if (isForbidden(list.error)) return <Forbidden reason="This page needs the airflow:read permission." />;

  const createButton =
    can("airflow:manage") && options?.configured ? (
      <Button size="sm" onClick={() => setCreating(true)}>
        <Plus aria-hidden="true" /> Create instance
      </Button>
    ) : null;

  return (
    <PageContainer>
      <div className="mb-4 flex flex-wrap items-start justify-between gap-3">
        <div>
          <PageTitle>Airflow</PageTitle>
          <p className="mt-0.5 max-w-xl text-sm text-muted-foreground">
            Runs the pipelines of a workspace. A workspace without pipelines does not need one.
          </p>
        </div>
        {instances.length > 0 ? createButton : null}
      </div>

      {options && !options.configured ? (
        <Alert className="mb-4">
          <AlertTitle>Airflow is not set up on this installation</AlertTitle>
          <AlertDescription>
            <p>Set these Helm values, then upgrade the release:</p>
            <ul className="list-disc pl-5">
              {options.missing.map((m) => (
                <li key={m}>
                  <code className="break-all">{HELM_VALUE[m] ?? m}</code>
                </li>
              ))}
            </ul>
            <a className={ENTITY_LINK_CLASS} href={AIRFLOW_DOCS_URL} target="_blank" rel="noreferrer">
              How to set up Airflow
            </a>
          </AlertDescription>
        </Alert>
      ) : null}

      <ListStates
        isLoading={list.isLoading}
        isError={list.isError}
        error={list.error}
        errorText="Could not load the Airflow instances."
        onRetry={() => void list.refetch()}
        hasData={instances.length > 0}
        skeletonCols={6}
        empty={
          <EmptyState
            variant="dashed"
            icon={Wind}
            title="No Airflow instance yet"
            description="Create one for the first workspace that wants to run pipelines. It runs all the time."
            action={createButton}
          />
        }
      >
        <Table>
          <TableHeader>
            <TableRow>
              {["Name", "Workspace", "Used for", "Status", "Version", "Age"].map((h) => (
                <TableHead key={h} className={h === "Status" ? "hidden sm:table-cell" : undefined}>
                  {h}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {instances.map((i) => (
              <TableRow key={i.id}>
                <TableCell>
                  <Link className={ENTITY_LINK_CLASS} to={`/control-plane/airflow/${i.id}`}>
                    {i.name}
                  </Link>
                  {/* On a phone the Status column is hidden and the badge sits here. Both are in the DOM; CSS shows one per width, and what it hides is hidden from screen readers too. */}
                  <div className="mt-1 sm:hidden">
                    <StateBadge phase={i.phase} />
                  </div>
                </TableCell>
                <TableCell>{i.workspace_name}</TableCell>
                <TableCell className="whitespace-nowrap">{tierText(i.tier)}</TableCell>
                <TableCell className="hidden sm:table-cell">
                  <StateBadge phase={i.phase} />
                </TableCell>
                <TableCell className="text-muted-foreground">{i.version ?? "–"}</TableCell>
                <TableCell className="whitespace-nowrap text-muted-foreground" title={fullTimestamp(i.created_at)}>
                  {dayjs(i.created_at).fromNow(true)}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </ListStates>

      {creating && options ? <CreateInstanceDialog options={options} instances={instances} onClose={() => setCreating(false)} /> : null}
    </PageContainer>
  );
}
