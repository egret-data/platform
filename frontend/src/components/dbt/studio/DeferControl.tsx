import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { GitCompareArrows } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { getDbtGetSessionQueryKey, useDbtListEnvironments, useDbtSessionDefer } from "@/api/generated/dbt/dbt";
import type { DbtSessionDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind, dbtErrorMessage } from "../dbtErrors";

const NONE = "__none__";

/**
 * "Defer to: none / <production environment>" for the Studio's commands (P3 spec 4): the session
 * reads the production manifest and adds `--defer --state`. `dbt:develop` is enough to switch it;
 * finding the production environment needs `dbt:environment:read`, so without it the control only
 * says what the session already defers to. The server answers 501 until it supports this, which is
 * "not available yet", not an error.
 */
export function DeferControl({ ws, projectId, session }: { ws: string; projectId: string; session: DbtSessionDto }) {
  const can = useWorkspacePermission();
  const canList = can("dbt:environment:read");
  const qc = useQueryClient();
  const envs = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: canList } });
  const production = useMemo(
    () => (envs.data?.status === 200 ? envs.data.data.find((e) => e.deployment_type === "production") ?? null : null),
    [envs.data],
  );
  const defer = useDbtSessionDefer();
  const [unavailable, setUnavailable] = useState(false);

  const current = session.defer ?? null;
  const value = current ? (production && (current.environment === production.id || current.environment === production.name) ? production.id : current.environment) : NONE;
  const label = `Defer to: ${current ? (production && value === production.id ? production.name : current.environment) : "none"}`;

  if (!canList && !current) return null;

  const hasState = !!production?.state;
  const reason = unavailable
    ? "Deferring is not available on this server yet."
    : !canList
      ? "Changing it needs the dbt:environment:read permission."
      : envs.isLoading
        ? "Loading the environments…"
        : !production
          ? "This project has no production environment."
          : !hasState && !current
            ? "There is no successful production run yet, so there is no state to defer to."
            : null;

  async function choose(next: string) {
    const target = next === NONE ? null : next;
    try {
      await defer.mutateAsync({ workspace: ws, id: projectId, data: { environment: target } });
      await qc.invalidateQueries({ queryKey: getDbtGetSessionQueryKey(ws, projectId) });
      toast.success(target ? `Commands now defer to ${production?.name ?? "production"}` : "Commands no longer defer");
    } catch (err) {
      if (dbtErrorKind(err) === "not_implemented") setUnavailable(true);
      else toast.error(dbtErrorMessage(err, "Could not change what the session defers to."));
    }
  }

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          size="sm"
          variant="outline"
          className="h-8"
          disabled={defer.isPending || (reason !== null && !current)}
          title={reason ?? (current ? `State from run ${current.state_run_id.slice(0, 8)}, ${current.state_at}` : "Defer unbuilt models to production")}
          aria-label="Defer to"
        >
          <GitCompareArrows className="mr-1 h-4 w-4" /> {unavailable ? "Defer: not available yet" : label}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start">
        <DropdownMenuRadioGroup value={value} onValueChange={(v) => void choose(v)}>
          <DropdownMenuRadioItem value={NONE} disabled={unavailable}>None</DropdownMenuRadioItem>
          {production ? (
            <DropdownMenuRadioItem value={production.id} disabled={unavailable}>
              {production.name} (production)
            </DropdownMenuRadioItem>
          ) : null}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
