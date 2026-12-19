import { createContext, useContext } from "react";
import type { Me } from "@/api/hooks";

export interface AuthState { me: Me | null; isLoading: boolean; }
export const AuthContext = createContext<AuthState>({ me: null, isLoading: true });
export const useAuth = () => useContext(AuthContext);

/** platform_admin, or the permission key — the rule `RequirePermission` applies. Hide a write control with it; the server stays the gate. */
export function useCan(perm: string): boolean {
  const { me } = useAuth();
  return !!me && (me.platform_roles.includes("platform_admin") || me.permissions.includes(perm));
}
