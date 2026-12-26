/** The canvas of the sheet's own grid. A table over the cells has a canvas too, wherever it stands in the page: it is never this one. */
export function hostCanvas(area: ParentNode | null | undefined): HTMLElement | null {
  return [...(area?.querySelectorAll<HTMLElement>('canvas[tabindex="0"]') ?? [])].find(c => c.closest("[data-object-id]") === null) ?? null;
}
