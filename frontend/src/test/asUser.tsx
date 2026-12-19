import type { ReactNode } from "react";

import type { Me } from "@/api/hooks";
import { AuthContext } from "@/auth/useAuth";

/** Every key the governance and control-plane write controls check (one per `*:create|update|delete|…` the routes require). */
export const WRITE_PERMS = [
  "secret:create",
  "secret:update",
  "secret:delete",
  "storage:create",
  "storage:update",
  "storage:delete",
  "user:create",
  "user:update",
  "user:disable",
  "user:delete",
  "user:assign_role",
  "group:create",
  "group:update",
  "group:delete",
  "group:manage_members",
  "service_account:manage",
  "catalog_registry:create",
  "catalog_registry:update",
  "catalog_registry:delete",
  "engine:kill",
];

/** The read keys the same pages' routes need: what a read-only principal holds. */
export const READ_PERMS = [
  "secret:read",
  "storage:read",
  "user:read",
  "group:read",
  "role:read",
  "catalog_registry:read",
  "engine:read",
];

export function meWith(permissions: string[], platform_roles: string[] = []): Me {
  return { user_id: "u-test", email: "t@example.test", platform_roles, permissions };
}

/** A principal who holds every write key (not platform_admin: it must pass on the keys alone). */
export const WRITER_ME = meWith([...READ_PERMS, ...WRITE_PERMS]);
/** A principal who may read but not write. */
export const READER_ME = meWith(READ_PERMS);

export function AsUser({ me = WRITER_ME, children }: { me?: Me | null; children: ReactNode }) {
  return <AuthContext.Provider value={{ me, isLoading: false }}>{children}</AuthContext.Provider>;
}
