import { useMemo, useState } from "react";
import { AtSign } from "lucide-react";
import { Link } from "react-router-dom";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { Button } from "@/components/ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";
import { createMentionsClient, useMentions, type MentionsClient } from "./useMentions";

export interface MentionsMenuProps {
  ws: string;
  /** For tests; the page uses the generated client. */
  client?: MentionsClient;
}

/**
 * The Mentions entry of the Sheets page (spec §7.4, §10): a button with the unread count and a list of who mentioned the
 * person where and when. Never the comment's text or cell: the list says only what the mail says. Opening one marks that
 * one as read and goes to `…/sheets/{id}?comment={thread}`. No mentions on the server (501, a wrong answer): nothing.
 */
export function MentionsMenu({ ws, client }: MentionsMenuProps) {
  const api = useMemo(() => client ?? createMentionsClient(ws), [client, ws]);
  const mentions = useMentions(api);
  const [open, setOpen] = useState(false);
  // Nothing on the server (501, 404, a wrong answer), or nothing for this person yet: no button.
  if (mentions.status === "unavailable" || mentions.status === "loading") return null;
  if (mentions.status === "ready" && mentions.items.length === 0 && mentions.unread === 0) return null;
  const label = mentions.unread > 0 ? `Mentions, ${mentions.unread} unread` : "Mentions";
  const badge = mentions.unread > 99 ? "99+" : String(mentions.unread);

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="outline" aria-label={label} className="relative gap-1.5" data-name="mentions-button">
          <AtSign className="h-4 w-4" aria-hidden />
          <span>Mentions</span>
          {mentions.unread > 0 && (
            <span aria-hidden className="ml-0.5 rounded-full bg-primary px-1.5 text-xs font-semibold leading-5 text-primary-foreground">
              {badge}
            </span>
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 p-0" data-name="mentions-list">
        <h2 className="border-b px-3 py-2 text-sm font-semibold">Mentions</h2>
        {mentions.status === "error" && mentions.items.length === 0 ? (
          <p role="alert" className="px-3 py-3 text-sm text-destructive">
            Mentions could not be loaded.
          </p>
        ) : mentions.items.length === 0 ? (
          <p className="px-3 py-3 text-sm text-muted-foreground">No one has mentioned you yet.</p>
        ) : (
          <ul className="max-h-80 overflow-y-auto py-1">
            {mentions.items.map(m => {
              const what = `${m.author.name} mentioned you in ${m.workbook.name}`;
              return (
                <li key={m.comment}>
                  <Link
                    to={`/explore/${encodeURIComponent(ws)}/sheets/${encodeURIComponent(m.workbook.id)}?comment=${encodeURIComponent(m.thread)}`}
                    aria-label={m.read ? what : `Unread: ${what}`}
                    className={cn("flex items-start gap-2 px-3 py-2 text-sm outline-none hover:bg-muted focus-visible:bg-muted", !m.read && "font-medium")}
                    onClick={() => {
                      mentions.markRead(m);
                      setOpen(false);
                    }}
                  >
                    <span aria-hidden className={cn("mt-1.5 h-2 w-2 shrink-0 rounded-full", m.read ? "bg-transparent" : "bg-primary")} />
                    <span className="min-w-0 flex-1">
                      <span className="block break-words">
                        {m.author.name}
                        <span className="font-normal text-muted-foreground"> mentioned you in </span>
                        {m.workbook.name}
                      </span>
                      <RelativeTime iso={m.at} className="block text-xs font-normal text-muted-foreground" />
                    </span>
                  </Link>
                </li>
              );
            })}
          </ul>
        )}
        {mentions.next !== null && (
          <div className="border-t p-2">
            <Button type="button" size="sm" variant="ghost" className="w-full" onClick={() => void mentions.loadMore()}>
              Load more
            </Button>
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}
