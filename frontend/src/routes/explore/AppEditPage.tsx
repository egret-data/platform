import { useEffect, useRef, useState } from "react";
import { History, Info, Loader2, RefreshCw, Rocket, X } from "lucide-react";
import { useParams } from "react-router-dom";
import { toast } from "sonner";

import { requestAppTicket, useApp, usePublishApp } from "@/api/apps";
import VersionsDialog from "@/components/apps/VersionsDialog";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeFailure } from "@/lib/apps/failures";
import { errorText } from "@/lib/errorText";
import { PageTitle } from "@/components/layout/PageTitle";
import { BackLink } from "@/components/layout/DetailHeader";

/**
 * The editor for one app: egret's header over an iframe that shows marimo from the APPS origin.
 *
 * The iframe is a different origin from egret on purpose (spec §6.1): an app's author controls the
 * JavaScript that runs in it, so it must not share egret's origin, its cookies or its storage. The
 * `sandbox` keeps `allow-same-origin` — which is relative to the apps origin, not egret's — because
 * marimo needs its own cookies and storage, and leaves out `allow-top-navigation` so the page
 * cannot navigate egret away.
 *
 * The URL is a one-time ticket that lives for seconds: it is requested once per load, written to
 * the iframe once, and never cached. "Reload editor" asks for a new one.
 */
/** The `code` of the 409 the server answers when the draft is still the new-app starter. */
const STARTER_DRAFT_CODE = "starter_draft";

/** How long after the iframe's `load` marimo may still be starting its kernel (KI-156). */
const RUNTIME_CONNECT_MS = 30_000;

const AUTHORING_DOCS_URL = "https://egret-data.github.io/docs/platform/explore/apps/authoring";

const SANDBOX = "allow-scripts allow-same-origin allow-forms allow-downloads";

type Load =
  | { state: "ticketing" }
  | { state: "ready"; url: string }
  | { state: "failed"; title: string; message: string };

