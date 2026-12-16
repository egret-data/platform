import { useCallback, useState } from "react";
import { useParams } from "react-router-dom";
import { useDbtGetProject } from "@/api/generated/dbt/dbt";
import { useDatabases } from "@/api/databases";
import { SessionGate } from "@/components/dbt/studio/SessionGate";
import { StudioShell } from "@/components/dbt/studio/StudioShell";
import { useMe, useMyWorkspaces } from "@/api/hooks";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden } from "@/routes/Forbidden";
import { useStudioSession } from "@/components/dbt/studio/session";
import { StatePage } from "@/components/layout/StatePage";
import { dbtErrorMessage, PERSONAL_SCHEMA_UNSUPPORTED_TEXT } from "@/components/dbt/dbtErrors";
import { supportsPersonalSchema } from "@/components/dbt/engineSupport";

/** The dbt Studio: waits for the session, then shows the IDE. Fills the page below the header. */
export default function StudioPage() {
  const can = useWorkspacePermission();
  // Until /me/workspaces has answered, "unknown" counts as allowed: wait for it
  // rather than start a session request the server may refuse.
  const known = useMyWorkspaces(true).data !== undefined;
  // Buffers and command history are stored per user id: wait for it, so nothing
  // is read from or written to the "anonymous" bucket while /auth/me is in flight.
  const meKnown = useMe().data !== undefined;
  if (!known || !meKnown) return <ListSkeleton rows={6} cols={3} />;
  // Every session route needs `dbt:develop`: a `dbt:read` user who types the URL
  // gets the refusal at once, without a session request the server would refuse.
  if (!can("dbt:develop")) return <Forbidden reason="You need the dbt:develop permission to open the Studio." />;
  return <StudioPageBody />;
}

function StudioPageBody() {
  const can = useWorkspacePermission();
  const { workspace: ws = "", projectId = "" } = useParams();
  const projectQ = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const databases = useDatabases(ws);
  const project = projectQ.data?.status === 200 ? projectQ.data.data : null;
  const engineName = (databases.data ?? []).find((d) => d.id === project?.engine_database_id)?.name ?? null;
  const studioSupported = supportsPersonalSchema(project?.capabilities);
  const session = useStudioSession(ws, projectId, { enabled: !projectQ.isLoading && studioSupported });
  const [restarting, setRestarting] = useState(false);

  const restart = useCallback(async () => {
    setRestarting(true);
    try {
      await session.stopSession();
      await session.startSession();
    } catch {
      /* the gate shows the resulting state */
    } finally {
      setRestarting(false);
    }
  }, [session]);

  if (projectQ.isLoading) return <ListSkeleton rows={6} cols={3} />;
  if (projectQ.isError || !project) {
    return (
      <StatePage title="Could not load this project" link={{ to: `/explore/${ws}/dbt/${projectId}`, label: "Back to project" }}>
        <p>{dbtErrorMessage(projectQ.error, "Could not load this project.")}</p>
      </StatePage>
    );
  }
  if (!studioSupported) {
    return (
      <StatePage title="Studio is not available for this project" link={{ to: `/explore/${ws}/dbt/${projectId}`, label: "Back to project" }}>
        <p>{PERSONAL_SCHEMA_UNSUPPORTED_TEXT}</p>
        <p>CI, preview and data diff are still available.</p>
      </StatePage>
    );
  }

  return (
    // From `sm` up AppShell's <main> has p-6: this cancels it and takes the viewport below the
    // top bar. Below `sm` <main> is p-0 (nothing to cancel), so a negative margin would push the
    // page off-screen: it just fills the height.
    <div className="h-full min-h-[32rem] p-2 sm:-m-6 sm:h-[calc(100%+3rem)]">
      <SessionGate phase={session.phase} onStart={() => void session.startSession().catch(() => undefined)} starting={session.starting} startError={session.startError} canManage={can("dbt:manage")}>
        {(s) => (
          <StudioShell
            ws={ws}
            projectId={projectId}
            session={s}
            project={project}
            engineName={engineName}
            onRestart={() => void restart()}
            restarting={restarting || session.stopping}
          />
        )}
      </SessionGate>
    </div>
  );
}
