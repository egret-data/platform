import { ShieldAlert } from "lucide-react";
import { Link } from "react-router-dom";

/**
 * The message for `403 source_forbidden` (spec §7): the person can use Sheets but not the source behind the
 * workbook. It names the object and links to the existing Access requests flow in the workspace settings.
 */
export function SourceForbidden({ ws, object }: { ws: string; object: string }) {
  return (
    <div role="alert" className="flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">
      <ShieldAlert aria-hidden className="mt-0.5 h-4 w-4 shrink-0 text-destructive" />
      <p>
        You do not have access to <strong className="font-medium">{object}</strong>.{" "}
        <Link className="font-medium text-primary underline-offset-2 hover:underline" to={`/explore/${ws}/settings/requests`}>
          Access requests
        </Link>{" "}
        lets you ask for it.
      </p>
    </div>
  );
}
