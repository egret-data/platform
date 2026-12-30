import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Switch } from "@/components/ui/switch";
import { getDbtListEnvironmentsQueryKey, useDbtSetWap } from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";

/** What the state of an environment's safe publish reads as. */
export function wapLabel(wap: DbtEnvironmentDto["wap"] | undefined): string {
  if (!wap?.enabled) return "Off";
  return wap.adopted ? "On" : "On, not adopted yet";
}

/** The plain-words explanation shown under the table. */
export const WAP_EXPLAINER =
  "Safe publish (write–audit–publish): a new release is built into its own schema first, the build's tests run as an audit, and only then do the published views switch to it. Readers never see half-built data, and a failed audit leaves the current release in place.";

/** A table cell keeps text on one line; a note wraps, or it runs under the pinned actions (#1350). */
const NOTE = "min-w-40 max-w-64 whitespace-normal text-xs text-muted-foreground";

/**
 * The Safe publish switch of one environment. The state is visible to everyone who sees the
 * environments; changing it needs `dbt:policy:manage`, so without it there is no switch at all.
 */
export function WapSwitch({
  ws,
  projectId,
  env,
  canChange,
  disabledReason,
}: {
  ws: string;
  projectId: string;
  env: DbtEnvironmentDto;
  canChange: boolean;
  disabledReason?: string;
}) {
  const qc = useQueryClient();
  const set = useDbtSetWap();
  const enabled = env.wap?.enabled ?? false;
  const reasonId = `wap-unavailable-${env.id}`;

  async function change(next: boolean) {
    try {
      const res = await set.mutateAsync({ workspace: ws, id: projectId, env: env.id, data: { enabled: next } });
      await qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) });
      const stopped = next && res.status === 200 ? (res.data.wap_stopped_jobs ?? []) : [];
      if (!next) toast.success(`Safe publish is off for ${env.name}`);
      else if (stopped.length > 0)
        toast.success(
          `Safe publish is on for ${env.name}: ${stopped.length} job${stopped.length === 1 ? "" : "s"} that build models are stopped. Run the current release again or schedule it instead.`,
        );
      else toast.success(`Safe publish is on for ${env.name}`);
    } catch (err) {
      toast.error(dbtErrorMessage(err, "Could not change safe publish."));
    }
  }

  return (
    <div className="flex flex-col items-start gap-1">
      <div className="flex items-center gap-2">
        {canChange ? (
          <Switch
            checked={enabled}
            disabled={set.isPending || !!disabledReason}
            onCheckedChange={(v) => void change(v)}
            aria-label={`Safe publish (write–audit–publish) for ${env.name}`}
            aria-describedby={disabledReason ? reasonId : undefined}
          />
        ) : null}
        <Badge variant={enabled ? "default" : "secondary"} data-testid={`wap-state-${env.name}`}>
          {wapLabel(env.wap)}
        </Badge>
      </div>
      {disabledReason ? (
        <span id={reasonId} className={NOTE} data-testid={`wap-unavailable-${env.name}`}>
          {disabledReason}
        </span>
      ) : null}
      {enabled && !env.wap.adopted ? <span className={NOTE}>The first deployment moves the existing tables.</span> : null}
    </div>
  );
}
