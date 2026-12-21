import { useId, type ReactNode, type Ref } from "react";
import { Link } from "react-router-dom";
import { RotateCw } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { PINNED_HOVER_CELL } from "@/components/ui/table";
import { describeError } from "@/lib/describeError";

/*
 * Parts the Governance areas' tabs share (Data, People): a read's error with a
 * retry, and a titled section. Kept outside both lazy areas so neither imports
 * the other's modules.
 */

/** `The <what> could not be loaded. Retry, or reload the page.` */
export function failedText(what: string): string {
  return `The ${what} could not be loaded. Retry, or reload the page.`;
}

/** "(required)" after a label's text (spec C8.1); the field itself carries `aria-required`. */
export function RequiredMark() {
  return <span className="font-normal text-muted-foreground"> (required)</span>;
}

/**
 * A tab's (or a section's) error: what failed, and a retry. Never an empty state.
 *
 * Pass the thrown `error` and the panel words it (KI-400): a sentence for a 4xx the server
 * worded for the user, a plain "server had a problem" for a 5xx, and the server's own text,
 * status and code only behind "Details", never as the sentence. `detail` (a ready sentence)
 * is kept for callers that have no error object.
 */
export function TabError({
  what,
  onRetry,
  detail,
  error,
}: {
  what: string;
  onRetry: () => void;
  detail?: string;
  error?: unknown;
}) {
  const d = error !== undefined && error !== null ? describeError(error) : null;
  const sentence = d ? d.summary : detail;
  return (
    <Alert variant="destructive">
      <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
        <span className="min-w-0">
          {failedText(what)}
          {sentence ? ` ${sentence}` : ""}
          {d?.details ? (
            <details className="mt-1 text-xs" data-testid="error-details">
              <summary className="cursor-pointer">Details</summary>
              <span className="mt-1 block break-words font-mono">{d.details}</span>
            </details>
          ) : null}
        </span>
        <Button variant="outline" size="sm" onClick={onRetry}>
          <RotateCw aria-hidden />
          Retry
        </Button>
      </AlertDescription>
    </Alert>
  );
}

/**
 * A section of a tab: a heading and its content, named by the heading (a
 * `region`). With `headingRef` the heading can take focus from script (a
 * place to land when the control that had focus is gone), never from Tab.
 */
export function Section({ title, children, headingRef }: { title: string; children: ReactNode; headingRef?: Ref<HTMLHeadingElement> }) {
  const headingId = useId();
  return (
    <section aria-labelledby={headingId} className="space-y-2">
      <h2
        id={headingId}
        ref={headingRef}
        tabIndex={headingRef ? -1 : undefined}
        className="text-base font-semibold outline-none"
      >
        {title}
      </h2>
      {children}
    </section>
  );
}

/**
 * A table's Edit and Delete column, pinned to the right edge of the table's
 * own scroll container: on a narrow screen the other columns scroll under it
 * and the actions stay in view (D10). The page itself never scrolls sideways.
 */
export const ACTIONS_CELL = `sticky right-0 w-24 bg-background ${PINNED_HOVER_CELL}`;

/**
 * {@link ACTIONS_CELL} for actions labelled in words (Open, Edit, Delete;
 * KI-131): as narrow as its buttons and never wrapped, still pinned right.
 * Below `lg` the words are for assistive technology only (`max-lg:sr-only`),
 * so the pinned column does not cover the row it acts on.
 */
export const LABELLED_ACTIONS_CELL = `sticky right-0 w-px whitespace-nowrap bg-background ${PINNED_HOVER_CELL}`;

/**
 * A table whose rows stack into cards below `sm` (People live check D6): the
 * header row is hidden and each cell is a line of its own, labelled by its
 * column through the cell's `data-label` (the first cell, the row's name,
 * carries none). The facts a column states (applied on engines, effect,
 * reason) are then on screen at 390 px, where an inner scroller hid them; the
 * page still never scrolls sideways. From `sm` up it is an ordinary table.
 * A pinned `ACTIONS_CELL` falls back into the card's flow.
 */
export const STACKED_TABLE = [
  "max-sm:block max-sm:[&_thead]:hidden max-sm:[&_tbody]:block",
  "max-sm:[&_tr]:block max-sm:[&_tr]:py-2",
  "max-sm:[&_td]:static max-sm:[&_td]:block max-sm:[&_td]:w-auto max-sm:[&_td]:py-0.5 max-sm:[&_td]:text-left max-sm:[&_td]:whitespace-normal",
  "max-sm:[&_td]:before:block max-sm:[&_td]:before:text-xs max-sm:[&_td]:before:text-muted-foreground max-sm:[&_td]:before:content-[attr(data-label)]",
].join(" ");

/**
 * #4b (spec §6): the line between a page's egret grants (or rules) and its
 * hand-written policies section, replacing the I2 note now that hand-written
 * policies are listed. egret-seeded policies are counted in that section.
 * `explainLabel` names the control that gives the engines' answer (a link
 * when `explainTo` is set); without it (no `policy:read`) the line stops.
 */
export function HandWrittenPointer({
  explainLabel,
  explainTo,
  subject = "egret grants",
  lead = "To see who can actually read, use",
}: {
  explainLabel: string | null;
  explainTo?: string;
  /** What is listed above: `egret grants` (the default) or `Rules`. */
  subject?: string;
  /** The sentence before the control's name. */
  lead?: string;
}) {
  const first = `${subject} are above; manual policies below.`;
  if (!explainLabel) return <p className="text-xs text-muted-foreground">{first}</p>;
  const end = explainLabel.endsWith("?") ? "" : ".";
  return (
    <p className="text-xs text-muted-foreground">
      {`${first} ${lead} `}
      {explainTo ? (
        <Link to={explainTo} className="text-primary underline">
          {explainLabel}
        </Link>
      ) : (
        explainLabel
      )}
      {end}
    </p>
  );
}
