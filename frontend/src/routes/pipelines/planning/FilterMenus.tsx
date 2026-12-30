import { useState, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import type { DbtPlanningIssueType, DbtPlanningLabel, DbtPlanningMilestoneRef, DbtPlanningPerson } from "@/api/generated/model";
import { DbtPlanningIssueType as ISSUE_TYPES } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { hasTerm, toggleTerm } from "./searchTerms";
import { LabelChip, PersonAvatar, TypeBadge } from "./IssueBadges";

/** The five menus in the list's head: Author, Labels, Milestones, Assignees, Types. */
export function FilterMenus({
  q,
  onChange,
  labels,
  milestones,
  people,
}: {
  q: string;
  onChange: (q: string) => void;
  labels: readonly DbtPlanningLabel[];
  milestones: readonly DbtPlanningMilestoneRef[];
  people: readonly DbtPlanningPerson[];
}) {
  const types = Object.values(ISSUE_TYPES) as DbtPlanningIssueType[];
  const pick = (key: string, value: string, many = false) => onChange(toggleTerm(q, key, value, many));

  return (
    <>
      <FilterMenu name="Author" title="Filter by author" align="start" empty={people.length === 0}>
        {(close) =>
          people.map((person) => (
            <DropdownMenuCheckboxItem
              key={person.id}
              checked={personSelected(q, "author", person, people)}
              onCheckedChange={() => {
                pick("author", personTerm(person, people));
                close();
              }}
            >
              <PersonOption person={person} />
            </DropdownMenuCheckboxItem>
          ))
        }
      </FilterMenu>

      <FilterMenu name="Labels" title="Filter by label" align="start" empty={labels.length === 0}>
        {(close) =>
          labels.map((label) => (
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
          ))
        }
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

      <FilterMenu name="Assignees" title="Filter by assignee" align="end" empty={people.length === 0}>
        {(close) =>
          people.map((person) => (
            <DropdownMenuCheckboxItem
              key={person.id}
              checked={personSelected(q, "assignee", person, people)}
              onCheckedChange={() => {
                pick("assignee", personTerm(person, people));
                close();
              }}
            >
              <PersonOption person={person} />
            </DropdownMenuCheckboxItem>
          ))
        }
      </FilterMenu>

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

/** A shared name writes the person's id; a unique one writes the display name. */
function personTerm(person: DbtPlanningPerson, people: readonly DbtPlanningPerson[]): string {
  const shared = person.hint !== null || people.some((p) => p.id !== person.id && p.display_name === person.display_name);
  return shared ? person.id : person.display_name;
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
