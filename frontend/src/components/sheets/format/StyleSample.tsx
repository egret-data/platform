import type { CSSProperties } from "react";
import { textOnFill } from "../grid/sheet/cellPaint";
import type { CondRule, CondStyle } from "./condTypes";

/** What a cell with these properties looks like, in words: a colour alone says nothing to someone who cannot see it. */
function wordsOf(style: CondStyle): string {
  const on = [style.b === true && "bold", style.i === true && "italic", style.u === true && "underlined", style.strike === true && "struck through", style.color != null && `text ${style.color}`, style.fill != null && `fill ${style.fill}`];
  return on.filter(Boolean).join(", ") || "no format";
}

export function sampleStyle(style: CondStyle): CSSProperties {
  const color = style.color ?? (style.fill == null ? undefined : (textOnFill(style.fill, undefined) ?? undefined));
  return {
    fontWeight: style.b === true ? 700 : undefined,
    fontStyle: style.i === true ? "italic" : undefined,
    textDecoration: [style.u === true && "underline", style.strike === true && "line-through"].filter(Boolean).join(" ") || undefined,
    color,
    backgroundColor: style.fill ?? undefined,
  };
}

/** A small sample of what a rule sets. */
export function StyleSample({ rule }: { rule: Pick<CondRule, "when" | "style"> }) {
  if (rule.when.kind === "scale") {
    const { min, mid, max } = rule.when;
    const colors = [min.color, ...(mid == null ? [] : [mid.color]), max.color];
    return <span role="img" aria-label={`Colours from ${colors.join(" to ")}`} className="inline-block h-4 w-16 rounded border" style={{ backgroundImage: `linear-gradient(to right, ${colors.join(", ")})` }} />;
  }
  const style = rule.style ?? {};
  return (
    <span role="img" aria-label={`Format: ${wordsOf(style)}`} className="inline-block rounded border px-1.5 text-xs leading-4 text-foreground" style={sampleStyle(style)}>
      123 Abc
    </span>
  );
}
