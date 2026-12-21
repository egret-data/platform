import { useState } from "react";
import { useLocation, useNavigate, useParams } from "react-router-dom";
import { toast } from "sonner";
import { FolderKanban, UserPlus } from "lucide-react";
import { useMyWorkspaces } from "@/api/hooks";
import { appForPath, isSharedWorkspace, qualifiesForPipelines } from "@/auth/appAccess";
import { pipelinesPathAfterSwitch } from "@/lib/pipelinesRoutes";
import { cn } from "@/lib/utils";
import RequestAccessDialog from "@/components/access/RequestAccessDialog";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

const REQUEST_ACCESS_VALUE = "__request-access__";

/** `className` overrides the trigger's default fixed width. It exists for the narrow-viewport
 *  header, where a `w-56` trigger cannot shrink and drives the whole row past the viewport;
 *  `cn` is tailwind-merge, so a `w-*` passed here replaces `w-56` rather than fighting it.
 *
 *  `compact` is for a phone-width header (below 640 px), where even the truncated name has no
 *  room beside the app switcher: the trigger collapses to a workspace icon whose accessible name
 *  and tooltip carry the current workspace's name, and the dropdown still opens from it. */
export function WorkspaceSwitcher({
  className,
  compact = false,
}: { className?: string; compact?: boolean } = {}) {
  const navigate = useNavigate();
  const { workspace } = useParams();
  const { data: workspaces } = useMyWorkspaces(true);
  const currentName =
    (workspaces ?? []).find((w) => w.slug === workspace)?.name ?? workspace ?? "Workspace";
  const [requestOpen, setRequestOpen] = useState(false);
  const { pathname } = useLocation();
  const inPipelines = appForPath(pathname) === "pipelines";
  // Pipelines lists only the workspaces it can open (dbt feature + dbt:read).
  // A share-only workspace has no Pipelines to open, so it is listed in Explore only.
  const choices = (workspaces ?? []).filter(
    (w) => !inPipelines || (!isSharedWorkspace(w) && qualifiesForPipelines(w)) || w.slug === workspace,
  );
  const own = choices.filter((w) => !isSharedWorkspace(w));
  const shared = choices.filter(isSharedWorkspace);

  return (
    <>
      <Select
        value={workspace ?? ""}
        onValueChange={(v) => {
          if (v === REQUEST_ACCESS_VALUE) {
            setRequestOpen(true);
            return;
          }
          if (inPipelines) {
            // Same app, same page when the new workspace has it; an id page does not exist there.
            const { path, kept } = pipelinesPathAfterSwitch(
              pathname,
              v,
              (workspaces ?? []).find((w) => w.slug === v)?.permissions,
            );
            if (!kept) {
              const name = (workspaces ?? []).find((w) => w.slug === v)?.name ?? v;
              toast.info(`That page is not in ${name}: opened Pipelines.`);
            }
            navigate(path);
            return;
          }
          navigate(`/explore/${v}`);
        }}
      >
        <SelectTrigger
          className={cn(
            "w-56",
            compact && "w-10 shrink-0 justify-center gap-0 px-0 [&>svg]:hidden",
            className,
          )}
          aria-label={compact ? `Workspace: ${currentName}` : "Workspace"}
          title={compact ? `Workspace: ${currentName}` : undefined}
        >
          {compact && (
            <span className="flex shrink-0 items-center justify-center" aria-hidden>
              <FolderKanban className="h-4 w-4 text-muted-foreground" />
            </span>
          )}
          {compact ? (
            <span className="sr-only">
              <SelectValue placeholder={currentName} />
            </span>
          ) : (
            <SelectValue placeholder="Select a workspace" />
          )}
        </SelectTrigger>
        <SelectContent>
          {own.map((w) => (
            <SelectItem key={w.id} value={w.slug}>{w.name}</SelectItem>
          ))}
          {shared.length > 0 ? (
            <SelectGroup>
              <SelectLabel>Shared with you</SelectLabel>
              {shared.map((w) => (
                <SelectItem key={w.id} value={w.slug}>{w.name}</SelectItem>
              ))}
            </SelectGroup>
          ) : null}
          <SelectSeparator />
          <SelectItem value={REQUEST_ACCESS_VALUE}>
            <span className="flex items-center gap-2 text-muted-foreground">
              <UserPlus className="h-4 w-4" /> Request access…
            </span>
          </SelectItem>
        </SelectContent>
      </Select>
      <RequestAccessDialog open={requestOpen} onOpenChange={setRequestOpen} />
    </>
  );
}
