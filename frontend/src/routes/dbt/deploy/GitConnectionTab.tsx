import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Copy, KeyRound } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge } from "@/components/ui/status-badge";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtGetGitHostQueryKey,
  useDbtGetGitHost,
  useDbtListGitSecrets,
  useDbtPutGitHost,
  useDbtRotateWebhookSecret,
} from "@/api/generated/dbt/dbt";
import type { DbtWebhookSecretDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";

const PUBLISH_LABEL: Record<string, string> = { ok: "Posting CI results", failing: "Could not post CI results", unknown: "Not tried yet" };

/**
 * Git connection of a project: which workspace secret holds the host token, the webhook the host
 * must call, its secret (shown once, right after it is made) and the last delivery. `dbt:manage` changes it.
 */
export function GitConnectionTab({ ws, projectId }: { ws: string; projectId: string }) {
  const can = useWorkspacePermission();
  const canManage = can("dbt:manage");
  const qc = useQueryClient();
  const host = useDbtGetGitHost(ws, projectId, { query: { retry: false } });
  const secrets = useDbtListGitSecrets(ws, { query: { retry: false, enabled: canManage } });
  const put = useDbtPutGitHost();
  const rotate = useDbtRotateWebhookSecret();
  const [picked, setPicked] = useState<string | null>(null);
  const [revealed, setRevealed] = useState<DbtWebhookSecretDto | null>(null);
  const [error, setError] = useState<string | null>(null);

  const dto = host.data?.status === 200 ? host.data.data : null;
  const notConnected = dbtErrorKind(host.error) === "git_host_not_connected";
  const secretList = secrets.data?.status === 200 ? secrets.data.data : [];
  const tokenSecret = picked ?? dto?.token_secret_id ?? "";
  const key = getDbtGetGitHostQueryKey(ws, projectId);
  // Where the server's sentence asks to connect again (no pull requests yet), the secret in use may be saved again.
  const sameSecret = tokenSecret === dto?.token_secret_id;
  const again = Boolean(dto?.problem?.includes("Connect the Git host again")) && sameSecret;

  async function save() {
    setError(null);
    try {
      await put.mutateAsync({ workspace: ws, id: projectId, data: { kind: "github", token_secret_id: tokenSecret } });
      await qc.invalidateQueries({ queryKey: key });
      setPicked(null);
      toast.success("Git connection saved");
    } catch (e) {
      setError(dbtErrorMessage(e, "Could not save the Git connection."));
    }
  }

  async function makeSecret() {
    setError(null);
    try {
      const r = await rotate.mutateAsync({ workspace: ws, id: projectId });
      if (r.status !== 200) throw new Error("Unexpected answer from the server.");
      setRevealed(r.data);
      await qc.invalidateQueries({ queryKey: key });
    } catch (e) {
      setError(dbtErrorMessage(e, "Could not create a webhook secret."));
    }
  }

  const copy = (text: string, what: string) => navigator.clipboard?.writeText(text).then(() => toast.success(`${what} copied`), () => toast.error("Could not copy"));

  return (
    <ListStates
      isLoading={host.isLoading}
      isError={host.isError && !notConnected}
      error={host.error}
      errorText="Could not load the Git connection."
      hasData={true}
      skeletonCols={3}
      empty={<EmptyState icon={KeyRound} title="Not connected" description="" />}
    >
      <div className="max-w-2xl space-y-8" data-testid="git-connection">
        {dto?.problem ? (
          <Alert variant="destructive" data-testid="git-problem">
            <AlertTitle>Egret writes nothing from this repository</AlertTitle>
            <AlertDescription className="space-y-2">
              <p>{dto.problem}</p>
              <p>
                Until this is solved, webhooks are answered ignored, the regular sync leaves the pull requests as they are and commit statuses are not sent. Creating, editing, closing, reopening or merging pull requests, creating a branch from an issue, Push in Studio and reloading the policy are refused. This warning goes away when the original repository answers under this name again.
              </p>
            </AlertDescription>
          </Alert>
        ) : null}
        <p className="text-sm text-muted-foreground">
          Egret opens pull requests and reads their state with a token stored as a workspace secret, and learns about new commits from a webhook.
        </p>
        {error ? (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        ) : null}

        <section aria-labelledby="git-token" className="space-y-3">
          <h2 id="git-token" className="text-base font-semibold">
            Token
          </h2>
          {!canManage && !dto ? (
            <p className="text-sm text-muted-foreground">This project is not connected to a Git host. You need the dbt:manage permission to connect it.</p>
          ) : canManage ? (
            <div className="space-y-2">
              <Label htmlFor="git-secret">Secret that holds the token</Label>
              <div className="flex flex-wrap items-center gap-3">
                <Select value={tokenSecret} onValueChange={(v) => v && setPicked(v)}>
                  <SelectTrigger id="git-secret" className="w-72">
                    <SelectValue placeholder="Choose a secret" />
                  </SelectTrigger>
                  <SelectContent>
                    {secretList.map((s) => (
                      <SelectItem key={s.id} value={s.id}>
                        {s.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <Button size="sm" disabled={put.isPending || tokenSecret === "" || (sameSecret && !again)} onClick={() => void save()}>
                  {again ? "Connect again" : dto ? "Save" : "Connect"}
                </Button>
              </div>
              {dto && tokenSecret !== "" && sameSecret && !again ? <p className="text-xs text-muted-foreground">This is the secret in use. Pick another one to change the token.</p> : null}
              {secretList.length === 0 && !secrets.isLoading ? <p className="text-sm text-muted-foreground">The workspace has no secret yet. Create one in Workspace settings, then pick it here.</p> : null}
            </div>
          ) : (
            <p className="text-sm">
              Secret: <span className="font-mono text-xs">{secretList.find((s) => s.id === dto?.token_secret_id)?.name ?? "hidden"}</span>
            </p>
          )}
        </section>

        {dto ? (
          <>
            <section aria-labelledby="git-status" className="space-y-3">
              <h2 id="git-status" className="text-base font-semibold">
                Status
              </h2>
              <dl className="grid grid-cols-[10rem_1fr] gap-x-4 gap-y-2 text-sm">
                <dt className="text-muted-foreground">Repository</dt>
                <dd className="font-mono text-xs">{dto.repo}</dd>
                <dt className="text-muted-foreground">Token</dt>
                <dd>
                  {dto.token_check ? (
                    <span className="inline-flex flex-wrap items-center gap-2">
                      <StatusBadge tone={dto.token_check.ok ? "success" : "destructive"}>{dto.token_check.ok ? "Works" : "Is refused"}</StatusBadge>
                      <span className="text-muted-foreground">
                        checked <RelativeTime iso={dto.token_check.checked_at} />
                      </span>
                    </span>
                  ) : (
                    <span className="text-muted-foreground">Not checked yet</span>
                  )}
                </dd>
                <dt className="text-muted-foreground">CI results</dt>
                <dd>
                  <StatusBadge tone={dto.status_publish === "ok" ? "success" : dto.status_publish === "failing" ? "destructive" : "neutral"}>{PUBLISH_LABEL[dto.status_publish] ?? dto.status_publish}</StatusBadge>
                </dd>
                <dt className="text-muted-foreground">Last webhook</dt>
                <dd data-testid="git-last-delivery">
                  {dto.webhook.last_delivery_at ? (
                    <>
                      <RelativeTime iso={dto.webhook.last_delivery_at} />
                      {dto.webhook.last_delivery_status ? <span className="text-muted-foreground"> · {dto.webhook.last_delivery_status}</span> : null}
                    </>
                  ) : (
                    <span className="text-muted-foreground">Nothing received yet</span>
                  )}
                </dd>
              </dl>
            </section>

            <section aria-labelledby="git-webhook" className="space-y-3">
              <h2 id="git-webhook" className="text-base font-semibold">
                Webhook
              </h2>
              <p className="text-sm text-muted-foreground">In the repository's settings on the Git host, add a webhook with this URL, content type JSON, and the events Pull requests and Pushes.</p>
              <div className="flex items-center gap-2">
                <code className="min-w-0 flex-1 break-all rounded-md border bg-muted/40 px-3 py-2 font-mono text-xs" data-testid="git-webhook-url">
                  {revealed?.webhook_url ?? dto.webhook.url}
                </code>
                <Button variant="outline" size="icon" aria-label="Copy webhook URL" onClick={() => void copy(revealed?.webhook_url ?? dto.webhook.url, "Webhook URL")}>
                  <Copy className="h-4 w-4" />
                </Button>
              </div>
              {revealed ? (
                <Alert data-testid="git-secret-once">
                  <AlertDescription className="space-y-2">
                    <p className="font-medium">Copy the secret now. It is shown only once and cannot be read again.</p>
                    <div className="flex items-center gap-2">
                      <code className="min-w-0 flex-1 break-all rounded-md border bg-background px-3 py-2 font-mono text-xs" data-testid="git-webhook-secret">
                        {revealed.secret}
                      </code>
                      <Button variant="outline" size="icon" aria-label="Copy webhook secret" onClick={() => void copy(revealed.secret, "Secret")}>
                        <Copy className="h-4 w-4" />
                      </Button>
                    </div>
                    <Button variant="ghost" size="sm" onClick={() => setRevealed(null)}>
                      I have copied it
                    </Button>
                  </AlertDescription>
                </Alert>
              ) : null}
              {canManage && !revealed ? (
                <div className="space-y-1">
                  <Button variant="outline" size="sm" disabled={rotate.isPending} onClick={() => void makeSecret()}>
                    {dto.webhook.configured ? "Rotate webhook secret" : "Create webhook secret"}
                  </Button>
                  {dto.webhook.configured ? <p className="text-xs text-muted-foreground">The old secret keeps working for 10 minutes, so you can update the host without missing a delivery.</p> : null}
                </div>
              ) : null}
            </section>
          </>
        ) : (
          <p className="text-sm text-muted-foreground" data-testid="git-not-connected">
            Not connected yet. Choose the secret that holds the token, then set up the webhook.
          </p>
        )}
      </div>
    </ListStates>
  );
}
