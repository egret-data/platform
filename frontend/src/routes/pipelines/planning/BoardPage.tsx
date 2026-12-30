import { useEffect, useMemo, useRef, useState } from "react";
import { useParams } from "react-router-dom";
import {
  closestCorners,
  DndContext,
  DragOverlay,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
  type DragCancelEvent,
  type DragEndEvent,
  type DragStartEvent,
  type KeyboardCoordinateGetter,
} from "@dnd-kit/core";
import { Columns3, Pencil } from "lucide-react";
import { ApiError } from "@/api/client";
import { useCreatePlanningIssue, usePlanningBoard, useRenamePlanningBoard } from "@/api/planning";
import type { DbtPlanningBoard, DbtPlanningIssue, DbtPlanningStatus } from "@/api/generated/model";
import type { UniqueIdentifier } from "@dnd-kit/core";
import { PageContainer } from "@/components/layout/PageContainer";
import { PageTitle } from "@/components/layout/PageTitle";
import { StatePage } from "@/components/layout/StatePage";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";
import { pipelinesPath } from "@/lib/pipelinesRoutes";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { BoardColumn } from "./BoardColumn";
import { IssueCardPreview } from "./IssueCard";
import { NewIssueDialog } from "./NewIssueDialog";
import { SearchBox } from "./SearchBox";
import { applyBoardMoves, useBoardMove } from "./useBoardMove";
import { usePlanShortcuts } from "./usePlanShortcuts";
import { useSearch } from "./useSearch";
import { PLAN_READ_REASON, STATUS_LABEL, planErrorMessage, planSearchError } from "./planUi";

const STATUS_ORDER: DbtPlanningStatus[] = ["todo", "in_progress", "in_review", "done"];

type TrackedColumn = { active: UniqueIdentifier; status: DbtPlanningStatus } | null;

/** The columns are chosen with Left and Right; the card jumps to the centre of the next column. */
function makeColumnCoordinates(
  statuses: { current: DbtPlanningStatus[] },
  tracked: { current: TrackedColumn },
): KeyboardCoordinateGetter {
  return (event, { active, context, currentCoordinates }) => {
    if (event.code !== "ArrowLeft" && event.code !== "ArrowRight") return undefined;
    const rects = statuses.current
      .map((status) => ({ status, rect: context.droppableRects.get(status) }))
      .filter((entry): entry is { status: DbtPlanningStatus; rect: NonNullable<typeof entry.rect> } => Boolean(entry.rect));
    if (rects.length === 0 || !context.collisionRect) return undefined;
    const rect = context.collisionRect;
    const centerX = rect.left + rect.width / 2;
    const centerY = rect.top + rect.height / 2;
    let index = -1;
    if (tracked.current && tracked.current.active === active) {
      index = rects.findIndex((entry) => entry.status === tracked.current!.status);
    }
    if (index < 0) {
      index = rects.findIndex((entry) => centerX >= entry.rect.left && centerX <= entry.rect.right);
    }
    if (index < 0) {
      index = rects.reduce(
        (best, entry, i) =>
          Math.abs(entry.rect.left + entry.rect.width / 2 - centerX) <
          Math.abs(rects[best]!.rect.left + rects[best]!.rect.width / 2 - centerX)
            ? i
            : best,
        0,
      );
    }
    const next = event.code === "ArrowRight" ? index + 1 : index - 1;
    if (next < 0 || next >= rects.length) return currentCoordinates;
    tracked.current = { active, status: rects[next]!.status };
    const target = rects[next]!.rect;
    const targetX = target.left + target.width / 2;
    const targetY = target.top + Math.min(target.height / 2, 160);
    return {
      x: currentCoordinates.x + (targetX - centerX),
      y: currentCoordinates.y + (targetY - centerY),
    };
  };
}

function findIssue(board: DbtPlanningBoard | null, number: number): DbtPlanningIssue | undefined {
  if (!board) return undefined;
  for (const column of board.columns) {
    const found = column.items.find((issue) => issue.number === number);
    if (found) return found;
  }
  return undefined;
}

function keyOf(board: DbtPlanningBoard | null, number: number): string {
  return findIssue(board, number)?.key ?? `#${number}`;
}

