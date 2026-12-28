import type { OlderVersions } from "@/api/generated/model";
import { usePermRuleEffect } from "@/api/generated/perm/perm";
import { OLDER_VERSIONS_UNKNOWN } from "@/components/access/OlderVersionsNotice";

/**
 * What deleting rule `id` would show to older versions, read when the confirm
 * opens (`GET /perm/rules/{id}/effect`). `checking` while it is read: the
 * confirm waits, so nobody deletes before the list is there.
 */
export function useRuleOlderVersions(id: string, open: boolean): { older?: OlderVersions; checking: boolean } {
  const q = usePermRuleEffect(id, { query: { enabled: open, retry: false, staleTime: 0 } });
  if (!open) return { checking: false };
  if (q?.isFetching) return { checking: true };
  if (q?.data?.status === 200) return { older: q.data.data.olderVersions, checking: false };
  return { older: OLDER_VERSIONS_UNKNOWN, checking: false };
}
