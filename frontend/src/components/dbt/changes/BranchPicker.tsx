import { useEffect, useState } from "react";
import { keepPreviousData } from "@tanstack/react-query";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useDbtListBranches } from "@/api/generated/dbt/dbt";
import { cn } from "@/lib/utils";

/**
 * The branch to merge: a search box over the Git host's branches, with the matches listed under it.
 * The host is asked for names that start with what was typed, once the typing pauses (the route is
 * rate limited).
 */
export function BranchPicker({ ws, projectId, base, value, onChange }: { ws: string; projectId: string; base: string; value: string; onChange: (branch: string) => void }) {
  const [text, setText] = useState("");
  const [q, setQ] = useState("");
  useEffect(() => {
    const t = setTimeout(() => setQ(text.trim()), 250);
    return () => clearTimeout(t);
  }, [text]);
  const list = useDbtListBranches(ws, projectId, q ? { q } : {}, { query: { retry: false, placeholderData: keepPreviousData } });
  const answer = list.data?.status === 200 ? list.data.data : undefined;
  const names = (answer?.items ?? []).filter((b) => b !== base);

  return (
    <div className="space-y-1.5">
      <Label htmlFor="cr-head">Branch to merge</Label>
      <Input id="cr-head" className="font-mono" placeholder="Search by the start of the name" autoComplete="off" value={text} onChange={(e) => setText(e.target.value)} onKeyDown={(e) => e.key === "Enter" && e.preventDefault()} />
      <ul aria-label="Branches" className="max-h-36 overflow-y-auto rounded-md border border-border p-1">
        {names.map((name) => (
          <li key={name}>
            <button
              type="button"
              aria-pressed={name === value}
              onClick={() => onChange(name)}
              className={cn(
                "w-full break-all rounded px-2 py-1 text-left font-mono text-xs hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                name === value && "bg-accent font-semibold",
              )}
            >
              {name}
            </button>
          </li>
        ))}
        {names.length === 0 ? <li className="px-2 py-1 text-xs text-muted-foreground">{list.isFetching ? "Searching…" : "No branch starts with that."}</li> : null}
      </ul>
      {list.isError ? (
        <p role="alert" className="text-xs text-destructive">
          Could not search the branches. Try again in a moment.
        </p>
      ) : null}
      {answer?.truncated ? <p className="text-xs text-muted-foreground">Not every branch is listed. Type the start of the name.</p> : null}
    </div>
  );
}
