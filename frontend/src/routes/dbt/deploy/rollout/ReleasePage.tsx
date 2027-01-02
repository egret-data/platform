import { useEffect, useMemo, useState } from "react";
import { useParams, useSearchParams } from "react-router-dom";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { PageContainer } from "@/components/layout/PageContainer";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  useDbtGetDeployment,
  useDbtGetProject,
  useDbtGetRelease,
  useDbtListDeployments,
  useDbtListEnvironments,
  useDbtListReleases,
} from "@/api/generated/dbt/dbt";
import type { DbtRollout, DbtRolloutEnvironment } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { errorText } from "@/lib/errorText";
import { dbtErrorKind, isFinalReadError } from "@/components/dbt/dbtErrors";
import { DeployReleaseDialog } from "@/routes/dbt/deploy/DeployReleaseDialog";
import { commitUrl, personName } from "@/routes/dbt/deploy/deployStatus";
import DeploymentCard from "./DeploymentCard";
import RolloutDags from "./RolloutDags";
import { useLiveRollout } from "./useLiveRollout";

/** The time, ticking once a second while something runs. */
function useNow(ticking: boolean) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!ticking) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [ticking]);
  return now;
}

const clockTime = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

/** One release: what it does in every environment. */
export default function ReleasePage() {
  const { workspace: ws = "", projectId = "", releaseId = "" } = useParams();
  const [search] = useSearchParams();
  const wanted = search.get("deployment");
  const can = useWorkspacePermission();
  const query = useLiveRollout(ws, projectId, releaseId);
  const release = useDbtGetRelease(ws, projectId, releaseId, { query: { retry: false } });
  const envQuery = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: can("dbt:environment:read") } });
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false } });
  const projectQuery = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const named = useDbtGetDeployment(ws, projectId, wanted ?? "", { query: { retry: false, enabled: !!wanted } });
  const [deployTo, setDeployTo] = useState<string | null>(null);

  const rollout: DbtRollout | undefined = query.data?.status === 200 ? query.data.data : undefined;
  const now = useNow(!!rollout?.environments.some((e) => e.deployment?.status === "deploying"));
  const envs = useMemo(() => (envQuery.data?.status === 200 ? envQuery.data.data : []), [envQuery.data]);
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const back = { to: `/pipelines/${ws}/deploy?project=${projectId}`, label: "Deploy" };
  const asked = named.data?.status === 200 ? named.data.data : undefined;
  // A new read of a page that never had data clears the error; keep the last one so the page does not flicker.
  const [lastError, setLastError] = useState<unknown>(null);
  if (query.error && query.error !== lastError) setLastError(query.error);

  if (query.isError && isForbidden(query.error)) {
    return <Forbidden reason={refusalReason(query.error, "You need the dbt:release:read permission to see deployments.")} />;
  }
  if (query.isLoading && query.errorUpdateCount === 0) {
    return (
      <PageContainer>
        <ListSkeleton cols={3} />
      </PageContainer>
    );
  }
  if (!rollout || isFinalReadError(query.error)) {
    const error = query.error ?? lastError;
    const gone = dbtErrorKind(error) === "not_found";
    return (
      <PageContainer>
        <DetailHeader back={back} title="Release" />
        <Alert variant="destructive">
          <AlertDescription>{gone ? "This release does not exist." : errorText(error, "Could not load the release.")}</AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const detail = release.data?.status === 200 ? release.data.data : undefined;
  const subject = (detail?.changelog?.find((c) => c.sha === detail.sha) ?? detail?.changelog?.[0])?.subject.split("\n")[0];
  const repoUrl = projectQuery.data?.status === 200 ? projectQuery.data.data.repo_url : null;
  const url = detail ? commitUrl(repoUrl, detail.sha) : null;
  const creator = rollout.release_created_by;
  const label = detail?.label ?? releases.find((r) => r.id === releaseId)?.label ?? releaseId.slice(0, 8);

  return (
    <PageContainer>
      <DetailHeader
        back={back}
        title={`Release ${label}`}
        description={
          detail ? (
            <span className="break-words">
              {subject ? <span>{subject} · </span> : null}
              commit{" "}
              {url ? (
                <a href={url} target="_blank" rel="noreferrer" aria-label={`Commit ${detail.sha.slice(0, 7)} (opens the Git host)`} className="font-mono underline-offset-2 hover:underline">
                  {detail.sha.slice(0, 7)}
                </a>
              ) : (
                <span className="font-mono">{detail.sha.slice(0, 7)}</span>
              )}{" "}
              · created{creator ? ` by ${personName(creator)}` : ""}, <RelativeTime iso={detail.created_at} />
            </span>
          ) : null
        }
      />
      {query.isError ? (
        <p role="status" className="text-sm text-muted-foreground">
          Could not update this release since {clockTime(query.dataUpdatedAt)}. Trying again.
        </p>
      ) : null}
      <div className={rollout.environments.length === 2 ? "grid items-start gap-4 lg:grid-cols-2" : "grid max-w-3xl gap-4"}>
        {rollout.environments.map((target) => (
          <EnvironmentCard
            key={target.environment_id}
            ws={ws}
            projectId={projectId}
            releaseId={releaseId}
            target={target}
            asked={asked?.environment_id === target.environment_id && asked.release_id === releaseId ? asked : undefined}
            envs={envs}
            releases={releases}
            repoUrl={repoUrl}
            now={now}
            onDeploy={() => setDeployTo(target.environment_id)}
          />
        ))}
      </div>
      <RolloutDags rollout={rollout} />
      {deployTo ? (
        <DeployReleaseDialog ws={ws} projectId={projectId} kind="promote" releases={releases} environments={envs} initialEnv={deployTo} initialRelease={releaseId} onClose={() => setDeployTo(null)} />
      ) : null}
    </PageContainer>
  );
}

type CardProps = Omit<Parameters<typeof DeploymentCard>[0], "deployment" | "newestHref"> & { asked: DbtRolloutEnvironment["deployment"] | undefined };

/** Picks the deployment a card shows: the one the address names, else this release's newest. */
function EnvironmentCard({ asked, ...props }: CardProps) {
  const { ws, projectId, target } = props;
  // Only a named deployment can be an old one, so only then is the newest of the environment asked for.
  const latest = useDbtListDeployments(ws, projectId, { environment: target.environment_id, limit: 1 }, { query: { retry: false, enabled: !!asked } });
  const newest = latest.data?.status === 200 ? latest.data.data.items[0] : undefined;
  // The rollout reads again and again; prefer its copy of the same deployment.
  const shown = asked && asked.id !== target.deployment?.id ? asked : target.deployment;
  const older = asked && newest && newest.id !== asked.id ? newest : undefined;
  const newestHref = older ? `/pipelines/${ws}/deploy/${projectId}/releases/${older.release_id}?deployment=${older.id}` : undefined;
  return <DeploymentCard {...props} deployment={shown ?? null} newestHref={newestHref} />;
}
