/**
 * TODO(S5-B2): everything the client needs from the server that only S5 B2 delivers. It lives in this one file so the
 * swap is a single edit when B2 lands; each item names what to do then.
 *
 * 1. `layout_rev` / `doc_rev` are not on the generated `WorkbookDetail` yet, so the screen cannot say which revisions it
 *    shows. `UNKNOWN_REV` stands in: a first event that is ahead of the screen reopens instead of guessing.
 *    Then: read both from `WorkbookDetail` and drop `UNKNOWN_REV`.
 * 2. `applied` on a `version_conflict` body (the write did land) is not in the generated model. `appliedFlag` reads it
 *    from the raw body. Then: use the generated field.
 * 3. The lease checks (`edit_locked`, `edit_lost` on guarded writes) are answered by B2 only; until then the server
 *    ignores `X-Egret-Sheet-Lease` / `X-Egret-Sheet-Write`. `LEASE_CODES` is the list the client treats as "control gone"
 *    rather than "version conflict". Then: nothing to change, the codes are in the contract.
 */

/** "Not known yet" for `layout_rev` / `doc_rev` (item 1). */
export const UNKNOWN_REV = -1;

/** Item 2: did the refused write already land? Unknown reads as `false`. */
export function appliedFlag(body: unknown): boolean {
  return typeof body === "object" && body !== null && (body as { applied?: unknown }).applied === true;
}

/** Item 3: 409 codes that mean the lease, not the version. */
export const LEASE_CODES = ["edit_locked", "edit_lost"] as const;
export type LeaseCode = (typeof LEASE_CODES)[number];

export function leaseCode(error: unknown): LeaseCode | null {
  const code = (error as { status?: number; code?: string } | null)?.code;
  return (error as { status?: number } | null)?.status === 409 && (LEASE_CODES as readonly string[]).includes(code ?? "") ? (code as LeaseCode) : null;
}
