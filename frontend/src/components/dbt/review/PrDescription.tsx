import { useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { getDbtGetChangeRequestQueryKey, useDbtUpdateChangeRequest } from "@/api/generated/dbt/dbt";
import { ApiError } from "@/api/client";
import type { DbtChangeRequestDto } from "@/api/generated/model";
import { conflictSentence, dbtErrorKind } from "@/components/dbt/dbtErrors";
import { authorName } from "@/components/dbt/review/PrHeader";
import { CommentCard } from "@/routes/pipelines/planning/Timeline";

/** The description, as the first card of the conversation. */
export function PrDescription({ ws, projectId, cr }: { ws: string; projectId: string; cr: DbtChangeRequestDto }) {
  const qc = useQueryClient();
  const update = useDbtUpdateChangeRequest();
  const name = authorName(cr.author);
  // The text the draft was made from: the page may reread the description while it is being edited.
  const from = useRef("");
  return (
    <CommentCard
      as="div"
      ws={ws}
      find={null}
      verb="opened"
      editLabel="Edit description"
      saveFallback="Could not save the description. Try again."
      emptyText="No description provided."
      onStartEdit={() => {
        from.current = cr.description ?? "";
      }}
      describeError={(e) =>
        dbtErrorKind(e) === "change_request_text_stale"
          ? "The description changed since you opened it. Save again to replace their text, or Cancel to see it."
          : conflictSentence(e)
      }
      entry={{
        id: "description",
        actor: { id: cr.author.user?.id ?? name, display_name: name, hint: null },
        body_md: cr.description ?? "",
        created_at: cr.created_at,
        can_edit: cr.viewer_can.edit && cr.status === "open",
      }}
      onSave={async (body) => {
        try {
          await update.mutateAsync({ workspace: ws, id: projectId, n: cr.number, data: { description: body, expected_description: from.current } });
        } catch (e) {
          const theirs = e instanceof ApiError ? (e.body as { details?: { description?: unknown } } | undefined)?.details?.description : undefined;
          if (typeof theirs === "string") from.current = theirs;
          throw e;
        } finally {
          await qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, cr.number) });
        }
      }}
    />
  );
}