export default function BoardPage() {
  const ws = useParams().workspace ?? "";
  const can = useWorkspacePermission();
  const canRead = can("dbt:plan:read");
  const canWrite = can("dbt:plan:write");
  const { q, text, setText, commit } = useSearch("");
  const draggingRef = useRef(false);
  const [activeId, setActiveId] = useState<number | null>(null);
  const [announce, setAnnounce] = useState("");
  const boardQ = usePlanningBoard(ws, q, canRead, { dragging: () => draggingRef.current });
  const moves = useBoardMove(ws, q);
  const renameBoard = useRenamePlanningBoard(ws);
  const createIssue = useCreatePlanningIssue(ws);
  const [lastBoard, setLastBoard] = useState<{ ws: string; data: DbtPlanningBoard } | null>(null);
  const [rename, setRename] = useState<{ ws: string; draft: string; error: string | null } | null>(null);
  const [newOpen, setNewOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  usePlanShortcuts({
    newIssue: canRead && canWrite ? () => setNewOpen(true) : undefined,
    search: canRead ? () => searchRef.current?.focus() : undefined,
  });
  const renaming = rename !== null && rename.ws === ws;
  const nameDraft = renaming ? rename.draft : "";
  const nameError = renaming ? rename.error : null;

  const current = boardQ.data;
  if (current && (lastBoard?.ws !== ws || lastBoard.data !== current)) {
    setLastBoard({ ws, data: current });
  }

  const statuses = useRef<DbtPlanningStatus[]>(STATUS_ORDER);
  const trackedColumn = useRef<TrackedColumn>(null);
  const coordinateGetter = useMemo(() => makeColumnCoordinates(statuses, trackedColumn), []);
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 6 } }),
    useSensor(KeyboardSensor, { coordinateGetter }),
  );

  const board = current ?? (planSearchError(boardQ.error) !== null && lastBoard?.ws === ws ? lastBoard.data : null);
  const view = board ? applyBoardMoves(board, moves.overrides) : null;
  const viewRef = useRef(view);
  useEffect(() => {
    statuses.current = view?.columns.map((column) => column.status) ?? STATUS_ORDER;
    viewRef.current = view;
  });

  const focusRequest = moves.focusRequest;
  useEffect(() => {
    if (!focusRequest) return;
    const card = document.querySelector<HTMLElement>(`[data-name="card ${keyOf(viewRef.current, focusRequest.number)}"]`);
    const target =
      card && card.tabIndex >= 0 ? card : card?.querySelector<HTMLElement>("[data-card-focus]");
    target?.focus();
  }, [focusRequest]);

  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;

  if (isForbidden(boardQ.error)) {
    return <Forbidden reason={refusalReason(boardQ.error, PLAN_READ_REASON)} />;
  }

  const status = boardQ.error instanceof ApiError ? boardQ.error.status : undefined;
  const unavailable =
    status === 501 ||
    status === 404 ||
    (boardQ.error instanceof ApiError && boardQ.error.code === "not_implemented");
  if (unavailable && !board) {
    return (
      <StatePage
        eyebrow="Projects"
        title="Projects aren't available yet"
        link={{ to: pipelinesPath(ws), label: "Open Pipelines" }}
      >
        <p>This server does not have the projects board API yet. Nothing on this page has changed.</p>
      </StatePage>
    );
  }

  const searchError = planSearchError(boardQ.error);
  const showError = boardQ.isError && searchError === null;

  const moveCard = (number: number, to: DbtPlanningStatus) => {
    const issue = findIssue(view, number);
    if (!issue || issue.status === to) return;
    moves.move(number, to);
    setAnnounce(`${issue.key} moved to ${STATUS_LABEL[to]}`);
  };

  const addItem = async (to: DbtPlanningStatus, title: string): Promise<string | null> => {
    try {
      await createIssue.mutateAsync({ workspace: ws, data: { title, status: to } });
      return null;
    } catch (error) {
      return planErrorMessage(error, "Could not add the item. Try again.");
    }
  };

  const startRename = () => {
    setRename({ ws, draft: board?.name ?? "", error: null });
  };

  const saveName = async () => {
    if (rename === null || rename.ws !== ws) return;
    const clean = rename.draft.trim();
    if (clean.length > 80) {
      setRename((current) => (current !== null && current.ws === ws ? { ...current, error: "The board's name can be at most 80 characters." } : current));
      return;
    }
    setRename((current) => (current !== null && current.ws === ws ? { ...current, error: null } : current));
    try {
      await renameBoard.mutateAsync({ workspace: ws, data: { name: clean === "" ? null : clean } });
      setRename((current) => (current !== null && current.ws === ws ? null : current));
    } catch (error) {
      setRename((current) =>
        current !== null && current.ws === ws
          ? { ...current, error: planErrorMessage(error, "Could not rename the board. Try again.") }
          : current,
      );
    }
  };

  const onDragStart = (event: DragStartEvent) => {
    draggingRef.current = true;
    trackedColumn.current = null;
    setActiveId(Number(event.active.id));
  };
  const onDragEnd = (event: DragEndEvent) => {
    draggingRef.current = false;
    trackedColumn.current = null;
    setActiveId(null);
    const number = Number(event.active.id);
    const over = event.over?.id;
    if (typeof over !== "string") return;
    moveCard(number, over as DbtPlanningStatus);
  };
  const onDragCancel = (_event: DragCancelEvent) => {
    draggingRef.current = false;
    trackedColumn.current = null;
    setActiveId(null);
  };

  const activeIssue = activeId === null ? undefined : findIssue(view, activeId);

  return (
    <PageContainer width="full">
      <div className="mb-4 grid gap-3">
        {renaming ? (
          <form
            className="flex flex-wrap items-start gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              void saveName();
            }}
          >
            <PageTitle className="sr-only">{board?.name ?? "Board"}</PageTitle>
            <div className="grid min-w-0 flex-1 gap-1">
              <Label htmlFor="board-name" className="sr-only">
                Board name
              </Label>
              <Input
                id="board-name"
                aria-label="Board name"
                autoFocus
                value={nameDraft}
                onChange={(event) => {
                  const next = event.target.value;
                  setRename((current) => (current !== null && current.ws === ws ? { ...current, draft: next } : current));
                }}
                onKeyDown={(event) => {
                  if (event.key !== "Escape") return;
                  event.preventDefault();
                  setRename(null);
                }}
              />
              {nameError ? (
                <p role="alert" className="text-xs text-destructive">
                  {nameError}
                </p>
              ) : null}
            </div>
            <Button type="submit" size="sm" className="mt-0.5">
              Save
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="mt-0.5"
              onClick={() => setRename(null)}
            >
              Cancel
            </Button>
          </form>
        ) : (
          <div className="flex flex-wrap items-center gap-2">
            <Columns3 aria-hidden="true" className="size-5 shrink-0 text-muted-foreground" />
            {board ? (
              <PageTitle className="min-w-0 break-words">{board.name}</PageTitle>
            ) : (
              <PageTitle className="sr-only">Board</PageTitle>
            )}
            {canWrite && board ? (
              <IconButton aria-label="Rename board" onClick={startRename}>
                <Pencil aria-hidden="true" className="size-3.5" />
              </IconButton>
            ) : null}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-2">
          <SearchBox
            inputRef={searchRef}
            value={text}
            onChange={setText}
            placeholder="Filter by keyword or by field"
            onSubmit={() => commit(text)}
            onClear={() => {
              setText("");
              commit("");
            }}
            error={searchError}
          />
        </div>
      </div>

      {moves.error ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{moves.error}</AlertDescription>
        </Alert>
      ) : null}

      <div role="status" aria-live="polite" className="sr-only">
        {announce}
      </div>

      {showError ? (
        <div className="grid gap-2">
          <Alert variant="destructive">
            <AlertDescription>{errorText(boardQ.error, "Could not load the board.")}</AlertDescription>
          </Alert>
          <div>
            <Button type="button" variant="outline" size="sm" onClick={() => void boardQ.refetch()}>
              Retry
            </Button>
          </div>
        </div>
      ) : !view ? (
        <div data-testid="board-skeleton" aria-hidden="true" className="flex gap-3 overflow-hidden">
          {STATUS_ORDER.map((status) => (
            <Skeleton key={status} className="h-[420px] min-w-0 flex-1" />
          ))}
        </div>
      ) : (
        <DndContext
          sensors={sensors}
          collisionDetection={closestCorners}
          onDragStart={onDragStart}
          onDragEnd={onDragEnd}
          onDragCancel={onDragCancel}
          accessibility={{
            screenReaderInstructions: {
              draggable:
                "To move a card, press Space, use the left and right arrow keys to choose a column, then press Space to drop, or Escape to cancel.",
            },
            announcements: {
              onDragStart: ({ active }) => `Picked up ${keyOf(viewRef.current, Number(active.id))}.`,
              onDragOver: ({ active, over }) =>
                over
                  ? `${keyOf(viewRef.current, Number(active.id))} is over ${STATUS_LABEL[over.id as DbtPlanningStatus] ?? "a column"}.`
                  : `${keyOf(viewRef.current, Number(active.id))} is no longer over a column.`,
              onDragEnd: ({ active, over }) =>
                over
                  ? `${keyOf(viewRef.current, Number(active.id))} dropped over ${STATUS_LABEL[over.id as DbtPlanningStatus] ?? "a column"}.`
                  : `${keyOf(viewRef.current, Number(active.id))} was dropped.`,
              onDragCancel: ({ active }) => `Moving ${keyOf(viewRef.current, Number(active.id))} was cancelled.`,
            },
          }}
        >
          <div className="flex snap-x snap-mandatory gap-3 overflow-x-auto pb-2">
            {view.columns.map((column) => (
              <BoardColumn
                key={column.status}
                ws={ws}
                column={column}
                canWrite={canWrite}
                pending={moves.pending}
                onMove={moveCard}
                onAdd={addItem}
              />
            ))}
          </div>
          <DragOverlay>{activeIssue ? <IssueCardPreview ws={ws} issue={activeIssue} /> : null}</DragOverlay>
        </DndContext>
      )}
      {newOpen ? <NewIssueDialog ws={ws} onOpenChange={(open) => !open && setNewOpen(false)} /> : null}
    </PageContainer>
  );
}
