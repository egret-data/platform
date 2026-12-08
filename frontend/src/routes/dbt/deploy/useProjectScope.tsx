import { useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import { useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { DbtProjectDto } from "@/api/generated/model";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

/**
 * The workspace-level dbt screens (Deploy, Project settings) work on one project at a time.
 * The choice lives in `?project=` so a link keeps it; without one the first project is used.
 */
export function useProjectScope(ws: string) {
  const query = useDbtListProjects(ws, { query: { retry: false } });
  const [params, setParams] = useSearchParams();
  const projects = useMemo<DbtProjectDto[]>(() => (query.data?.status === 200 ? query.data.data : []), [query.data]);
  const wanted = params.get("project");
  const project = projects.find((p) => p.id === wanted) ?? projects[0];
  const setProject = (id: string) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        next.set("project", id);
        // A filter chosen for one project means nothing for another.
        next.delete("env");
        next.delete("status");
        return next;
      },
      { replace: true },
    );
  return { projects, project, setProject, isLoading: query.isLoading, isError: query.isError, error: query.error };
}

/** Shown only when the workspace has more than one project. */
export function ProjectPicker({
  projects,
  value,
  onChange,
}: {
  projects: readonly DbtProjectDto[];
  value: string | undefined;
  onChange: (id: string) => void;
}) {
  if (projects.length < 2) return null;
  return (
    <div className="flex items-center gap-2">
      <Label htmlFor="dbt-project" className="text-sm text-muted-foreground">
        Project
      </Label>
      <Select value={value} onValueChange={(v) => v && onChange(v)}>
        <SelectTrigger id="dbt-project" className="w-52">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {projects.map((p) => (
            <SelectItem key={p.id} value={p.id}>
              {p.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}
