import { useState } from "react";
import { AlertTriangle, Check, Copy } from "lucide-react";

import type { AirflowInstanceDetail } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { reasonText, runWhere } from "./airflowTexts";

function Fix({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="mt-2 flex flex-wrap items-center gap-2 rounded-md border bg-background p-2">
      <code className="min-w-0 flex-1 text-xs break-all whitespace-pre-wrap">{text}</code>
      <Button
        variant="ghost"
        size="sm"
        onClick={() => {
          // No clipboard over plain http: the command stays on screen to select.
          void navigator.clipboard?.writeText(text).then(() => setCopied(true), () => setCopied(false));
        }}
      >
        {copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
        {copied ? "Copied" : "Copy"}
      </Button>
    </div>
  );
}

export function BlockedBox({ detail, onRetry, retrying }: { detail: AirflowInstanceDetail; onRetry?: () => void; retrying: boolean }) {
  const { title, why } = reasonText(detail.instance.reason);
  const { command, value } = detail.fix ?? {};
  return (
    <section aria-label={title} className="mb-4 rounded-lg border border-destructive/40 bg-destructive/10 p-4 text-sm">
      <h2 className="flex items-center gap-2 text-base font-semibold">
        <AlertTriangle aria-hidden="true" className="size-4 shrink-0 text-destructive" />
        {title}
      </h2>
      <p className="mt-1">{why}</p>
      {detail.instance.detail ? <p className="mt-1 break-words text-muted-foreground">{detail.instance.detail}</p> : null}
      {command ? (
        <>
          <p className="mt-3">{runWhere(detail.instance.reason)}</p>
          <Fix key={command} text={command} />
        </>
      ) : null}
      {value ? (
        <>
          <p className="mt-3">Set this, then try again:</p>
          <Fix key={value} text={value} />
        </>
      ) : null}
      {onRetry ? (
        <Button className="mt-3" size="sm" disabled={retrying} onClick={onRetry}>
          Try again
        </Button>
      ) : null}
    </section>
  );
}
