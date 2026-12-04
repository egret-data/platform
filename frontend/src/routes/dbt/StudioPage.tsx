import { useCallback, useState } from "react";
import { useParams } from "react-router-dom";
import { useDbtGetProject } from "@/api/generated/dbt/dbt";
import { useDatabases } from "@/api/databases";
import { SessionGate } from "@/components/dbt/studio/SessionGate";
import { StudioShell } from "@/components/dbt/studio/StudioShell";
import { useStudioSession } from "@/components/dbt/studio/session";

/** The dbt Studio: waits for the session, then shows the IDE. Fills the page below the header. */
export default function StudioPage() {
  const { workspace: ws = "", projectId = "" } = useParams();
  const session = useStudioSession(ws, projectId);
  const projectQ = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const databases = useDatabases(ws);
  const project = projectQ.data?.status === 200 ? projectQ.data.data : null;
  const engineName = (databases.data ?? []).find((d) => d.id === project?.engine_database_id)?.name ?? null;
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

  return (
    // AppShell's <main> has p-6: this cancels it and takes the viewport below the top bar.
    <div className="-m-6 h-[calc(100%+3rem)] min-h-[32rem] p-2">
      <SessionGate phase={session.phase} onStart={() => void session.startSession().catch(() => undefined)} starting={session.starting} startError={session.startError}>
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
