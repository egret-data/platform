import { Button } from "@/components/ui/button";
import type { EditRequest } from "@/api/generated/model";

/** One banner for each ask to edit, shown to the holder (spec §10). `role="status"` so a screen reader hears it. */
export function EditRequestBanner({ requests, answer }: { requests: EditRequest[]; answer: (request: string, give: boolean) => Promise<void> }) {
  return (
    <>
      {requests.map(request => (
        <div key={request.id} role="status" className="mt-1 flex flex-wrap items-center gap-2 rounded border bg-muted/50 px-3 py-1 text-sm" data-name="edit-request">
          <span>{request.user.name} asks to edit</span>
          <Button type="button" size="sm" onClick={() => void answer(request.id, true)}>
            Give control
          </Button>
          <Button type="button" size="sm" variant="outline" onClick={() => void answer(request.id, false)}>
            Keep editing
          </Button>
        </div>
      ))}
    </>
  );
}
