import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { PHONE_VIEWPORT_PX, useIsNarrowViewport } from "@/lib/useIsNarrowViewport";

/**
 * Pivots and charts are only read here: on a phone-size screen (below 640 px), also for someone who may write, and for whoever lacks
 * `sheet:write`. There is then no editor, no insert and no drag. What the person may still do (scroll, open rows) is asked separately.
 */
export function useViewOnly(): boolean {
  const narrow = useIsNarrowViewport(PHONE_VIEWPORT_PX);
  const can = useWorkspacePermission();
  return narrow || !can("sheet:write");
}
