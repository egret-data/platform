import { Check, MoreHorizontal } from "lucide-react";
import type { DbtPlanningIssue, DbtPlanningStatus } from "@/api/generated/model";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { cn } from "@/lib/utils";
import { STATUS_LABEL } from "./planUi";

const STATUSES: DbtPlanningStatus[] = ["todo", "in_progress", "in_review", "done"];

/** "Move to" on a card: the same action as dragging it, for mouse, keyboard and touch. */
export function MoveMenu({
  issue,
  onMove,
}: {
  issue: DbtPlanningIssue;
  onMove: (number: number, to: DbtPlanningStatus) => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <IconButton aria-label={`Move ${issue.key}`} className="h-6 w-6 shrink-0">
          <MoreHorizontal aria-hidden="true" className="size-4" />
        </IconButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-44">
        <DropdownMenuLabel className="text-xs font-semibold text-muted-foreground">Move to</DropdownMenuLabel>
        {STATUSES.map((status) => (
          <DropdownMenuItem key={status} onSelect={() => onMove(issue.number, status)}>
            <Check
              aria-hidden="true"
              className={cn("size-3.5 shrink-0", issue.status === status ? "opacity-100" : "invisible")}
            />
            {STATUS_LABEL[status]}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
