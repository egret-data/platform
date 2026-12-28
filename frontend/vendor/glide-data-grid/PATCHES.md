# Vendored Glide Data Grid fork — local patches

Upstream package: `@glideapps/glide-data-grid@6.0.4-alpha24`
Source: published npm tarball (`npm pack @glideapps/glide-data-grid@6.0.4-alpha24`)
Tarball shasum: `8b91bd9535f9fb45f8327761937c5306e250c50b`
Licence: MIT (`LICENSE` in this directory)

Only the files below differ from the extracted package source (edits and one deletion). Every change
is listed here; no generated `dist/` files or other package files are edited.

| File | Change | Reason |
|---|---|---|
| `src/internal/scrolling-data-grid/infinite-scroller.tsx` | Add `VirtualScrollHandle` (`scrollToVirtualPx`) and optional `virtualScrollRef` prop; `scrollToVirtualPx` sets `virtualScrollY`, syncs the DOM `scrollTop` proportionally, and calls `update({...})` | Exact go-to-row over 100M rows: upstream `scrollTo(col,row)` is clamped by the scaled DOM scroll height |
| `src/internal/scrolling-data-grid/scrolling-data-grid.tsx` | Thread `virtualScrollRef` through to `InfiniteScroller` | Plumbing for the Task 5 go-to-row handle |
| `src/internal/data-grid-search/data-grid-search.tsx` | Thread `virtualScrollRef` through to `DataGrid` | Plumbing for the Task 5 go-to-row handle |
| `src/data-editor/data-editor.tsx` | Accept optional `virtualScrollRef` prop and pass it to `DataGridSearch` | Plumbing for the Task 5 go-to-row handle |
| `src/data-editor/data-editor.tsx` | Replace the `React.lazy(() => import(DataGridOverlayEditor))` const with a static import of `DataGridOverlayEditor` | Fixes upstream #1202: React 19 Suspense throttles the first type-to-edit overlay ~300 ms late and drops keystrokes |
| `src/index.ts` | Export the `VirtualScrollHandle` type | Public typing for the Task 5 go-to-row handle |
| `src/common/utils.tsx` | `useDebouncedMemo` re-arms `mountedRef.current = true` inside the mount effect before its cleanup sets it to `false` | Fixes upstream #1198: StrictMode mount/unmount/mount left `mountedRef` false, so the accessibility tree never rendered |
| `src/cells/number-cell.tsx` | Replace the `React.lazy(() => import(NumberOverlayEditor))` const with a static import of `NumberOverlayEditor` | Same upstream #1202 lazy-overlay pattern for number cells |
| `src/internal/data-grid/data-grid-types.ts`, `dist/dts/internal/data-grid/data-grid-types.d.ts` | `DrawCellCallback` may carry an optional `afterGrid(ctx)` property | G7a: the typed contract of the hook below |
| `src/internal/data-grid/render/data-grid-render.ts` | Call `drawCellCallback?.afterGrid?.(ctx)` after the grid lines of a full pass and after `drawCells` of a damage pass | G7a: borders on the grid line, merged areas and text that runs into empty neighbours cannot be drawn inside one cell's clip, and the lines are drawn after the cells |
| `src/data-editor/data-editor.tsx` | The `drawCell` wrapper (column shifted by the row-marker offset) copies `drawCellIn.afterGrid` onto the new function | G7a: the wrapper was a bare callback, so `afterGrid` never reached the renderer and borders, merged text and strikethrough never painted in a browser; `afterGridWrapper.test.tsx` renders through `DataEditor` |
| `src/data-editor/data-editor.tsx` | A click that selects focuses the canvas at once (`focusFromClick`), not one animation frame later, and that later `focus()` does nothing when something outside the canvas has taken the focus since | Sheets: `pointerdown` is prevented, so until that frame no element had the focus; on a slow machine a key typed right after a click was lost, or its cell editor lost the focus and Enter with it. `lateFocus.test.tsx` |
| `src/internal/data-grid/render/data-grid-lib.ts` | Text metrics and the vertical bias are forgotten after every font load, not only at the first `document.fonts.ready` | Egret serves Inter in subset files that load when first needed: widths and centring measured in the fallback font stayed for the life of the page |
| `src/internal/data-grid/render/data-grid-render.cells.ts` | `drawCellCallback` also runs for row marker cells (`InnerGridCellKind.Marker`, `col` -1 after the editor's offset); `NewRow` cells still skip it | Sheets S5 F4 paints the comment marker of a row thread in the row header; upstream never hands marker cells to `drawCell` |
| `src/internal/data-grid/data-grid.tsx` | The page-wide `click` listener returns early for an event that is neither a `MouseEvent` nor has `changedTouches` | A Radix checkbox in a form dispatches a plain `click` event; upstream took it for a touch and threw on every tick of a box beside a grid. `plainClick.test.tsx` |
| `build.sh` | Deleted | Upstream's rollup build sources `../../config/build-util.sh`, which only exists in the upstream repo root; the app builds `src/` through Vite, so the script was dead (and failed if run) here |

## Toolchain note: `@linaria/react` stays on ^5

The fork's own `package.json` declares `@linaria/react` ^6.3.0, but the app pins `@linaria/react` ^5.0.3 next to
`@linaria/vite` 5.0.4. Linaria 6 needs the `@wyw-in-js` toolchain; with `@linaria/vite` 5.0.4 the vendored grid's CSS is
not extracted (a probe bundle gave 0.10 kB of CSS instead of ~7.9 kB, `.dvn-scroller {` stayed in the JS, and the 6.x
runtime `styled` throws). `src/components/sheets/grid/__tests__/gridMount.test.tsx` mounts the grid and fails when the
container has no compiled class or size custom properties. Moving to `@wyw-in-js/vite` is a separate change.
