import { useState, type ReactNode } from "react";
import { Check, ChevronDown, Search } from "lucide-react";
import type { DbtPlanningIssueType, DbtPlanningLabel, DbtPlanningMilestoneRef, DbtPlanningPerson } from "@/api/generated/model";
import { DbtPlanningIssueType as ISSUE_TYPES } from "@/api/generated/model";
import { usePlanningPeople } from "@/api/planning";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { hasTerm, toggleTerm } from "./searchTerms";
import { LabelChip, PersonAvatar, TypeBadge } from "./IssueBadges";

/** The five menus in the list's head: Author, Labels, Milestones, Assignees, Types. */
export function FilterMenus({
  ws,
  q,
  onChange,
  labels,
  milestones,
  people,
  onEditLabels,
}: {
  ws: string;
  q: string;
  onChange: (q: string) => void;
  labels: readonly DbtPlanningLabel[];
  milestones: readonly DbtPlanningMilestoneRef[];
  people: readonly DbtPlanningPerson[];
  onEditLabels?: () => void;
}) {
  const types = Object.values(ISSUE_TYPES) as DbtPlanningIssueType[];
  const pick = (key: string, value: string, many = false) => onChange(toggleTerm(q, key, value, many));

  return (
    <>
      <PeopleFilterMenu
        ws={ws}
        name="Author"
        title="Filter by author"
        align="start"
        q={q}
        keyName="author"
        people={people}
        onChange={onChange}
      />

      <FilterMenu name="Labels" title="Filter by label" align="start" empty={labels.length === 0 && !onEditLabels}>
        {(close) => (
          <>
            {labels.map((label) => (
              <DropdownMenuCheckboxItem
                key={label.id}
                checked={hasTerm(q, "label", label.name)}
                onCheckedChange={() => {
                  pick("label", label.name, true);
                  close();
                }}
              >
                <LabelChip label={label} />
              </DropdownMenuCheckboxItem>
            ))}
            {onEditLabels ? (
              <>
                {labels.length > 0 ? <DropdownMenuSeparator /> : null}
                <DropdownMenuItem
                  onSelect={() => {
                    close();
                    onEditLabels();
                  }}
                >
                  Edit labels
                </DropdownMenuItem>
              </>
            ) : null}
          </>
        )}
      </FilterMenu>

      <FilterMenu name="Milestones" title="Filter by milestone" align="end" empty={milestones.length === 0}>
        {(close) =>
          milestones.map((milestone) => (
            <DropdownMenuCheckboxItem
              key={milestone.id}
              checked={hasTerm(q, "milestone", milestone.title)}
              onCheckedChange={() => {
                pick("milestone", milestone.title);
                close();
              }}
            >
              {milestone.title}
            </DropdownMenuCheckboxItem>
          ))
        }
      </FilterMenu>

      <PeopleFilterMenu
        ws={ws}
        name="Assignees"
        title="Filter by assignee"
        align="end"
        q={q}
        keyName="assignee"
        people={people}
        onChange={onChange}
      />

      <FilterMenu name="Types" title="Filter by type" align="end" empty={types.length === 0}>
        {(close) =>
          types.map((type) => (
            <DropdownMenuCheckboxItem
              key={type}
              checked={hasTerm(q, "type", type)}
              onCheckedChange={() => {
                pick("type", type);
                close();
              }}
            >
              <TypeBadge type={type} />
            </DropdownMenuCheckboxItem>
          ))
        }
      </FilterMenu>
    </>
  );
}

function displayName(person: DbtPlanningPerson): string {
  return person.display_name?.trim() || "Deleted user";
}

/** A shared name or a name that cannot be one search term writes the person's id instead. */
function personTerm(person: DbtPlanningPerson, people: readonly DbtPlanningPerson[]): string {
  const shared =
    person.hint !== null || people.some((p) => p.id !== person.id && p.display_name === person.display_name);
  const name = displayName(person);
  const unbreakable = !name || /[\s@,"]/u.test(name);
  return shared || unbreakable ? person.id : name;
}

function personSelected(q: string, key: string, person: DbtPlanningPerson, people: readonly DbtPlanningPerson[]): boolean {
  return hasTerm(q, key, personTerm(person, people)) || hasTerm(q, key, person.display_name) || hasTerm(q, key, person.id);
}

function PersonOption({ person }: { person: DbtPlanningPerson }) {
  return (
    <span className="flex min-w-0 items-center gap-2">
      <PersonAvatar person={person} decorative />
      <span className="truncate">{person.display_name}</span>
      {person.hint ? <span className="ml-auto text-xs text-muted-foreground">{person.hint}</span> : null}
    </span>
  );
}

function PeopleFilterMenu({
  ws,
  name,
  title,
  align,
  q,
  keyName,
  people,
  onChange,
}: {
  ws: string;
  name: string;
  title: string;
  align: "start" | "end";
  q: string;
  keyName: "author" | "assignee";
  people: readonly DbtPlanningPerson[];
  onChange: (q: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const term = search.trim();
  const found = usePlanningPeople(ws, term, open && term.length > 0);
  const options = term ? found.data?.people ?? [] : people;

  const change = (person: DbtPlanningPerson) => {
    onChange(toggleTerm(q, keyName, personTerm(person, found.data?.people ?? people)));
    setOpen(false);
    setSearch("");
  };

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (!next) setSearch("");
      }}
    >
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="gap-1 px-1 text-muted-foreground hover:text-foreground"
        >
          <span>{name}</span>
          <ChevronDown aria-hidden="true" className="size-3.5" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align={align} className="w-72 p-2">
        <div className="grid gap-2 border-b border-border pb-2">
          <p className="text-sm font-semibold">{title}</p>
          <div className="relative">
            <Search aria-hidden="true" className="pointer-events-none absolute left-2 top-2.5 size-3.5 text-muted-foreground" />
            <Input
              aria-label="Search people"
              placeholder="Search people"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              className="h-8 pl-7"
            />
          </div>
        </div>
        <div role="menu" className="mt-1 max-h-64 overflow-y-auto">
          {options.length === 0 ? (
            <p className="px-2 py-3 text-sm text-muted-foreground">
              {term && found.isFetching ? "Searching…" : "Nothing to choose"}
            </p>
          ) : (
            options.map((person) => {
              const checked = personSelected(q, keyName, person, options);
              return (
                <button
                  key={person.id}
                  type="button"
                  role="menuitemcheckbox"
                  aria-checked={checked}
                  onClick={() => change(person)}
                  className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                >
                  <Check aria-hidden="true" className={checked ? "size-3.5 shrink-0 opacity-100" : "size-3.5 shrink-0 invisible"} />
                  <PersonOption person={person} />
                </button>
              );
            })
          )}
        </div>
      </PopoverContent>
    </Popover>
  );
}

function FilterMenu({
  name,
  title,
  align,
  empty,
  children,
}: {
  name: string;
  title: string;
  align: "start" | "end";
  empty: boolean;
  children: (close: () => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="gap-1 px-1 text-muted-foreground hover:text-foreground"
        >
          <span>{name}</span>
          <ChevronDown aria-hidden="true" className="size-3.5" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align={align} className="max-h-72 w-72 overflow-y-auto">
        <DropdownMenuLabel className="border-b border-border px-3 py-2 text-sm font-semibold">{title}</DropdownMenuLabel>
        {empty ? (
          <p className="px-3 py-3 text-sm text-muted-foreground">Nothing to choose</p>
        ) : (
          children(close)
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
