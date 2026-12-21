import type { ReactNode } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { Settings, TerminalSquare } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { StatePage } from "@/components/layout/StatePage";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtGetProject } from "@/api/generated/dbt/dbt";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { DeployTabPanel } from "@/routes/dbt/ProjectDeployTabs";
import { activeProjectTab, visibleProjectTabs } from "@/routes/dbt/projectTabs";
import { PERSONAL_SCHEMA_UNSUPPORTED_TEXT } from "@/components/dbt/dbtErrors";
import { supportsPersonalSchema } from "@/components/dbt/engineSupport";

/**
 * A project's read-only page. `dbt:read` sees this and nothing more; the
 * Studio button shows only for `dbt:develop` (every `/session/...` route
 * needs it), Settings only for `dbt:manage`.
 */
export default function ProjectPage() {
  const { workspace: ws = "", projectId = "" } = useParams();
  const can = useWorkspacePermission();
  const [searchParams, setSearchParams] = useSearchParams();
  const { data, isLoading, isError, error } = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const project = data?.status === 200 ? data.data : undefined;

  if (isLoading) {
    return (
      <PageContainer>
        <ListSkeleton rows={5} cols={2} />
      </PageContainer>
    );
  }
  if (isError && isForbidden(error)) {
    return <Forbidden reason={refusalReason(error, "You need the dbt:read permission to see this project.")} />;
  }
  // A bad or unknown id: say so in words, not the server's bare "Bad Request".
  const status = error instanceof ApiError ? error.status : undefined;
  if (isError && (status === 400 || status === 404)) {
    return (
      <StatePage title="Project not found" link={{ to: `/pipelines/${ws}/projects`, label: "Back to dbt projects" }}>
        <p>This project does not exist in this workspace, or the link is wrong.</p>
      </StatePage>
    );
  }
  if (isError || !project) {
    return (
      <PageContainer>
        <Alert variant="destructive">
          <AlertDescription>{errorText(error, "Could not load this project.")}</AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const studioAvailable = supportsPersonalSchema(project.capabilities);
  const mono = (v: string) => <span className="font-mono text-xs">{v}</span>;
  const rows: [string, ReactNode][] = [
    ["Repository", mono(project.repo_url)],
    ["Default branch", mono(project.default_branch)],
    ["Subdirectory", project.subdirectory ? mono(project.subdirectory) : "Repository root"],
    ["Dev catalog", mono(project.dev_catalog)],
    ["dbt version", mono(project.dbt_version)],
    ["Updated", <RelativeTime key="u" iso={project.updated_at} />],
  ];

  const tabs = visibleProjectTabs(can);
  const tab = activeProjectTab(searchParams.get("tab"), tabs);
  const setTab = (v: string) => {
    const next = new URLSearchParams(searchParams);
    next.delete("job"); // the per-job run filter belongs to one visit of the Runs tab
    if (v === "overview") next.delete("tab");
    else next.set("tab", v);
    setSearchParams(next);
  };
  const overview = (
    <>
        <dl className="mt-4 grid max-w-2xl grid-cols-[10rem_1fr] gap-y-2 text-sm">
          {rows.map(([k, v]) => (
            <div key={k} className="contents">
              <dt className="text-muted-foreground">{k}</dt>
              <dd className="min-w-0 break-all">{v}</dd>
            </div>
          ))}
        </dl>
        {!studioAvailable ? (
          <p className="mt-6 text-sm text-muted-foreground" data-testid="studio-unavailable">
            Studio sessions are not available for this project&apos;s engine. {PERSONAL_SCHEMA_UNSUPPORTED_TEXT} CI, preview and data diff are still available.
          </p>
        ) : null}
        {!can("dbt:develop") ? (
          <p className="mt-6 text-sm text-muted-foreground">
            You can view this project. Developing in it needs the dbt:develop permission.
          </p>
        ) : null}
    </>
  );

  return (
    <PageContainer>
      <DetailHeader
        back={{ to: "..", label: "dbt projects" }}
        title={project.name}
        actions={
          <>
            {can("dbt:manage") ? (
              <Button asChild variant="outline" size="sm">
                <Link to="settings">
                  <Settings className="mr-1 h-4 w-4" /> Settings
                </Link>
              </Button>
            ) : null}
            {can("dbt:develop") && studioAvailable ? (
              <Button asChild size="sm">
                <Link to="studio">
                  <TerminalSquare className="mr-1 h-4 w-4" /> Open Studio
                </Link>
              </Button>
            ) : null}
          </>
        }
      />
      {tabs.length > 1 ? (
        <Tabs value={tab} onValueChange={setTab} className="mt-4">
          <TabsList>
            {tabs.map((t) => (
              <TabsTrigger key={t.id} value={t.id}>
                {t.label}
              </TabsTrigger>
            ))}
          </TabsList>
          <TabsContent value="overview">{overview}</TabsContent>
          {tabs
            .filter((t) => t.id !== "overview")
            .map((t) => (
              <TabsContent key={t.id} value={t.id}>
                <DeployTabPanel id={t.id as Exclude<typeof t.id, "overview">} ws={ws} projectId={projectId} />
              </TabsContent>
            ))}
        </Tabs>
      ) : (
        overview
      )}
    </PageContainer>
  );
}
