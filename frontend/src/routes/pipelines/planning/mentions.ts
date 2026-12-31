import { useEffect } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { dbtListCrMentionPeople, dbtListPeople, getDbtInboxQueryKey, useDbtReadCr, useDbtReadIssue } from "@/api/generated/dbt/dbt";
import type { DbtPlanningPerson } from "@/api/generated/model";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import type { MentionPerson } from "@/components/mentions/mentionText";

/** What the server calls a mentioned person who is no longer a member of the workspace. */
export const FORMER_MEMBER = "Former member";

export function mentionPeople(people: readonly DbtPlanningPerson[] | undefined): MentionPerson[] {
  return (people ?? []).map(p => ({ id: p.id, name: p.display_name }));
}

const candidates = (people: readonly DbtPlanningPerson[]) => people.map(p => ({ id: p.id, name: p.display_name, hint: p.hint }));

/** Who may be mentioned in an issue and its comments. */
export function issueMentionFinder(ws: string): FindPeople {
  return async (q, signal) => {
    const res = await dbtListPeople(ws, q ? { q } : {}, { signal });
    return res.status === 200 ? candidates(res.data.people) : null;
  };
}

/** Who may be mentioned in a comment of a pull request: those who can open it. */
export function pullRequestMentionFinder(ws: string, projectId: string, n: number): FindPeople {
  return async (q, signal) => {
    const res = await dbtListCrMentionPeople(ws, projectId, n, q ? { q } : {}, { signal });
    return res.status === 200 ? candidates(res.data.people) : null;
  };
}

/**
 * Opening an issue reads its mentions and assignments: they leave the inbox and no mail follows. A refusal or a failure
 * changes nothing on the page.
 */
export function useMarkIssueRead(ws: string, n: number): void {
  const qc = useQueryClient();
  const { mutate } = useDbtReadIssue({ mutation: { onSuccess: () => qc.invalidateQueries({ queryKey: getDbtInboxQueryKey(ws) }) } });
  useEffect(() => {
    mutate({ workspace: ws, n });
  }, [mutate, ws, n]);
}

/** The same for a pull request, once it is loaded (`n` is undefined until then). */
export function useMarkPullRequestRead(ws: string, projectId: string, n: number | undefined): void {
  const qc = useQueryClient();
  const { mutate } = useDbtReadCr({ mutation: { onSuccess: () => qc.invalidateQueries({ queryKey: getDbtInboxQueryKey(ws) }) } });
  useEffect(() => {
    if (n !== undefined) mutate({ workspace: ws, id: projectId, n });
  }, [mutate, ws, projectId, n]);
}
