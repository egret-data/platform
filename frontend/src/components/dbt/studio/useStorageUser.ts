import { useMe } from "@/api/hooks";

/**
 * Who the browser-side Studio state (buffers, command history) belongs to.
 *
 * `StudioPage` waits for `/auth/me` before it renders anything that calls this,
 * so inside the Studio the id is always the signed-in user's. "anonymous" only
 * stands for an unauthenticated visitor, who cannot reach a session route and so
 * never writes a buffer; it is never a shared bucket two real users could read.
 */
export function useStorageUser(): string {
  return useMe().data?.user_id ?? "anonymous";
}