export default function AppEditPage() {
  const { workspace, id } = useParams();
  const ws = workspace ?? "";
  const appId = id ?? "";
  const { data: app, refetch: refetchApp } = useApp(ws, appId, { refetchMs: 5000 });
  const publish = usePublishApp(ws, appId);

  const [attempt, setAttempt] = useState(0);
  const [load, setLoad] = useState<Load>({ state: "ticketing" });
  const [frameLoaded, setFrameLoaded] = useState(false);
  const [versionsOpen, setVersionsOpen] = useState(false);
  // The iframe is another origin, so egret cannot see marimo's kernel state: `load` only means the
  // page arrived. After it, the editor may still show "Not connected to a runtime" for ~30 s, so a
  // strip says so for that long instead of the overlay pretending the editor is ready (KI-156).
  const [connecting, setConnecting] = useState(false);
  const [noticeDismissed, setNoticeDismissed] = useState(false);
  // One ticket per (app, attempt). React runs this effect twice in development (mount, cleanup,
  // mount), and a ticket is spent by its first use, so the second run must not ask again — but it
  // also must not be the one that throws the first run's answer away. So the answer is accepted
  // while its key is still the CURRENT one (`requested`), not while "this run of the effect" is.
  const requested = useRef<string | null>(null);

  useEffect(() => {
    const key = `${ws}/${appId}/${attempt}`;
    if (requested.current === key) return;
    requested.current = key;
    setLoad({ state: "ticketing" });
    setFrameLoaded(false);
    setConnecting(false);
    requestAppTicket(ws, appId, "edit")
      .then((url) => {
        if (requested.current === key) setLoad({ state: "ready", url });
      })
      .catch((e) => {
        if (requested.current === key) setLoad({ state: "failed", ...describeFailure(e) });
      });
  }, [ws, appId, attempt]);

  useEffect(() => {
    if (!connecting) return;
    const t = setTimeout(() => setConnecting(false), RUNTIME_CONNECT_MS);
    return () => clearTimeout(t);
  }, [connecting]);

  async function doPublish() {
    try {
      // Re-read the revision first. The label beside the button is up to 5 s old, and a
      // Ctrl+S in the editor lands on the server without telling this page (the editor is
      // another origin), so publishing the shown revision 409'd right after a save (KI-177).
      // The fresh revision is what the author just saved; it is still sent as
      // `expected_revision`, so a save that lands between this read and the publish is a
      // conflict rather than a silently different version.
      const fresh = await refetchApp();
      const revision = fresh.data?.draft_revision ?? app?.draft_revision;
      const v = await publish.mutateAsync({ expectedRevision: revision });
      toast.success(`Published version ${v.version_no} from draft revision ${v.from_revision ?? revision}`);
    } catch (e) {
      const err = e as { status?: number; code?: string };
      toast.error(
        err.code === STARTER_DRAFT_CODE
          ? "Nothing to publish yet: the draft is still the new-app starter. Change it, save (Ctrl/⌘+S), then publish."
          : err.status === 409
            ? "The draft changed while you were publishing. Save in the editor, then publish again."
            : errorText(e, "Publishing failed. Try again."),
      );
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b px-4 py-2">
        {/* A tool header (FE-PAGE-7): the back link and the compact title. */}
        <BackLink to={`/explore/${ws}/apps`}>Apps</BackLink>
        <PageTitle size="compact" className="min-w-0 truncate">{app?.name ?? "App"}</PageTitle>
        {app &&
          (app.latest_version_no == null ? (
            <Badge variant="outline">Draft only</Badge>
          ) : (
            <Badge variant="secondary">Published v{app.latest_version_no}</Badge>
          ))}
        {app && <span className="text-xs text-muted-foreground">Draft revision {app.draft_revision}</span>}
        <div className="flex w-full flex-wrap items-center gap-2 lg:ml-auto lg:w-auto">
          <span className="hidden text-xs text-muted-foreground md:inline">
            Save in the editor (Ctrl/⌘+S) before publishing.
          </span>
          <Button size="sm" variant="outline" onClick={() => setVersionsOpen(true)}>
            <History className="h-4 w-4" />
            Versions
          </Button>
          <Button size="sm" variant="outline" onClick={() => setAttempt((n) => n + 1)}>
            <RefreshCw className="h-4 w-4" />
            Reload editor
          </Button>
          <Button size="sm" onClick={doPublish} disabled={!app || publish.isPending}>
            {publish.isPending ? <Loader2 className="h-4 w-4 animate-spin" /> : <Rocket className="h-4 w-4" />}
            {app ? `Publish draft rev ${app.draft_revision}` : "Publish"}
          </Button>
        </div>
      </div>

      {load.state !== "failed" && !noticeDismissed && (
        <div role="note" className="flex items-start gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
          <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span>
            This editor has no autocomplete or hover help, and its package manager and data-source panel are not
            available. Egret blocks those marimo features on purpose, so the browser console may show blocked requests.{" "}
            <a
              href={AUTHORING_DOCS_URL}
              target="_blank"
              rel="noopener noreferrer"
              className="underline underline-offset-2"
            >
              Authoring docs
            </a>
          </span>
          <button
            type="button"
            aria-label="Dismiss notice"
            className="ml-auto shrink-0 rounded p-0.5 hover:bg-muted"
            onClick={() => setNoticeDismissed(true)}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      <div className="relative min-h-0 flex-1">
        {load.state === "failed" && (
          <div className="p-4">
            <Alert variant="destructive">
              <AlertTitle>{load.title}</AlertTitle>
              <AlertDescription>{load.message}</AlertDescription>
            </Alert>
          </div>
        )}
        {load.state === "ready" && (
          <iframe
            // A new key per attempt makes "Reload editor" a fresh iframe rather than a navigation
            // of the old one (whose ticket is already spent).
            key={`${appId}-${attempt}`}
            title={`${app?.name ?? "App"} editor`}
            src={load.url}
            sandbox={SANDBOX}
            // The ticket is in the URL; the apps origin should never see egret's address as a Referer.
            referrerPolicy="no-referrer"
            allow="clipboard-write"
            className="h-full w-full border-0"
            onLoad={() => {
              setFrameLoaded(true);
              setConnecting(true);
            }}
          />
        )}
        {load.state !== "failed" && !frameLoaded && (
          <div
            role="status"
            className="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-background text-sm text-muted-foreground"
          >
            <Loader2 className="h-5 w-5 animate-spin" />
            Starting your editor…
            <span className="text-xs">The first open after a while can take up to a minute.</span>
          </div>
        )}
        {load.state === "ready" && frameLoaded && connecting && (
          <div
            role="status"
            className="pointer-events-none absolute inset-x-0 top-0 z-10 flex items-center justify-center gap-2 border-b bg-background/95 px-4 py-1.5 text-xs text-muted-foreground"
          >
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            Connecting to the runtime… The first connect can take about 30 s; until then the editor may say
            “Not connected to a runtime”.
          </div>
        )}
      </div>
      <VersionsDialog ws={ws} appId={appId} open={versionsOpen} onOpenChange={setVersionsOpen} />
    </div>
  );
}
