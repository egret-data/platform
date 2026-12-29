import { useEffect, useMemo, useState } from "react";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import {
  PRESENCE_INK,
  presenceColorVar,
  usePresenceAnnouncement,
  type PresenceEntry,
  type PresenceRosterPerson,
  type PresenceStore,
} from "./presenceStore";

const MAX_AVATARS = 5;

export interface PresenceAvatarsProps {
  store: PresenceStore | null;
  /** Who is here (from `usePresenceRoster`); this tab's own client is already left out. */
  roster: readonly PresenceRosterPerson[];
  tabs: readonly { key: string; name: string }[];
  /** The sheet on screen; kept for the caller's convenience and the list's wording. */
  activeTab?: string;
  /** Go to a person's current cell or object (read from the store at click time). */
  onGoTo: (entry: PresenceEntry) => void;
}

/** One or two letters for an avatar, from the person's display name. */
export function presenceInitials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  const first = parts[0]!.charAt(0);
  const last = parts.length === 1 ? "" : parts[parts.length - 1]!.charAt(0);
  return `${first}${last}`.toUpperCase();
}

function avatarText(person: PresenceRosterPerson): string {
  return person.myOtherTab ? "Y" : presenceInitials(person.name);
}

/**
 * Who else is on this workbook: up to five avatars and a count in one tab stop, opening a list of names, sheets and
 * "editing"/"viewing". Names are text (React escapes them), colour is not the only sign, and a screen reader hears
 * joins and leaves in a quiet live region at most once in ten seconds — never cursor moves.
 */
export function PresenceAvatars({ store, roster, tabs, onGoTo }: PresenceAvatarsProps) {
  const announcement = usePresenceAnnouncement(store);
  const [open, setOpen] = useState(false);
  const tabNames = useMemo(() => new Map(tabs.map(t => [t.key, t.name] as const)), [tabs]);
  useEffect(() => {
    if (roster.length === 0 && open) setOpen(false);
  }, [roster.length, open]);
  if (store === null) return null;

  const shown = roster.slice(0, MAX_AVATARS);
  const extra = roster.length - MAX_AVATARS;
  const tabName = (key: string | null): string => (key === null ? "Not on a sheet" : (tabNames.get(key) ?? "Another sheet"));
  const go = (client: string) => {
    const entry = store.current(client);
    setOpen(false);
    if (entry !== null) onGoTo(entry);
  };

  return (
    <div data-name="presence-avatars" className="flex items-center">
      <div role="status" aria-live="polite" data-name="presence-announce" className="sr-only">
        <span key={announcement.seq}>{announcement.text}</span>
      </div>
      {roster.length > 0 && (
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger asChild>
            <button
              type="button"
              aria-label={roster.length === 1 ? "1 person here" : `${roster.length} people here`}
              aria-haspopup="dialog"
              className="inline-flex h-7 items-center gap-1 rounded-md px-1 hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring data-[state=open]:bg-muted"
            >
              {shown.map(person => (
                <span
                  key={person.client}
                  data-presence-avatar={person.client}
                  title={`${person.name} (${person.status})`}
                  aria-hidden="true"
                  className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full border-2 border-background text-xs font-medium"
                  style={{ backgroundColor: presenceColorVar(person.color), color: PRESENCE_INK }}
                >
                  {avatarText(person)}
                </span>
              ))}
              {extra > 0 && (
                <span
                  data-name="presence-more"
                  className="inline-flex h-6 min-w-6 items-center justify-center rounded-full border border-border bg-muted px-1 text-xs font-medium text-muted-foreground max-sm:hidden"
                >
                  +{extra}
                </span>
              )}
            </button>
          </PopoverTrigger>
          <PopoverContent align="start" sideOffset={4} className="w-72 p-1">
            <ul role="list" aria-label="People here" className="max-h-64 overflow-y-auto">
              {roster.map(person => (
                <li key={person.client}>
                  <button
                    type="button"
                    data-presence-person={person.client}
                    onClick={() => go(person.client)}
                    className="flex w-full items-start gap-2 rounded px-2 py-1.5 text-left hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <span
                      aria-hidden="true"
                      className="mt-0.5 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-xs font-medium"
                      style={{ backgroundColor: presenceColorVar(person.color), color: PRESENCE_INK }}
                    >
                      {avatarText(person)}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm font-medium">{person.name}</span>
                      <span className="block truncate text-xs text-muted-foreground">
                        {tabName(person.tab)} · {person.status === "editing" ? "editing" : "viewing"}
                      </span>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </PopoverContent>
        </Popover>
      )}
    </div>
  );
}
