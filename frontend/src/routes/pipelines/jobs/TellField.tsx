import { useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { FieldIssue } from "./FieldIssue";
import { invalidProps } from "./fieldProps";
import { sentence, type TellChoice } from "./jobForm";
import { dbtGetJobOptions, type DbtJobTellOptions } from "./jobTypes";

/** Who hears of a failure: me, a person found by name, a Slack channel, or nobody. */
export function TellField({ ws, projectId, options, choice, channelIssue, onChange }: {
  ws: string;
  projectId: string;
  options: DbtJobTellOptions;
  choice: TellChoice;
  channelIssue: string | undefined;
  onChange: (choice: TellChoice) => void;
}) {
  const [search, setSearch] = useState("");
  const person = choice.kind === "person";
  const found = useQuery({
    queryKey: ["dbt", ws, "job-people", projectId, search.trim()],
    enabled: person && options.allowed,
    retry: false,
    placeholderData: keepPreviousData,
    queryFn: async () => (await dbtGetJobOptions(ws, projectId, search.trim() || undefined)).data.tell.people,
  });

  return (
    <div className="min-w-0 flex-1 space-y-1.5">
      <Select
        value={options.allowed ? choice.kind : "nobody"}
        disabled={!options.allowed}
        onValueChange={(kind) => {
          if (kind === "me" || kind === "nobody") onChange({ kind });
          else if (kind === "slack") onChange({ kind, channel: "" });
          else if (kind === "person") onChange({ kind, userId: "", name: "" });
        }}
      >
        <SelectTrigger className="w-full" aria-label="Who to tell" aria-describedby={options.allowed ? undefined : "job-tell-refusal"}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="me">Tell me</SelectItem>
          <SelectItem value="person">{choice.kind === "person" && choice.name ? `Tell ${choice.name}` : "Tell someone else"}</SelectItem>
          {options.slack && <SelectItem value="slack">Tell a Slack channel</SelectItem>}
          <SelectItem value="nobody">Tell nobody</SelectItem>
        </SelectContent>
      </Select>
      {!options.allowed && options.refusal && (
        <p id="job-tell-refusal" className="text-sm text-muted-foreground">{sentence(options.refusal.message)}</p>
      )}
      {options.allowed && choice.kind === "person" && (
        <div className="space-y-1.5">
          <Label htmlFor="job-person">Search by name</Label>
          <Input id="job-person" value={search} autoComplete="off" onChange={(e) => setSearch(e.target.value)} />
          <ul className="flex flex-wrap gap-1">
            {found.data?.map((p) => (
              <li key={p.id}>
                <Button
                  type="button"
                  size="sm"
                  variant={choice.userId === p.id ? "default" : "outline"}
                  aria-pressed={choice.userId === p.id}
                  onClick={() => onChange({ kind: "person", userId: p.id, name: p.display_name })}
                >
                  {p.display_name}
                </Button>
              </li>
            ))}
          </ul>
          {found.data?.length === 0 && <p className="text-sm text-muted-foreground">Nobody by that name.</p>}
          <FieldIssue id="job-person-issue" message={choice.userId ? undefined : channelIssue} />
        </div>
      )}
      {options.allowed && choice.kind === "slack" && (
        <div className="space-y-1.5">
          <Label htmlFor="job-channel">Channel</Label>
          <Input
            id="job-channel"
            value={choice.channel}
            onChange={(e) => onChange({ kind: "slack", channel: e.target.value })}
            {...invalidProps("job-channel", channelIssue)}
          />
          <FieldIssue id="job-channel-issue" message={channelIssue} />
        </div>
      )}
    </div>
  );
}
