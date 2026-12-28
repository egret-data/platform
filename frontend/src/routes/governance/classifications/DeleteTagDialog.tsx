import { useRef, type ReactNode, type RefObject } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorText } from "@/lib/errorText";
import { useControlPlaneGovernanceTagUsage } from "@/api/generated/control-plane-governance/control-plane-governance";
import { getPermListRulesQueryKey, usePermListRules } from "@/api/generated/perm/perm";
import { type Tag, useDeleteTag } from "@/api/tags";
import { Skeleton } from "@/components/ui/skeleton";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { usePolicyPermissions } from "@/routes/governance/policyWrites";
import { toastTagDeleteFailure } from "@/routes/governance/tagDeleteFailure";
import { tagInUse } from "@/routes/governance/apiErrors";
import { TERM } from "@/routes/governance/glossary";
import { CLASSIFICATIONS_BASE, classificationRuleUrl, tagUrl } from "@/routes/governance/classifications/tagUrl";
import { focusHeadingOnArrival } from "@/lib/focusArrival";

const n = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

/**
 * Delete a classification (spec §5.6, CL14, C11). The body states what the
 * delete removes, from route C (Data counts, BI objects readable and not) and
 * the tag itself (its clearance). The rules that select this tag's KEY are
 * the ones that refuse the delete (premise 11; a rule on another tag with the
 * same name does not): while a `policy:read` holder can see any, Delete is
 * `aria-disabled` with "Delete or change these rules first:" and a link to
 * each rule, and there is nothing to type. Otherwise confirming needs the
 * classification's name (case-insensitive, the one delete convention), and the
 * server stays the guard: its `tag_in_use` is toasted (`tagDeleteFailure.ts`).
 * Success from the tag's page opens the index without a toast; from the index
 * it stays there, toasts (FE-ACTION-2) and calls `onDeleted`, whose caller
 * puts focus on a control that stays. A failure closes the dialog and focus
 * returns to the control that opened it.
 */
