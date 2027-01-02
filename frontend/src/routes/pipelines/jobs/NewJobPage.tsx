import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { keepPreviousData, useQueries, useQuery } from "@tanstack/react-query";
import { ArrowLeft } from "lucide-react";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { useDbtListProjects } from "@/api/generated/dbt/dbt";
import { errorText } from "@/lib/errorText";
import { JobForm } from "./JobForm";
import { sentence } from "./jobForm";
import { pipelinesPath } from "./jobPaths";
import { TEXTS } from "./jobTexts";
import { dbtGetJobOptions } from "./jobTypes";

const optionsQuery = (ws: string, projectId: string) => ({
  queryKey: ["dbt", ws, "job-options", projectId],
  retry: false,
  queryFn: async () => (await dbtGetJobOptions(ws, projectId)).data,
});

export default function NewJobPage() {
  const ws = useParams().workspace!;
  const [params, setParams] = useSearchParams();
  const projectsQ = useDbtListProjects(ws, { query: { retry: false } });
  const projects = projectsQ.data?.status === 200 ? projectsQ.data.data : [];
  // A project is mapped when its options name an environment; the API has no list of these.
  const all = useQueries({ queries: projects.map((p) => optionsQuery(ws, p.id)) });
  const mapped = projects.filter((_, i) => (all[i]?.data?.environments.length ?? 0) > 0);
  const asked = params.get("project");
  const settled = all.every((q) => !q.isLoading);
  const projectId = asked ?? (settled ? mapped[0]?.id ?? projects[0]?.id : undefined);
  const options = useQuery({
    ...optionsQuery(ws, projectId ?? ""),
    enabled: !!projectId,
    placeholderData: keepPreviousData,
  });
  /** Once there is a form it stays, so nothing typed is lost when Airflow or a right goes away. */
  const [opened, setOpened] = useState(false);
  if (options.data?.available && !opened) setOpened(true);

  const choices = projects.filter((p) => p.id === projectId || mapped.some((m) => m.id === p.id));
  const error = options.error ?? projectsQ.error;

  return (
    <div className="mx-auto w-full max-w-6xl space-y-6 p-4 sm:p-6">
      <div className="space-y-2">
        <Link to={pipelinesPath(ws)} className="inline-flex items-center gap-2 text-sm text-muted-foreground hover:text-foreground">
          <ArrowLeft className="h-4 w-4" aria-hidden />
          Pipelines
        </Link>
        <h1 className="text-2xl font-bold">{TEXTS.title}</h1>
        <p className="text-sm text-muted-foreground">{TEXTS.subtitle}</p>
      </div>
      {error && (
        <p role="alert" className="text-sm text-destructive">{sentence(errorText(error, "Could not open the form."))}</p>
      )}
      {!projectId && projectsQ.isSuccess && projects.length === 0 && (
        <p className="text-sm text-muted-foreground">There is no dbt project yet.</p>
      )}
      {options.data && opened && projectId ? (
        <JobForm ws={ws} projectId={projectId} options={options.data}>
          {choices.length > 1 && (
            <div className="space-y-1.5">
              <Label htmlFor="job-project">Project</Label>
              <Select value={projectId} onValueChange={(id) => setParams({ project: id }, { replace: true })}>
                <SelectTrigger id="job-project"><SelectValue /></SelectTrigger>
                <SelectContent>
                  {choices.map((p) => <SelectItem key={p.id} value={p.id}>{p.name}</SelectItem>)}
                </SelectContent>
              </Select>
            </div>
          )}
        </JobForm>
      ) : options.data && !options.data.available ? (
        <p role="status" className="text-sm">{sentence(options.data.refusal?.message ?? "scheduled jobs are not available")}</p>
      ) : !error && (projectsQ.isLoading || options.isLoading || !settled) ? (
        <ListSkeleton rows={5} cols={1} />
      ) : null}
    </div>
  );
}
