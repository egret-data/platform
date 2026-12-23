import { argAt } from "./editorState";
import type { FunctionDoc } from "./types";

export interface ArgTooltipProps {
  doc: FunctionDoc;
  /** Zero-based argument index the caret is in. */
  index: number;
}

/** `NAME(arg1, arg2, [opt], …)` with the current argument bold, and its one-line help under it. */
export function ArgTooltip({ doc, index }: ArgTooltipProps) {
  const current = argAt(doc, index);
  const arg = current >= 0 ? doc.args[current] : undefined;
  return (
    <div role="tooltip" className="w-fit max-w-[520px] rounded-md border bg-popover px-3 py-2 text-popover-foreground shadow-md">
      <div className="font-mono text-xs text-muted-foreground">
        {doc.name}(
        {doc.args.map((a, i) => {
          const label = a.optional ? `[${a.name}]` : a.name;
          const tail = a.repeat ? ", …" : "";
          return (
            <span key={a.name}>
              {i > 0 && ", "}
              {i === current ? <strong className="font-semibold text-foreground">{label}</strong> : label}
              {tail}
            </span>
          );
        })}
        )
      </div>
      {arg !== undefined && <p className="mt-1 text-xs text-muted-foreground">{arg.summary}</p>}
    </div>
  );
}
