import { useState } from "react";
import { FlaskConical } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { DbtProjectDto } from "@/api/generated/model";
import type { StudioFiles } from "../useStudioFiles";
import type { StudioGit } from "../useStudioGit";
import { TryDialog } from "./TryDialog";
import { isDagFile } from "./tryTexts";
import { useTryEnvironmentName } from "./useTry";

export function TryButton({
  ws,
  projectId,
  project,
  branch,
  files,
  git,
  onStarted,
}: {
  ws: string;
  projectId: string;
  project: DbtProjectDto | null;
  branch: string;
  files: StudioFiles;
  git: StudioGit;
  onStarted: () => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  const envId = project?.try_environment_id;
  const path = files.active;
  const offered = !!envId && isDagFile(path, project?.dags_folder);
  const name = useTryEnvironmentName(ws, projectId, offered ? envId : null);
  return (
    <>
      {offered ? (
        <Button size="sm" variant="outline" className="h-8" onClick={() => setOpen(path)}>
          <FlaskConical className="mr-1 h-4 w-4" aria-hidden /> {name ? `Try on ${name}…` : "Try this DAG…"}
        </Button>
      ) : null}
      {open && envId ? (
        <TryDialog ws={ws} projectId={projectId} envId={envId} envName={name} branch={branch} path={open} files={files} git={git} onClose={() => setOpen(null)} onStarted={onStarted} />
      ) : null}
    </>
  );
}
