import { useId } from "react";
import { DropdownMenuCheckboxItem, DropdownMenuItem, DropdownMenuSeparator } from "@/components/ui/dropdown-menu";
import { availability, type ShellAction, type ShellContext } from "./menuModel";

/** True for the actions that act on the sheet grid: the menu hands focus back to it when they have run. */
export function actsOnGrid(action: ShellAction): boolean {
  return /^(format\.|edit\.(cut|copy|delete))/.test(action.id);
}

/**
 * One menu entry of an action. Its name is the label alone; when it is off, the reason is its description and also
 * shown under the label, so a viewer can see why it does nothing.
 */
export function ActionItem({ action, ctx, onRan }: { action: ShellAction; ctx: ShellContext; onRan?: (action: ShellAction) => void }) {
  const id = useId();
  const why = availability(action, ctx);
  const run = () => {
    action.run(ctx);
    onRan?.(action);
  };
  const body = (
    <>
      <span className="flex min-w-0 flex-col">
        <span id={`${id}-label`}>{action.label}</span>
        {why !== null && why !== "" && (
          <span id={`${id}-why`} className="max-w-56 text-xs text-muted-foreground">
            {why}
          </span>
        )}
      </span>
      {action.shortcut !== undefined && <span className="ml-auto pl-6 text-xs text-muted-foreground">{action.shortcut}</span>}
    </>
  );
  const common = {
    disabled: why !== null,
    "aria-labelledby": `${id}-label`,
    "aria-describedby": why !== null && why !== "" ? `${id}-why` : undefined,
  };
  return (
    <>
      {action.separatorBefore === true && <DropdownMenuSeparator />}
      {action.checked !== undefined ? (
        <DropdownMenuCheckboxItem {...common} checked={action.checked(ctx)} onSelect={run} className="items-start">
          {body}
        </DropdownMenuCheckboxItem>
      ) : (
        <DropdownMenuItem {...common} onSelect={run} className="items-start">
          {body}
        </DropdownMenuItem>
      )}
    </>
  );
}
