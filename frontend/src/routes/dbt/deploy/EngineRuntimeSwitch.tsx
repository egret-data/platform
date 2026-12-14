import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Switch } from "@/components/ui/switch";
import { getDbtListEnvironmentsQueryKey, useDbtUpdateEnvironment } from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";

export const ENGINE_RUNTIME_LABEL = "Run scheduled pipelines on the Workflows engine";

/** The plain-words explanation shown under the table. */
export const ENGINE_RUNTIME_EXPLAINER =
  "Run scheduled pipelines on the Workflows engine: off by default. When it is on, the schedule of a pipeline in that environment runs on the Workflows engine; a change takes effect within a few minutes. Run now, backfills and asset runs keep running the way they did.";

/**
 * The Workflows engine switch of one environment. Everyone who sees the environments sees the state;
 * changing it needs `dbt:environment:manage`, so without it the state is read-only text.
 */
export function EngineRuntimeSwitch({ ws, projectId, env, canChange }: { ws: string; projectId: string; env: DbtEnvironmentDto; canChange: boolean }) {
  const qc = useQueryClient();
  const update = useDbtUpdateEnvironment();
  const on = env.engine_runtime ?? false;

  async function change(next: boolean) {
    try {
      await update.mutateAsync({ workspace: ws, id: projectId, env: env.id, data: { engine_runtime: next } });
      await qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) });
      toast.success(next ? `Saved. Scheduled pipelines of ${env.name} will run on the Workflows engine within a few minutes.` : `Saved. Scheduled pipelines of ${env.name} will stop running on the Workflows engine within a few minutes.`);
    } catch (err) {
      toast.error(dbtErrorMessage(err, "Could not change the Workflows engine setting."));
    }
  }

  return (
    <div className="flex max-w-[13rem] items-start gap-2 text-xs text-muted-foreground" data-testid={`engine-runtime-${env.name}`} data-state={on ? "on" : "off"}>
      {canChange ? (
        <Switch className="shrink-0" checked={on} disabled={update.isPending} onCheckedChange={(v) => void change(v)} aria-label={`${ENGINE_RUNTIME_LABEL} in ${env.name}`} />
      ) : null}
      <span className="whitespace-normal">{canChange ? ENGINE_RUNTIME_LABEL : on ? "Scheduled pipelines run on the Workflows engine" : "Scheduled pipelines do not run on the Workflows engine"}</span>
    </div>
  );
}
