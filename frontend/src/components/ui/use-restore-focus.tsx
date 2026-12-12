import * as React from "react";

/**
 * Hands focus back to whatever had it when a dialog, alert dialog or sheet opened.
 *
 * Radix only returns focus to a `*Trigger`. Most of our dialogs are controlled (`open` state set
 * by a button, a menu item or a keyboard shortcut) and have no trigger, so on close focus fell to
 * <body> and a keyboard or screen-reader user started again from the top of the page.
 *
 * Use it in a Content component: pass `onCloseAutoFocus` to the Radix content and render `anchor`
 * as its first child. The anchor reads `document.activeElement` while it renders, which is when
 * the content mounts and before anything inside it (an `autoFocus` input, Radix's own focus
 * scope) takes focus. On close the caller's own handler runs first; if it did not
 * `preventDefault()` and the element is still in the document, focus goes back to it. If the
 * element is gone (its button unmounted) the default Radix behaviour stays.
 */
type Opener = { current: HTMLElement | null | undefined };

function Anchor({ opener }: { opener: Opener }) {
  if (opener.current === undefined) {
    const el = typeof document === "undefined" ? null : document.activeElement;
    opener.current = el instanceof HTMLElement && el !== document.body ? el : null;
  }
  return null;
}

export function useRestoreFocus(onCloseAutoFocus?: (event: Event) => void) {
  const opener = React.useRef<HTMLElement | null | undefined>(undefined);
  const onClose = React.useCallback(
    (event: Event) => {
      onCloseAutoFocus?.(event);
      const el = opener.current;
      opener.current = undefined;
      if (event.defaultPrevented) return;
      if (el && el.isConnected) {
        event.preventDefault();
        el.focus();
      }
    },
    [onCloseAutoFocus],
  );
  return { onCloseAutoFocus: onClose, anchor: <Anchor opener={opener} /> };
}
