import type { DbtPipelineIssue } from "@/api/generated/model";
import { useSecrets } from "@/api/secrets";
import { pickableSecrets } from "@/lib/systemSecrets";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { issueText, setNotifyChannel } from "./editorModel";

export type NotifyChannel = "email" | "slack" | "webhook";

export interface NotifyFieldsProps {
  params: Record<string, unknown>;
  locked: boolean;
  issues: DbtPipelineIssue[];
  ws: string;
  onParams: (next: Record<string, unknown>) => void;
}

const str = (v: unknown) => (typeof v === "string" ? v : "");
const NONE = "__none__";

/** The notify step's params: one channel target at a time, message, and when to send. */
export function NotifyFields({ params: p, locked, issues, ws, onParams }: NotifyFieldsProps) {
  const secrets = useSecrets(ws);
  const rawChannel = str(p.channel);
  const channel: NotifyChannel = rawChannel === "slack" || rawChannel === "webhook" ? rawChannel : "email";
  const rawWhen = str(p.when);
  const when = rawWhen === "success" || rawWhen === "always" ? rawWhen : "failure";
  const message = str(p.message);
  const secretValue = str(p.secret);
  const secretNames = pickableSecrets(secrets.data ?? []).map((s) => s.name);

  const issueFor = (key: string) => issues.find((i) => i.path.endsWith(`.params.${key}`));
  const issueLine = (key: string) => {
    const issue = issueFor(key);
    return issue ? issueText(issue) : null;
  };
  const set = (key: string, value: unknown) => {
    const next = { ...p };
    if (value === "" || value === undefined) delete next[key];
    else next[key] = value;
    onParams(next);
  };
  const describedBy = (key: string) => (issueFor(key) ? `f-${key}-msg` : undefined);
  const secretDescribedBy = [issueFor("secret") ? "f-secret-msg" : null, secrets.isError ? "f-secret-hint" : null].filter(Boolean).join(" ") || undefined;

  return (
    <div className="space-y-4">
      <div className="space-y-1.5">
        <Label htmlFor="f-channel">Channel</Label>
        <Select value={channel} disabled={locked} onValueChange={(v) => onParams(setNotifyChannel(p, v))}>
          <SelectTrigger id="f-channel" aria-invalid={!!issueFor("channel") || undefined} aria-describedby={describedBy("channel")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="email">Email</SelectItem>
            <SelectItem value="slack">Slack</SelectItem>
            <SelectItem value="webhook">Webhook</SelectItem>
          </SelectContent>
        </Select>
        {issueLine("channel") ? <p id="f-channel-msg" className="text-xs text-destructive">{issueLine("channel")}</p> : null}
      </div>

      {channel === "email" || channel === "slack" ? (
        <div className="space-y-1.5">
          <Label htmlFor="f-to">{channel === "email" ? "To" : "Slack channel"}</Label>
          <Input
            id="f-to"
            value={str(p.to)}
            disabled={locked}
            placeholder={channel === "slack" ? "#data-alerts" : undefined}
            className="font-mono text-xs"
            aria-invalid={!!issueFor("to") || undefined}
            aria-describedby={describedBy("to")}
            onChange={(e) => set("to", e.target.value)}
          />
          {issueLine("to") ? <p id="f-to-msg" className="text-xs text-destructive">{issueLine("to")}</p> : null}
        </div>
      ) : null}

      {channel === "webhook" ? (
        <>
          <div className="space-y-1.5">
            <Label htmlFor="f-url">URL</Label>
            <Input
              id="f-url"
              value={str(p.url)}
              disabled={locked}
              placeholder="https://hooks.example.com/…"
              className="font-mono text-xs"
              aria-invalid={!!issueFor("url") || undefined}
              aria-describedby={describedBy("url")}
              onChange={(e) => set("url", e.target.value)}
            />
            {issueLine("url") ? <p id="f-url-msg" className="text-xs text-destructive">{issueLine("url")}</p> : null}
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="f-secret">Signing secret</Label>
            {secrets.isError ? (
              <>
                <Input
                  id="f-secret"
                  value={secretValue}
                  disabled={locked}
                  placeholder="PAGER_SIGNING_KEY"
                  className="font-mono text-xs"
                  aria-invalid={!!issueFor("secret") || undefined}
                  aria-describedby={secretDescribedBy}
                  onChange={(e) => set("secret", e.target.value)}
                />
                {issueLine("secret") ? <p id="f-secret-msg" className="text-xs text-destructive">{issueLine("secret")}</p> : null}
                <p id="f-secret-hint" className="text-xs text-muted-foreground">The name of a workspace secret.</p>
              </>
            ) : (
              <>
                <Select value={secretValue || NONE} disabled={locked || secrets.isLoading} onValueChange={(v) => set("secret", v === NONE ? "" : v)}>
                  <SelectTrigger id="f-secret" className="w-full" aria-invalid={!!issueFor("secret") || undefined} aria-describedby={describedBy("secret")}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE}>None</SelectItem>
                    {secretValue && !secretNames.includes(secretValue) ? <SelectItem value={secretValue}>{secretValue}</SelectItem> : null}
                    {secretNames.map((name) => <SelectItem key={name} value={name}>{name}</SelectItem>)}
                  </SelectContent>
                </Select>
                {issueLine("secret") ? <p id="f-secret-msg" className="text-xs text-destructive">{issueLine("secret")}</p> : null}
              </>
            )}
          </div>
        </>
      ) : null}

      <div className="space-y-1.5">
        <Label htmlFor="f-when">When</Label>
        <Select value={when} disabled={locked} onValueChange={(v) => set("when", v === "failure" ? "" : v)}>
          <SelectTrigger id="f-when" aria-invalid={!!issueFor("when") || undefined} aria-describedby={describedBy("when")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="failure">On failure</SelectItem>
            <SelectItem value="success">On success</SelectItem>
            <SelectItem value="always">Always</SelectItem>
          </SelectContent>
        </Select>
        {issueLine("when") ? <p id="f-when-msg" className="text-xs text-destructive">{issueLine("when")}</p> : null}
      </div>

      <div className="space-y-1.5">
        <Label htmlFor="f-message">Message</Label>
        <Textarea
          id="f-message"
          value={message}
          disabled={locked}
          rows={3}
          className="font-mono text-xs"
          aria-invalid={!!issueFor("message") || message.length > 2000 || undefined}
          aria-describedby="f-message-msg"
          onChange={(e) => set("message", e.target.value)}
        />
        <p id="f-message-msg" className={message.length > 2000 || issueFor("message") ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
          {issueLine("message") ? `${issueLine("message")} ` : ""}
          {message.length > 2000 ? `This message is ${message.length} characters. The limit is 2000 characters.` : `${message.length} / 2000 characters`}
        </p>
      </div>
    </div>
  );
}
