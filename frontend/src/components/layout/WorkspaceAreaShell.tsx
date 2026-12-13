import type { ReactNode } from "react";
import { RequireWorkspace } from "@/auth/guards";
import { AppShell } from "@/components/layout/AppShell";

/**
 * The frame of every area that lives inside one workspace (`/explore/:workspace/*`,
 * `/pipelines/:workspace/*`): the workspace guard, then header + sidebar around the page. One copy,
 * so the two areas cannot drift on who is refused or what the refusal looks like.
 */
export function WorkspaceAreaShell({ children }: { children: ReactNode }) {
  return (
    <RequireWorkspace>
      <AppShell>{children}</AppShell>
    </RequireWorkspace>
  );
}
