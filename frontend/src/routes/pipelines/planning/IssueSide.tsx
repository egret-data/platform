import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { Check, ChevronDown, Circle, Columns3, Settings } from "lucide-react";
import type {
  DbtPlanningIssueDetail,
  DbtPlanningIssueType,
  DbtPlanningLabel,
  DbtPlanningMilestoneRef,
  DbtPlanningPerson,
  DbtPlanningStatus,
  DbtPlanningUpdateIssue,
} from "@/api/generated/model";
import { DbtPlanningIssueType as ISSUE_TYPES } from "@/api/generated/model";
import { useMe } from "@/api/hooks";
import {
  useCreatePlanningLabel,
  usePlanningBoard,
  usePlanningIssues,
  usePlanningLabels,
  usePlanningMilestones,
  usePlanningPeople,
} from "@/api/planning";
import { Button } from "@/components/ui/button";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";
import { LabelChip, PersonAvatar, StateIcon, SubIssueProgress, TypeBadge } from "./IssueBadges";
import { DevelopmentBlock } from "./DevelopmentBlock";
import { LabelsDialog } from "./LabelsDialog";
import { MilestoneDialog } from "./MilestoneDialog";
import { toggleTerm } from "./searchTerms";
import {
  STATUS_LABEL,
  boardPath,
  issuePath,
  issuesPath,
  labelName,
  milestoneTitle,
  personName,
  planErrorMessage,
} from "./planUi";

const STATUS_DOT: Record<DbtPlanningStatus, string> = {
  todo: "text-success",
  in_progress: "text-highlight",
  in_review: "text-issue-review",
  done: "text-muted-foreground",
};

