import { useQueryClient } from "@tanstack/react-query";
import { getDbtGetChangeRequestQueryKey, useDbtUpdateChangeRequest } from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto } from "@/api/generated/model";
import { authorName } from "@/components/dbt/review/PrHeader";
import { CommentCard } from "@/routes/pipelines/planning/Timeline";

/** The description, as the first card of the conversation. */
export function PrDescription({ ws, projectId, cr }: { ws: string; projectId: string; cr: DbtChangeRequestDto }) {
  const qc = useQueryClient();
  const update = useDbtUpdateChangeRequest();
  const name = authorName(cr.author);
  return (
    <CommentCard
      as="div"
      ws={ws}
      verb="opened"
      editLabel="Edit description"
      saveFallback="Could not save the description. Try again."
      emptyText="No description provided."
      entry={{
        id: "description",
        actor: { id: cr.author.user?.id ?? name, display_name: name, hint: null },
        body_md: cr.description ?? "",
        created_at: cr.created_at,
        can_edit: cr.viewer_can.edit && cr.status === "open",
      }}
      onSave={async (body) => {
        await update.mutateAsync({ workspace: ws, id: projectId, n: cr.number, data: { description: body } });
        await qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, cr.number) });
      }}
    />
  );
}
