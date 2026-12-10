import { useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import { useDbtListEnvironments } from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useProjectScope } from "@/routes/dbt/deploy/useProjectScope";

/**
 * The project and the environment a Health or Catalog screen looks at. Both live in the URL (`?project=`, `?env=`)
 * so a link keeps them. Without `?env=` the production environment is used, then the first one. A reader without
 * the permission to list environments gets `env` undefined: the server then answers for production (the contract's
 * default), so the screen still works, only the picker is missing.
 */
export function useEnvScope(ws: string) {
  const scope = useProjectScope(ws);
  const [params, setParams] = useSearchParams();
  const envs = useDbtListEnvironments(ws, scope.project?.id ?? "", { query: { retry: false, enabled: !!scope.project } });
  const environments = useMemo<DbtEnvironmentDto[]>(() => (envs.data?.status === 200 ? envs.data.data : []), [envs.data]);
  const wanted = params.get("env");
  const env = environments.find((e) => e.id === wanted) ?? environments.find((e) => e.deployment_type === "production") ?? environments[0];
  const setEnv = (id: string) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        next.set("env", id);
        return next;
      },
      { replace: true },
    );
  return { ...scope, environments, env, setEnv, envLoading: envs.isLoading, envsUnavailable: envs.isError };
}

export function EnvPicker({ environments, value, onChange }: { environments: readonly DbtEnvironmentDto[]; value: string | undefined; onChange: (id: string) => void }) {
  if (environments.length === 0) return null;
  return (
    <div className="flex items-center gap-2">
      <Label htmlFor="dbt-env" className="text-sm text-muted-foreground">
        Environment
      </Label>
      <Select value={value} onValueChange={(v) => v && onChange(v)}>
        <SelectTrigger id="dbt-env" className="w-40">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {environments.map((e) => (
            <SelectItem key={e.id} value={e.id}>
              {e.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}
