import { useQueryClient } from "@tanstack/react-query";
import { getSheetsGetRefreshQueryKey, useSheetsRunRefresh, type sheetsGetRefreshResponse } from "@/api/generated/sheets/sheets";

/**
 * Refresh now: moves the workbook's refresh point. `onRefreshed` is called when it moved, also when whoever asked is off the screen by
 * then: the callbacks are the hook's own, not `mutate`'s. A failed run answers 200 and leaves the point where it was.
 */
export function useRunRefresh(ws: string, id: string, onRefreshed: () => void) {
  const queryClient = useQueryClient();
  const queryKey = getSheetsGetRefreshQueryKey(ws, id);
  return useSheetsRunRefresh<unknown>({
    mutation: {
      onSuccess: reply => {
        if (reply.status !== 200) return;
        const status = reply.data;
        queryClient.setQueryData<sheetsGetRefreshResponse>(queryKey, old => (old?.status === 200 ? { ...old, data: { ...old.data, status } } : old));
        if (status.state === "ok") onRefreshed();
      },
      onSettled: () => void queryClient.invalidateQueries({ queryKey }),
    },
  });
}
