import type { ColumnType } from "@/api/generated/model";

/** The room a type icon takes in a header, glyph and gap, the same for every type so titles line up. */
export const TYPE_ICON_WIDTH = 20;

const SIZE = 12;

/**
 * One small mark per column type, drawn with canvas paths (the lucide shapes at 12 px) so the strokes stay crisp at
 * 100% and 125% and follow the header ink. `#` and `Aa` stay text: they are letters, not pictures.
 * `x` is the left edge and `cy` the vertical centre; the caller sets `strokeStyle`/`fillStyle` first.
 */
export function drawTypeIcon(ctx: CanvasRenderingContext2D, type: ColumnType, x: number, cy: number): void {
  const top = cy - SIZE / 2;
  if (type === "n" || type === "s") {
    ctx.save();
    ctx.textBaseline = "middle";
    ctx.textAlign = "left";
    ctx.fillText(type === "n" ? "#" : "Aa", x, cy);
    ctx.restore();
    return;
  }
  ctx.save();
  ctx.strokeStyle = ctx.fillStyle as string;
  ctx.lineWidth = 1.5;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  if (type === "b") {
    // Checkbox with a tick.
    ctx.beginPath();
    ctx.roundRect(x + 0.75, top + 0.75, SIZE - 1.5, SIZE - 1.5, 2);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(x + 3.2, cy + 0.2);
    ctx.lineTo(x + 5.2, cy + 2.2);
    ctx.lineTo(x + 8.8, cy - 1.8);
    ctx.stroke();
  } else if (type === "d") {
    // Calendar: frame, binding rings and the header rule.
    ctx.beginPath();
    ctx.roundRect(x + 0.75, top + 1.75, SIZE - 1.5, SIZE - 2.5, 2);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(x + 3.5, top + 0.25);
    ctx.lineTo(x + 3.5, top + 3);
    ctx.moveTo(x + SIZE - 3.5, top + 0.25);
    ctx.lineTo(x + SIZE - 3.5, top + 3);
    ctx.moveTo(x + 0.75, top + 5.25);
    ctx.lineTo(x + SIZE - 0.75, top + 5.25);
    ctx.stroke();
  } else {
    // Clock: face and hands.
    ctx.beginPath();
    ctx.arc(x + SIZE / 2, cy, SIZE / 2 - 0.75, 0, Math.PI * 2);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(x + SIZE / 2, cy - 2.6);
    ctx.lineTo(x + SIZE / 2, cy);
    ctx.lineTo(x + SIZE / 2 + 2.2, cy + 1.3);
    ctx.stroke();
  }
  ctx.restore();
}
