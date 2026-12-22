import { columnTitle, type ViewColumn } from "../doc/docOps";

export const MASKED_NOTE = "Values in this column are masked by a policy";

/** The note for a column the policy masks; `false` (not masked) and `null` (unknown) say nothing, so the header never guesses. */
export function maskedHeaderNote(column: Pick<ViewColumn, "masked">): string | null {
  return column.masked === true ? MASKED_NOTE : null;
}

/** Room the header reserves for the mask mark, glyph and gap. */
export const MASK_MARK_WIDTH = 16;

/** The mask mark: an eye with a slash, in the header ink. `x` is the left edge, `cy` the vertical centre. */
export function drawMaskMark(ctx: CanvasRenderingContext2D, x: number, cy: number): void {
  ctx.save();
  ctx.strokeStyle = ctx.fillStyle as string;
  ctx.lineWidth = 1.4;
  ctx.lineCap = "round";
  ctx.beginPath();
  ctx.moveTo(x, cy);
  ctx.quadraticCurveTo(x + 6, cy - 5.5, x + 12, cy);
  ctx.quadraticCurveTo(x + 6, cy + 5.5, x, cy);
  ctx.stroke();
  ctx.beginPath();
  ctx.arc(x + 6, cy, 1.6, 0, Math.PI * 2);
  ctx.stroke();
  ctx.beginPath();
  ctx.moveTo(x + 1.5, cy + 5);
  ctx.lineTo(x + 10.5, cy - 5);
  ctx.stroke();
  ctx.restore();
}

/** The tooltip over a masked header (the canvas has no DOM of its own); `x`/`y` are the frame-relative anchor. */
export function MaskedHeaderTip({ column, x, y }: { column: ViewColumn | undefined; x: number; y: number }) {
  const note = column === undefined ? null : maskedHeaderNote(column);
  if (note === null || column === undefined) return null;
  return (
    <div
      role="tooltip"
      data-name="masked-header-tip"
      aria-label={`${columnTitle(column)}: ${note}`}
      className="pointer-events-none absolute z-20 max-w-[260px] rounded-md border border-border bg-popover px-2 py-1 text-xs text-popover-foreground shadow-md"
      style={{ left: x, top: y }}
    >
      {note}
    </div>
  );
}

/** The canvas mask mark has no DOM: this screen-reader-only list names each masked column so the icon has an accessible equivalent. */
export function MaskedColumnsA11y({ columns }: { columns: readonly ViewColumn[] }) {
  const masked = columns.filter(c => maskedHeaderNote(c) !== null);
  if (masked.length === 0) return null;
  return (
    <ul className="sr-only" data-name="masked-columns" aria-label="Masked columns">
      {masked.map(c => (
        <li key={c.id}>{`${columnTitle(c)}: ${MASKED_NOTE}`}</li>
      ))}
    </ul>
  );
}