export function DeleteTagDialog({
  tag,
  open,
  onOpenChange,
  where,
  opener,
  onDeleted,
}: {
  tag: Tag;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Where the delete was asked: on the classification's page success opens the index, elsewhere it stays. */
  where: "this page" | "the classification's page";
  /** The control that opened the dialog; focus returns to it on close (#4a D3), the dialog being opened from state. */
  opener?: RefObject<HTMLElement | null>;
  /** Called after a delete that stays on the page (from the index): the opener went with the row. */
  onDeleted?: () => void;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const canReadRules = usePolicyPermissions()("policy:read");
  const usageQ = useControlPlaneGovernanceTagUsage(tag.id, { query: { enabled: open, retry: false } });
  const rulesQ = usePermListRules({ query: { enabled: open && canReadRules, retry: false } });
  const del = useDeleteTag();

  const lines: ReactNode[] = [];
  if (usageQ.isError) {
    const message = errorText(usageQ.error, "unknown error");
    lines.push(`Usage could not be read: ${message}`);
  } else if (usageQ.data?.status === 200) {
    const { data, bi } = usageQ.data.data;
    lines.push(
      `Removes it from ${n(data.tableCount, "table", "tables")} and ${n(data.columnCount, "column", "columns")}.`,
    );
    // Renamed columns whose old names are classified for kept snapshots. A name the server cannot tell of is not one.
    const kept = data.tables.flatMap((t) =>
      (t.missingColumns ?? [])
        .filter((m) => m.inOlderVersions)
        .map((m) => `${t.catalogName}.${t.schema}.${t.table}.${m.column}`),
    );
    if (kept.length > 0) {
      lines.push(
        <span key="older" className="break-words">
          {`Older versions of the table lose its protection too, under the names kept for them: ${kept.join(", ")}.`}
        </span>,
      );
    }
    const extra = [
      bi.unreadable.count > 0 ? `${bi.unreadable.count} you cannot read` : null,
      bi.remaining > 0 ? `${bi.remaining} not checked` : null,
    ].filter(Boolean);
    lines.push(
      `Removes it from ${n(bi.readable.length, "BI object", "BI objects")}${extra.length ? `, and ${extra.join(" and ")}` : ""}.`,
    );
  } else {
    lines.push(<Skeleton key="usage" className="h-4 w-64" />);
  }

  const roles = tag.required_roles.length;
  const groups = tag.required_groups.length;
  if (roles + groups > 0) {
    lines.push(`Removes its clearance (${n(roles, "role", "roles")}, ${n(groups, "group", "groups")}).`);
  }

  // The rules that refuse the delete: written on this classification's key.
  const blocking =
    canReadRules && rulesQ.data?.status === 200
      ? rulesQ.data.data.filter((r) => r.selector.type === "tag" && r.selector.key === tag.key)
      : [];
  if (!canReadRules) {
    lines.push("Rules: needs policy:read to count.");
  } else if (rulesQ.isError) {
    const message = errorText(rulesQ.error, "unknown error");
    lines.push(`Rules could not be read: ${message}`);
  } else if (rulesQ.data?.status === 200) {
    if (blocking.length === 0) lines.push(`No ${TERM.rule.toLowerCase()} uses it.`);
  }
  // Until the rules are read, whether they block the delete is unknown: Delete waits, saying so.
  const checkingRules = canReadRules && rulesQ.isPending;
  const blockedReason = checkingRules ? (
    <p>Checking rules…</p>
  ) : blocking.length > 0 ? (
      <div className="space-y-1">
        <p>{`${TERM.delete} or change these ${TERM.rules.toLowerCase()} first:`}</p>
        <ul className="list-disc space-y-1 pl-5">
          {blocking.map((r) => (
            <li key={r.id}>
              <Link to={classificationRuleUrl(r.id, tag.id)} className="font-medium text-primary hover:underline">
                {r.name}
              </Link>
            </li>
          ))}
        </ul>
      </div>
    ) : undefined;

  // `mutateAsync`, not `mutate`'s per-call callbacks: the dialog closes on
  // confirm, and from the index that unmounts it, which drops those callbacks
  // (no toast at all). From either place a toast confirms the delete: the index
  // cannot show what is gone (as a rule's page toasts when its delete leaves it).
  // Set once a delete from this page succeeds: the page is leaving.
  const leaving = useRef(false);
  const confirm = () => {
    del.mutateAsync(tag.id).then(
      () => {
        if (where === "this page") {
          // The page leaves: focus goes to the index's heading, not back to this page's Delete.
          leaving.current = true;
          focusHeadingOnArrival();
          navigate(CLASSIFICATIONS_BASE);
        } else {
          onDeleted?.();
        }
        toast.success(`${TERM.classification} ${tag.name} deleted.`);
      },
      (e: unknown) => {
        // A rule written meanwhile: the next look at this dialog lists it.
        if (tagInUse(e) && canReadRules) void queryClient.invalidateQueries({ queryKey: getPermListRulesQueryKey() });
        toastTagDeleteFailure(e, {
          tagName: tag.name,
          // The Rules tab lists the rules to a `policy:read` holder only.
          showRules: canReadRules ? () => navigate(tagUrl(tag.id, "rules")) : undefined,
        });
      },
    );
  };

  return (
    <ConfirmDeleteDialog
      open={open}
      onOpenChange={onOpenChange}
      title={`${TERM.delete} ${tag.name}?`}
      confirmLabel={TERM.delete}
      description={`Deleting ${tag.name} removes the classification and takes it off every table and column it is attached to.`}
      confirmText={tag.name}
      confirmDisabledReason={blockedReason}
      typeToConfirmReason="Type the classification's name to enable Delete."
      onConfirm={confirm}
      onCloseAutoFocus={(event) => {
        if (leaving.current) {
          event.preventDefault();
          return;
        }
        const element = opener?.current?.isConnected ? opener.current : null;
        if (element) {
          event.preventDefault();
          element.focus();
        }
      }}
    >
      <ul className="list-disc space-y-1 pl-5">
        {lines.map((l, i) => (
          <li key={i}>{l}</li>
        ))}
      </ul>
    </ConfirmDeleteDialog>
  );
}