function Picker({
  trigger,
  header,
  children,
}: {
  trigger: ReactNode;
  header?: (close: () => void) => ReactNode;
  children: (close: () => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent align="end" className="w-72 p-2">
        {header ? <div className="mb-2 border-b border-border pb-2">{header(close)}</div> : null}
        <div role="menu" className="max-h-72 overflow-y-auto">
          {children(close)}
        </div>
      </PopoverContent>
    </Popover>
  );
}

function GearPicker({
  label,
  header,
  children,
}: {
  label: string;
  header?: (close: () => void) => ReactNode;
  children: (close: () => void) => ReactNode;
}) {
  return (
    <Picker
      header={header}
      trigger={
        <IconButton aria-label={label}>
          <Settings aria-hidden="true" className="size-3.5" />
        </IconButton>
      }
    >
      {children}
    </Picker>
  );
}

function Option({
  checked,
  role = "menuitemcheckbox",
  onClick,
  children,
}: {
  checked: boolean;
  role?: "menuitemcheckbox" | "menuitemradio" | "menuitem";
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      role={role}
      aria-checked={role === "menuitem" ? undefined : checked}
      onClick={onClick}
      className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      {role !== "menuitem" ? (
        <Check aria-hidden="true" className={cn("size-3.5 shrink-0", checked ? "opacity-100" : "invisible")} />
      ) : null}
      {children}
    </button>
  );
}

function PersonOption({ person }: { person: DbtPlanningPerson }) {
  return (
    <span className="flex min-w-0 items-center gap-2">
      <PersonAvatar person={person} decorative />
      <span className="truncate">{personName(person)}</span>
      {person.hint ? <span className="ml-auto text-xs text-muted-foreground">{person.hint}</span> : null}
    </span>
  );
}

function SideSection({
  name,
  menu,
  error,
  children,
}: {
  name: string;
  menu?: ReactNode;
  error?: string | null;
  children: ReactNode;
}) {
  return (
    <section data-name={name} className="border-b border-border py-3 last:border-0">
      <div className="flex items-center justify-between text-xs font-semibold text-muted-foreground">
        <h2>{name}</h2>
        {menu}
      </div>
      <div className="mt-2 grid gap-2 text-sm">
        {children}
        {error ? (
          <p role="alert" className="text-xs text-destructive">
            {error}
          </p>
        ) : null}
      </div>
    </section>
  );
}

export function IssueSide({
  ws,
  issue,
  canEdit,
  patch,
}: {
  ws: string;
  issue: DbtPlanningIssueDetail;
  canEdit: boolean;
  patch: (data: DbtPlanningUpdateIssue) => Promise<unknown>;
}) {
  const me = useMe();
  const labelsQ = usePlanningLabels(ws);
  const milestonesQ = usePlanningMilestones(ws, "all");
  const peopleQ = usePlanningPeople(ws, "");
  const boardQ = usePlanningBoard(ws);
  const issuesQ = usePlanningIssues(ws, "", canEdit);
  const createLabel = useCreatePlanningLabel(ws);

  const [error, setError] = useState<{ field: string; text: string } | null>(null);
  const [labelsDialog, setLabelsDialog] = useState(false);
  const [milestoneDialog, setMilestoneDialog] = useState(false);
  const [labelQuery, setLabelQuery] = useState("");
  const [assigneeQuery, setAssigneeQuery] = useState("");
  const foundPeople = usePlanningPeople(ws, assigneeQuery.trim(), canEdit && assigneeQuery.trim().length > 0);

  const labels = labelsQ.data?.items ?? [];
  const milestones = milestonesQ.data?.items ?? [];
  const people = peopleQ.data?.people ?? [];
  const assigneeChoices = assigneeQuery.trim() ? foundPeople.data?.people ?? [] : people;
  const issueChoices = issuesQ.data?.pages.flatMap((page) => page.items) ?? [];

  const run = async (field: string, data: DbtPlanningUpdateIssue): Promise<boolean> => {
    setError(null);
    try {
      await patch(data);
      return true;
    } catch (e) {
      setError({ field, text: planErrorMessage(e, "Could not save the issue. Try again.") });
      return false;
    }
  };

  const assigneeIds = issue.assignees.map((p) => p.id);
  const toggleAssignee = (person: DbtPlanningPerson) => {
    if (assigneeIds.includes(person.id)) {
      void run("assignees", { assignees: assigneeIds.filter((id) => id !== person.id) });
    } else if (assigneeIds.length >= 10) {
      setError({ field: "assignees", text: "An issue can have at most 10 assignees." });
    } else {
      void run("assignees", { assignees: [...assigneeIds, person.id] });
    }
  };

  const assignYourself = async () => {
    let id = me.data?.user_id;
    if (!id) {
      const fresh = await me.refetch();
      id = fresh.data?.user_id;
    }
    if (!id) {
      setError({ field: "assignees", text: "Your account is still loading. Try again." });
      return;
    }
    await run("assignees", { assignees: [id] });
  };

  const labelIds = issue.labels.map((l) => l.id);
  const toggleLabel = (label: DbtPlanningLabel) => {
    if (labelIds.includes(label.id)) {
      void run("labels", { labels: labelIds.filter((id) => id !== label.id) });
    } else if (labelIds.length >= 20) {
      setError({ field: "labels", text: "An issue can have at most 20 labels." });
    } else {
      void run("labels", { labels: [...labelIds, label.id] });
    }
  };

  const createAndApplyLabel = async (close: () => void) => {
    const name = labelQuery.trim();
    if (!name) return;
    if (labelIds.length >= 20) {
      setError({ field: "labels", text: "An issue can have at most 20 labels." });
      close();
      return;
    }
    setError(null);
    try {
      const response = await createLabel.mutateAsync({ workspace: ws, data: { name } });
      const created = (response as { data?: DbtPlanningLabel }).data;
      if (!created?.id) throw new Error("The created label was missing.");
      await run("labels", { labels: [...labelIds, created.id] });
      setLabelQuery("");
      close();
    } catch (e) {
      setError({ field: "labels", text: planErrorMessage(e, "Could not create the label. Try again.") });
      close();
    }
  };

  const typedLabel = labelQuery.trim();
  const filteredLabels = typedLabel
    ? labels.filter((l) => labelName(l).toLowerCase().includes(typedLabel.toLowerCase()))
    : labels;
  const labelExists = labels.some((l) => labelName(l).toLowerCase() === typedLabel.toLowerCase());

  const toggleType = (type: DbtPlanningIssueType) => {
    void run("type", { type: issue.type === type ? null : type });
  };

  const toggleMilestone = (milestone: DbtPlanningMilestoneRef) => {
    void run("milestone", { milestone: issue.milestone?.id === milestone.id ? null : milestone.id });
  };

  const parentId = issue.parent?.number ?? null;
  const choiceByNumber = new Map(issueChoices.map((choice) => [choice.number, choice]));
  const excludedParents = new Set<number>();
  const descendants = [issue.number, ...issue.children.map((child) => child.number)];
  const walked = new Set<number>();
  while (descendants.length > 0) {
    const number = descendants.shift()!;
    if (walked.has(number)) continue;
    walked.add(number);
    excludedParents.add(number);
    for (const choice of issueChoices) {
      if (choice.parent === number) descendants.push(choice.number);
    }
  }
  // Ancestors above the current parent would make a cycle; the server decides again.
  let ancestor = parentId !== null ? choiceByNumber.get(parentId)?.parent ?? null : null;
  while (ancestor !== null && !excludedParents.has(ancestor)) {
    excludedParents.add(ancestor);
    ancestor = choiceByNumber.get(ancestor)?.parent ?? null;
  }
  const parentChoices = issueChoices.filter(
    (choice) => !excludedParents.has(choice.number) || choice.number === parentId,
  );
  const toggleParent = (number: number) => {
    if (number === parentId) return;
    void run("relationships", { parent: number });
  };

  return (
    <div>
      <SideSection
        name="Assignees"
        error={error?.field === "assignees" ? error.text : null}
        menu={
          canEdit ? (
            <GearPicker
              label="Edit assignees"
              header={() => (
                <div className="grid gap-1">
                  <Label htmlFor="issue-assignee-search" className="sr-only">
                    Search people
                  </Label>
                  <Input
                    id="issue-assignee-search"
                    aria-label="Search people"
                    placeholder="Search people"
                    value={assigneeQuery}
                    onChange={(event) => setAssigneeQuery(event.target.value)}
                  />
                </div>
              )}
            >
              {(close) => (
                <>
                  <p className="border-b border-border px-2 py-2 text-xs font-semibold text-muted-foreground">
                    Assign up to 10 people
                  </p>
                  {assigneeChoices.length === 0 ? (
                    <p className="px-2 py-3 text-sm text-muted-foreground">
                      {assigneeQuery.trim() && foundPeople.isFetching ? "Searching…" : "Nothing to choose"}
                    </p>
                  ) : (
                    assigneeChoices.map((person) => (
                      <Option
                        key={person.id}
                        checked={assigneeIds.includes(person.id)}
                        onClick={() => {
                          toggleAssignee(person);
                          setAssigneeQuery("");
                          close();
                        }}
                      >
                        <PersonOption person={person} />
                      </Option>
                    ))
                  )}
                </>
              )}
            </GearPicker>
          ) : undefined
        }
      >
        {issue.assignees.length > 0 ? (
          issue.assignees.map((person) => (
            <span key={person.id} className="flex items-center gap-2 font-semibold">
              <PersonAvatar person={person} decorative />
              <span>{personName(person)}</span>
            </span>
          ))
        ) : (
          <span className="text-muted-foreground">
            No one
            {canEdit ? (
              <>
                {" — "}
                <button
                  type="button"
                  className="font-medium text-primary underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                  onClick={() => void assignYourself()}
                >
                  Assign yourself
                </button>
              </>
            ) : null}
          </span>
        )}
      </SideSection>

      <SideSection
        name="Labels"
        error={error?.field === "labels" ? error.text : null}
        menu={
          canEdit ? (
            <GearPicker
              label="Edit labels"
              header={(close) => (
                <div className="grid gap-2">
                  <div className="grid gap-1">
                    <Label htmlFor="issue-label-search" className="sr-only">
                      Find or create a label
                    </Label>
                    <Input
                      id="issue-label-search"
                      placeholder="Find or create a label"
                      value={labelQuery}
                      onChange={(event) => setLabelQuery(event.target.value)}
                      onKeyDown={(event) => {
                        if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
                        event.preventDefault();
                        if (typedLabel && !labelExists) void createAndApplyLabel(() => {});
                      }}
                    />
                  </div>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="justify-start px-2"
                    onClick={() => {
                      close();
                      setLabelsDialog(true);
                    }}
                  >
                    Edit labels
                  </Button>
                </div>
              )}
            >
              {(close) => (
                <>
                  <p className="border-b border-border px-2 py-2 text-xs font-semibold text-muted-foreground">
                    Apply labels to this issue
                  </p>
                  {filteredLabels.map((label) => (
                    <Option
                      key={label.id}
                      checked={labelIds.includes(label.id)}
                      onClick={() => {
                        toggleLabel(label);
                        close();
                      }}
                    >
                      <LabelChip label={label} />
                    </Option>
                  ))}
                  {typedLabel && !labelExists ? (
                    <Option
                      role="menuitem"
                      checked={false}
                      onClick={() => void createAndApplyLabel(close)}
                    >
                      Create label "{typedLabel}"
                    </Option>
                  ) : null}
                  {filteredLabels.length === 0 && (!typedLabel || labelExists) ? (
                    <p className="px-2 py-3 text-sm text-muted-foreground">Nothing to choose</p>
                  ) : null}
                </>
              )}
            </GearPicker>
          ) : undefined
        }
      >
        {issue.labels.length > 0 ? (
          <span className="flex flex-wrap gap-1">
            {issue.labels.map((label) => (
              <LabelChip key={label.id} label={label} />
            ))}
          </span>
        ) : (
          <span className="text-muted-foreground">No labels</span>
        )}
      </SideSection>

      <SideSection
        name="Type"
        error={error?.field === "type" ? error.text : null}
        menu={
          canEdit ? (
            <GearPicker label="Edit type">
              {(close) => (
                <>
                  <p className="border-b border-border px-2 py-2 text-xs font-semibold text-muted-foreground">
                    Set issue type
                  </p>
                  {(Object.values(ISSUE_TYPES) as DbtPlanningIssueType[]).map((type) => (
                    <Option
                      key={type}
                      checked={issue.type === type}
                      onClick={() => {
                        toggleType(type);
                        close();
                      }}
                    >
                      <TypeBadge type={type} />
                    </Option>
                  ))}
                </>
              )}
            </GearPicker>
          ) : undefined
        }
      >
        {issue.type ? (
          <span className="justify-self-start">
            <TypeBadge type={issue.type} />
          </span>
        ) : (
          <span className="text-muted-foreground">No type</span>
        )}
      </SideSection>

      <SideSection name="Projects">
        <div className="grid gap-2 rounded-md border border-border p-2">
          {boardQ.isError ? (
            <div className="grid gap-2">
              <p role="alert" className="text-xs text-destructive">
                Could not load the board.
              </p>
              <Button type="button" size="sm" variant="outline" onClick={() => void boardQ.refetch()}>
                Retry
              </Button>
            </div>
          ) : boardQ.data ? (
            <Link to={boardPath(ws)} className="inline-flex items-center gap-1.5 font-semibold hover:underline">
              <Columns3 aria-hidden="true" className="size-3.5" />
              {boardQ.data.name}
            </Link>
          ) : (
            <Skeleton className="h-5 w-32" />
          )}
          <div className="flex items-center justify-between gap-2">
            <span className="text-muted-foreground">Status</span>
            {canEdit ? (
              <Picker
                trigger={
                  <Button type="button" variant="ghost" size="sm" className="gap-1.5 px-2 text-foreground">
                    <Circle
                      aria-hidden="true"
                      width={10}
                      height={10}
                      strokeWidth={3}
                      className={STATUS_DOT[issue.status]}
                    />
                    {STATUS_LABEL[issue.status]}
                    <ChevronDown aria-hidden="true" className="size-3.5 text-muted-foreground" />
                  </Button>
                }
              >
                {(close) => (
                  <>
                    <p className="border-b border-border px-2 py-2 text-xs font-semibold text-muted-foreground">
                      Status
                    </p>
                    {(Object.keys(STATUS_LABEL) as DbtPlanningStatus[]).map((status) => (
                      <Option
                        key={status}
                        role="menuitemradio"
                        checked={issue.status === status}
                        onClick={() => {
                          close();
                          if (issue.status !== status) void run("projects", { status });
                        }}
                      >
                        <Circle
                          aria-hidden="true"
                          width={10}
                          height={10}
                          strokeWidth={3}
                          className={STATUS_DOT[status]}
                        />
                        {STATUS_LABEL[status]}
                      </Option>
                    ))}
                  </>
                )}
              </Picker>
            ) : (
              <span className="inline-flex items-center gap-1.5">
                <Circle
                  aria-hidden="true"
                  width={10}
                  height={10}
                  strokeWidth={3}
                  className={STATUS_DOT[issue.status]}
                />
                {STATUS_LABEL[issue.status]}
              </span>
            )}
          </div>
        </div>
      </SideSection>

      <SideSection
        name="Milestone"
        error={error?.field === "milestone" ? error.text : null}
        menu={
          canEdit ? (
            <GearPicker
              label="Edit milestone"
              header={(close) => (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="w-full justify-start px-2"
                  onClick={() => {
                    close();
                    setMilestoneDialog(true);
                  }}
                >
                  New milestone
                </Button>
              )}
            >
              {(close) => (
                <>
                  <p className="border-b border-border px-2 py-2 text-xs font-semibold text-muted-foreground">
                    Set milestone
                  </p>
                  {milestones.length === 0 ? (
                    <p className="px-2 py-3 text-sm text-muted-foreground">Nothing to choose</p>
                  ) : (
                    milestones.map((milestone) => (
                      <Option
                        key={milestone.id}
                        checked={issue.milestone?.id === milestone.id}
                        onClick={() => {
                          toggleMilestone(milestone);
                          close();
                        }}
                      >
                        {milestone.title}
                      </Option>
                    ))
                  )}
                </>
              )}
            </GearPicker>
          ) : undefined
        }
      >
        {issue.milestone ? (
          milestoneTitle(issue.milestone) === "Deleted milestone" ? (
            <span className="text-muted-foreground">Deleted milestone</span>
          ) : (
            <Link
              to={`${issuesPath(ws)}?q=${encodeURIComponent(toggleTerm("is:open", "milestone", issue.milestone.title))}`}
              className="font-semibold hover:underline"
            >
              {milestoneTitle(issue.milestone)}
            </Link>
          )
        ) : (
          <span className="text-muted-foreground">No milestone</span>
        )}
      </SideSection>

      <SideSection
        name="Relationships"
        error={error?.field === "relationships" ? error.text : null}
        menu={
          canEdit ? (
            <GearPicker label="Edit parent">
              {(close) => (
                <>
                  <p className="border-b border-border px-2 py-2 text-xs font-semibold text-muted-foreground">
                    Set parent issue
                  </p>
                  {parentChoices.length === 0 ? (
                    <p className="px-2 py-3 text-sm text-muted-foreground">Nothing to choose</p>
                  ) : (
                    parentChoices.map((choice) => (
                      <Option
                        key={choice.number}
                        checked={parentId === choice.number}
                        onClick={() => {
                          toggleParent(choice.number);
                          close();
                        }}
                      >
                        <StateIcon issue={choice} size={14} />
                        <span className="min-w-0">
                          <span className="block truncate">{choice.title}</span>
                          <span className="block text-xs text-muted-foreground">{choice.key}</span>
                        </span>
                      </Option>
                    ))
                  )}
                  {parentId !== null ? (
                    <Option
                      role="menuitem"
                      checked={false}
                      onClick={() => {
                        close();
                        void run("relationships", { parent: null });
                      }}
                    >
                      Remove parent
                    </Option>
                  ) : null}
                </>
              )}
            </GearPicker>
          ) : undefined
        }
      >
        {issue.parent ? (
          <>
            <span className="text-muted-foreground">Parent issue</span>
            <Link to={issuePath(ws, issue.parent.number)} className="flex items-start gap-2 text-left">
              <StateIcon issue={issue.parent} size={15} />
              <span className="min-w-0 flex-1">
                <span className="font-semibold hover:underline">
                  {issue.parent.title.trim() || "Deleted issue"}
                </span>
                <span className="block text-xs text-muted-foreground">{issue.parent.key}</span>
              </span>
              <SubIssueProgress counts={issue.parent.sub_issues} />
            </Link>
          </>
        ) : (
          <span className="text-muted-foreground">None yet</span>
        )}
      </SideSection>
      <DevelopmentBlock ws={ws} issue={issue} />
      {labelsDialog ? <LabelsDialog ws={ws} onOpenChange={(open) => !open && setLabelsDialog(false)} /> : null}
      {milestoneDialog ? (
        <MilestoneDialog ws={ws} onOpenChange={(open) => !open && setMilestoneDialog(false)} />
      ) : null}
    </div>
  );
}
