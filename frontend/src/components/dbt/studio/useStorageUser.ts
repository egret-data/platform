import { useMe } from "@/api/hooks";

/** Who the browser-side Studio state (buffers, command history) belongs to. */
export function useStorageUser(): string {
  return useMe().data?.user_id ?? "anonymous";
}
