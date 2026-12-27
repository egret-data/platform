import type { RefreshStatus } from "@/api/generated/model";
import { formatUtc } from "../chrome/StatusBar";
import { failedText, STATE_TEXT } from "./refreshText";

/** How the last refresh went, with each table it could not read. `tabs`: the names for the keys the server lists. */
export function LastRun({ status, tabs }: { status: RefreshStatus; tabs: readonly { key: string; name: string }[] }) {
  return (
    <>
      {STATE_TEXT[status.state]}, {formatUtc(status.at)}
      {status.state === "failed" && (
        <ul className="mt-1 list-disc pl-4 text-destructive">
          {status.tabs.map(t => (
            <li key={t.key}>{failedText(t, tabs)}</li>
          ))}
        </ul>
      )}
    </>
  );
}
