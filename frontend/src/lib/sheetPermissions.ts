/**
 * Who may trash, restore or permanently delete a workbook: its creator, or a `sheet:manage` holder.
 * Mirrors the backend's `require_owner_or_manage`, which lets the creator through without `sheet:write`.
 */
export function canManageWorkbook(
  workbook: { created_by: string },
  me: { user_id: string } | null | undefined,
  canManage: boolean,
): boolean {
  return canManage || (!!me && workbook.created_by === me.user_id);
}
