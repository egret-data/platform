import { useCallback, useEffect, useRef } from "react";
import type { EditorContext } from "@/components/workflows/editor/EditorContext";
import { MultiPanel } from "@/components/workflows/panels/MultiPanel";
import { activateTab, CODE_TAB, DEFAULT_FLOW_LAYOUT, type Layout } from "@/components/workflows/panels/layout";
import { usePersistedLayout } from "@/components/workflows/panels/usePersistedLayout";
// Registers the Code, Docs and Problems tabs with the panel frame (spec §5.1).
// Here, in the flow pages' own lazy chunk, so the editor and `yaml` load with
// the editor and not with the flow list (`scripts/assert-workflows-lazy.mjs`).
import "@/components/workflows/editor/registerEditorTabs";

export type FlowLayout = {
  layout: Layout;
  setLayout: (next: Layout) => void;
  /** Select the Code tab in its panel; `useFlowEditor` calls it when a tab asks for the editor. */
  revealCode: () => void;
};

/**
 * The editor layout of one flow, kept per viewer (`usePersistedLayout`). An
 * empty `flowKey` (the create page) keeps it in memory until the flow exists;
 * {@link storeFlowLayout} then files it under the new flow's id.
 *
 * It lives in the page rather than in the Edit tab because `useFlowEditor`,
 * which the page calls, needs `revealCode` before the tab renders.
 */
export function useFlowLayout(flowKey: string): FlowLayout {
  const [layout, setLayout] = usePersistedLayout(flowKey, DEFAULT_FLOW_LAYOUT);
  const latest = useRef(layout);
  useEffect(() => { latest.current = layout; });
  const revealCode = useCallback(() => {
    const next = activateTab(latest.current, CODE_TAB);
    if (next !== latest.current) setLayout(next);
  }, [setLayout]);
  return { layout, setLayout, revealCode };
}

/**
 * The flow detail's Edit tab, and the body of the create page: the
 * multi-panel editor (spec §5.1) over the page's {@link EditorContext}. The
 * page owns the context and the layout, so switching to another detail tab
 * and back loses neither.
 */
export function FlowEditPage({ ctx, flowLayout }: { ctx: EditorContext; flowLayout: FlowLayout }) {
  return (
    <div className="h-full min-h-0 border-t border-border">
      <MultiPanel<EditorContext> layout={flowLayout.layout} onChange={flowLayout.setLayout} context={ctx} />
    </div>
  );
}
