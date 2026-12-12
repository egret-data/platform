import { useEffect, useRef, type ReactNode } from "react";
import { Check, Loader2, TriangleAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Forbidden } from "@/routes/Forbidden";
import { Link } from "react-router-dom";
import { dbtErrorKind, dbtErrorMessage, isDbtNotConfigured, SESSION_FAILURES, SESSION_TLS_FAILED_MESSAGE, sessionFailure } from "../dbtErrors";
import type { SessionPhase } from "./session";

const STEPS = [
  { state: "starting", label: "Starting the workspace" },
  { state: "provisioning", label: "Cloning the repository and preparing your personal schema" },
  { state: "ready", label: "Ready" },
] as const;

/** Renders the Studio once the session is `ready`, a wait or recovery screen otherwise. */
export function SessionGate({
  phase,
  onStart,
  starting,
  startError,
  canManage = false,
  children,
}: {
  phase: SessionPhase;
  onStart: () => void;
  starting: boolean;
  startError: unknown;
  /** Holds `dbt:manage`: the failure screen can then link to the project settings. */
  canManage?: boolean;
  children: (session: Extract<SessionPhase, { kind: "session" }>["session"]) => ReactNode;
}) {
  if (phase.kind === "forbidden") {
    return <Forbidden reason="You need the dbt:develop permission to open the Studio." />;
  }
  if (phase.kind === "unavailable") {
    return (
      <Screen icon={<TriangleAlert className="h-6 w-6 text-destructive" />} title="Could not reach the Studio">
        <p>{dbtErrorMessage(phase.error, "The session could not be read.")}</p>
      </Screen>
    );
  }
  if (phase.kind === "loading" || phase.kind === "none") {
    // A start that was refused ends the wait: no spinner, the reason, and a button only where trying again can help.
    if (startError) {
      return (
        <Screen icon={<TriangleAlert className="h-6 w-6 text-destructive" />} title="The Studio could not be opened" testId="dbt-session-start-failed" alert>
          <p className="text-destructive">{dbtErrorMessage(startError, "The session could not be started.")}</p>
          {!canRetryStart(startError) ? null : (
            <Button onClick={onStart} disabled={starting}>
              {dbtErrorKind(startError) === "session_tls_failed" ? "Reopen session" : "Try again"}
            </Button>
          )}
        </Screen>
      );
    }
    return (
      <Screen icon={<Loader2 className="h-6 w-6 animate-spin" />} title="Opening the Studio" testId="dbt-session-wait">
        <p>{phase.kind === "none" ? "Requesting a session…" : "Checking your session…"}</p>
      </Screen>
    );
  }
  const s = phase.session;
  if (s.state === "ready") return <>{children(s)}</>;

  if (s.state === "failed") {
    const tls = dbtErrorKind(startError) === "session_tls_failed" || /^session_tls_failed\b/.test(s.error ?? "");
    const known = sessionFailure(s.error);
    const info = known ? SESSION_FAILURES[known.code] : null;
    return (
      <Screen icon={<TriangleAlert className="h-6 w-6 text-destructive" />} title={info?.title ?? "The session failed to start"} testId="dbt-session-failed">
        {info ? (
          <>
            <p className="text-destructive" data-testid="dbt-session-failed-what">{info.what}</p>
            <p>{info.fix}</p>
            {known?.detail ? <p className="font-mono text-xs">{known.detail}</p> : null}
            {known ? (
              canManage ? (
                <Button asChild variant="outline">
                  <Link to="../settings" relative="path">Open project settings</Link>
                </Button>
              ) : (
                <p>You need the dbt:manage permission to change the {info.setting}: ask someone who has it.</p>
              )
            ) : null}
          </>
        ) : (
          <>
            <p className="text-destructive">{tls && !startError ? SESSION_TLS_FAILED_MESSAGE : "The server could not start your session."}</p>
            {tls ? null : s.error?.trim() ? (
              <pre
                data-testid="dbt-session-failed-detail"
                className="max-h-48 w-full max-w-xl overflow-auto whitespace-pre-wrap break-words rounded-md border bg-muted p-3 text-left font-mono text-xs"
              >
                {s.error.trim()}
              </pre>
            ) : (
              <p data-testid="dbt-session-failed-detail">No reason was reported.</p>
            )}
          </>
        )}
        {startError ? <p className="text-destructive">{dbtErrorMessage(startError, "The session could not be started.")}</p> : null}
        {isDbtNotConfigured(startError) ? null : (
          <Button onClick={onStart} disabled={starting}>
            {tls ? "Reopen session" : "Try again"}
          </Button>
        )}
      </Screen>
    );
  }
  if (s.state === "stopped") {
    return (
      <Screen icon={<TriangleAlert className="h-6 w-6 text-muted-foreground" />} title="Your session is stopped" testId="dbt-session-stopped">
        <p>Unsaved edits in this browser are kept. Start a session to continue.</p>
        <Button onClick={onStart} disabled={starting}>
          Start session
        </Button>
      </Screen>
    );
  }
  if (s.state === "stopping") {
    return (
      <Screen icon={<Loader2 className="h-6 w-6 animate-spin" />} title="Stopping the session" testId="dbt-session-wait">
        <p>You can start it again once it has stopped.</p>
      </Screen>
    );
  }

  const at = STEPS.findIndex((x) => x.state === s.state);
  return (
    <Screen icon={<Loader2 className="h-6 w-6 animate-spin" />} title="Getting your session ready" testId="dbt-session-wait">
      <ol className="space-y-2 text-left" aria-label="Session progress">
        {STEPS.map((step, i) => (
          <li key={step.state} className="flex items-center gap-2" aria-current={i === at ? "step" : undefined}>
            {i < at ? (
              <Check className="h-4 w-4 text-success" />
            ) : i === at ? (
              <Loader2 className="h-4 w-4 animate-spin" />
            ) : (
              <span className="h-4 w-4 rounded-full border" />
            )}
            <span className={i > at ? "text-muted-foreground" : ""}>{step.label}</span>
          </li>
        ))}
      </ol>
    </Screen>
  );
}

/** A refused start can be tried again unless the server said it never will work (not set up, no right, not found). */
function canRetryStart(error: unknown): boolean {
  if (isDbtNotConfigured(error)) return false;
  const kind = dbtErrorKind(error);
  return kind !== "forbidden" && kind !== "not_found" && kind !== "feature_disabled" && kind !== "not_implemented";
}

function Screen({ icon, title, testId, alert, children }: { icon: ReactNode; title: string; testId?: string; alert?: boolean; children: ReactNode }) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (alert) heading.current?.focus();
  }, [alert]);
  return (
    <div data-testid={testId} role={alert ? "alert" : "status"} className="mx-auto flex h-full max-w-md flex-col items-center justify-center gap-3 p-8 text-center text-sm">
      {icon}
      <h1 ref={heading} tabIndex={alert ? -1 : undefined} className="text-lg font-semibold outline-none">{title}</h1>
      <div className="flex flex-col items-center gap-3 text-muted-foreground">{children}</div>
    </div>
  );
}
