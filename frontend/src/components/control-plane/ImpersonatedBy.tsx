/**
 * "(by <admin>)" beside the actor of an audit row written while that actor was being
 * impersonated (KI-205). The row keeps the impersonated user as the actor; this names the
 * admin who really acted. The email when the admin still exists, else a short id, in the
 * same mono style as the actor's own id fallback. Renders nothing when there is no admin.
 */
export function ImpersonatedBy({
  userId,
  email,
}: {
  userId: string | null | undefined;
  email: string | null | undefined;
}) {
  if (!userId) return null;
  return (
    <span
      className="ml-1 text-xs text-muted-foreground"
      data-testid="impersonator"
      title={userId}
    >
      (by{" "}
      {email ?? <span className="font-mono">{userId.slice(0, 8)}</span>})
    </span>
  );
}
