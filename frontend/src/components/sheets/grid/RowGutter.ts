import type { Theme } from "@glide-grid";

/** Width of the frozen row-number column, like Google Sheets' left gutter. */
export const ROW_GUTTER_WIDTH = 56;

export interface RowGutterOptions {
  kind: "number";
  width: number;
  startIndex: number;
  headerDisabled: boolean;
  theme?: Partial<Theme>;
}

/** The gutter takes the header's surface so it reads as chrome, not data, in light and dark. */
export function rowGutterTheme(theme: Theme): Partial<Theme> {
  return {
    accentColor: theme.accentColor,
    accentFg: theme.accentFg,
    accentLight: theme.accentLight,
    textDark: theme.textMedium,
    textMedium: theme.textMedium,
    textLight: theme.textLight,
    textHeader: theme.textHeader,
    textHeaderSelected: theme.textHeaderSelected,
    bgCell: theme.bgHeader,
    bgCellMedium: theme.bgHeader,
    bgHeader: theme.bgHeader,
    bgHeaderHasFocus: theme.bgHeaderHasFocus,
    bgHeaderHovered: theme.bgHeaderHovered,
    borderColor: theme.borderColor,
    horizontalBorderColor: theme.horizontalBorderColor,
    headerBottomBorderColor: theme.headerBottomBorderColor,
    fontFamily: theme.fontFamily,
    markerFontStyle: theme.markerFontStyle,
    baseFontStyle: theme.baseFontStyle,
    headerFontStyle: theme.headerFontStyle,
  };
}

export function rowGutterOptions(theme: Theme): RowGutterOptions {
  return { kind: "number", width: ROW_GUTTER_WIDTH, startIndex: 1, headerDisabled: true, theme: rowGutterTheme(theme) };
}
