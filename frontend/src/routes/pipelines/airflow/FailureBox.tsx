import { CircleX } from "lucide-react";
import { cn } from "@/lib/utils";
import type { AirflowFailure } from "./airflowRunTypes";
import { blockedSentence, dayTime, failureTitle, reasonSentence } from "./runTexts";

/** Why a run failed. The message is text from the instance: shown as text, never as markup or a link. */
export function FailureBox({ failure, long = false }: { failure: AirflowFailure; long?: boolean }) {
  const sentence = reasonSentence(failure);
  const blocked = blockedSentence(failure.did_not_run);
  return (
    <div className="space-y-1 rounded-md border border-destructive/40 bg-destructive/10 p-3 text-sm">
      <p className="flex items-start gap-2 font-medium">
        <CircleX className="mt-0.5 h-4 w-4 shrink-0 text-destructive" aria-hidden="true" />
        <span className="min-w-0 break-words">{failureTitle(failure)}</span>
      </p>
      {sentence ? <p>{sentence}</p> : null}
      {failure.message ? (
        <pre className={cn("whitespace-pre-wrap break-all font-mono text-xs", !long && "line-clamp-3")}>{failure.message}</pre>
      ) : null}
      {blocked ? <p className="break-words">{blocked}</p> : null}
      {long && failure.last_built ? <p className="text-muted-foreground">{`Last built ${dayTime(failure.last_built.at)}`}</p> : null}
    </div>
  );
}
