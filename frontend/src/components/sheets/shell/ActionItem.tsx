import { useId } from "react";
import { DropdownMenuCheckboxItem, DropdownMenuItem, DropdownMenuSeparator } from "@/components/ui/dropdown-menu";
import { ariaKeys, isMacPlatform, shortcutText } from "./keymap";
import { availability, type ShellAction, type ShellContext } from "./menuModel";
import { NOT_BOUND } from "./shortcuts";

/** The keys an action's menu item shows, from the keymap; none for a key that does nothing in this build. */
export function actionKeys(action: ShellAction, mac = isMacPlatform()): { text: string; aria: string } | undefined {
  if (NOT_BOUND.has(action.id)) return undefined;
  const text = shortcutText(action.id, mac);
  return text === undefined ? undefined : { text, aria: ariaKeys(action.id, mac)! };
}

/** True for the actions that act on the sheet grid: the menu hands focus back to it when they have run. */
export function actsOnGrid(action: ShellAction): boolean {
  return /^(format\.|edit\.(cut|copy|delete))/.test(action.id);
}

/**
 * One menu entry of an action. Its name is the label alone; when it is off, the reason is its description and also
 * shown under the label, so a viewer can see why it does nothing. An off item can still be reached with the keys.
 */
export function ActionItem({ action, ctx, onRan }: { action: ShellAction; ctx: ShellContext; onRan?: (action: ShellAction) => void }) {
  const id = useId();
  const why = availability(action, ctx);
  const keys = actionKeys(action);
  const run = () => {
    action.run(ctx);
    onRan?.(action);
  };
  const body = (
    <>
      <span className="flex min-w-0 flex-col">
        <span id={`${id}-label`} style={action.labelStyle}>
          {action.label}
        </span>
        {why !== null && why !== "" && (
          <span id={`${id}-why`} className="max-w-56 text-xs text-muted-foreground">
            {why}
          </span>
        )}
      </span>
      {keys !== undefined && (
        <span aria-hidden className="ml-auto pl-6 text-xs text-muted-foreground">
          {keys.text}
        </span>
      )}
    </>
  );
  // Off items stay in the arrow order and the typeahead (Radix's `disabled` would skip them), so a keyboard or screen
  // reader user reaches them and hears why; selecting one does nothing and keeps the menu open.
  const onSelect = (event: Event) => {
    if (why !== null) {
      event.preventDefault();
      return;
    }
    run();
  };
  const common = {
    "aria-disabled": why !== null ? true : undefined,
    "aria-labelledby": `${id}-label`,
    "aria-describedby": why !== null && why !== "" ? `${id}-why` : undefined,
    "aria-keyshortcuts": keys?.aria,
  };
  return (
    <>
      {action.separatorBefore === true && <DropdownMenuSeparator />}
      {action.checked !== undefined ? (
        <DropdownMenuCheckboxItem {...common} checked={action.checked(ctx)} onSelect={onSelect} className="items-start aria-disabled:opacity-50">
          {body}
        </DropdownMenuCheckboxItem>
      ) : (
        <DropdownMenuItem {...common} onSelect={onSelect} className="items-start aria-disabled:opacity-50">
          {body}
        </DropdownMenuItem>
      )}
    </>
  );
}
