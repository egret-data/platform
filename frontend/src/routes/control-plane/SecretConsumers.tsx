import { Link } from "react-router-dom";
import { Boxes, Database, GitBranch, HardDrive, Library, type LucideIcon } from "lucide-react";

import { useControlPlaneSecretsUsedBy } from "@/api/generated/control-plane-secrets/control-plane-secrets";
import type { ConsumerKind } from "@/api/generated/model/consumerKind";
import type { SecretConsumer } from "@/api/generated/model/secretConsumer";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { ENTITY_LINK_CLASS } from "@/components/ui/entity-link";
import { useAuth } from "@/auth/useAuth";
import type { ApiError } from "@/api/client";

/** Heading, icon and the page of the object, for each kind of reference. */
const KINDS: Record<ConsumerKind, { label: string; icon: LucideIcon; href?: (c: SecretConsumer) => string }> = {
  storage_connection: { label: "Storage connections", icon: HardDrive, href: (c) => `/control-plane/storage/${c.id}` },
  catalog_secret_ref: { label: "Catalogs", icon: Library, href: (c) => `/control-plane/catalogs/${c.id}` },
  // `id` is the engine's, `name` reads `engine / catalog`.
  engine_catalog_attachment: { label: "Engine catalog attachments", icon: Boxes, href: (c) => `/control-plane/engines/${c.id}` },
  // These two live in a workspace the global secret page does not know: text only.
  query_database: { label: "Query databases", icon: Database },
  dbt_project: { label: "dbt projects", icon: GitBranch },
};
const ORDER = Object.keys(KINDS) as ConsumerKind[];

/** Group by kind in a fixed order (the server sorts by kind name, which is not the reading order). */
export function groupConsumers(list: SecretConsumer[]): { kind: ConsumerKind; items: SecretConsumer[] }[] {
  return ORDER.map((kind) => ({ kind, items: list.filter((c) => c.kind === kind) })).filter((g) => g.items.length > 0);
}

/**
 * Whether a refused delete means "something still references it" (open the list) rather than
 * "egret manages it" (toast). The body's machine-readable `code` decides; a body without one
 * (an older server) falls back to the message, and never for a secret flagged system-managed.
 */
export function isInUseConflict(e: ApiError, systemManaged: boolean | undefined): boolean {
  if (e.code === "secret_in_use") return true;
  if (e.code === "secret_system_managed") return false;
  return !systemManaged && /in use/i.test(e.message);
}

/** The permission that opens the page of a kind; kinds without one link for anybody who got here. */
const LINK_PERM: Partial<Record<ConsumerKind, string>> = {
  storage_connection: "storage:read",
  catalog_secret_ref: "catalog_registry:read",
  engine_catalog_attachment: "engine:read",
};

export function consumerHref(c: SecretConsumer): string | undefined {
  return KINDS[c.kind]?.href?.(c);
}

export function ConsumerGroups({ items }: { items: SecretConsumer[] }) {
  const { me } = useAuth();
  const isAdmin = !!me?.platform_roles.includes("platform_admin");
  // A link that 403s is worse than a plain name.
  const canLink = (kind: ConsumerKind) => {
    const perm = LINK_PERM[kind];
    return !perm || isAdmin || !!me?.permissions.includes(perm);
  };
  return (
    <div className="space-y-4">
      {groupConsumers(items).map(({ kind, items: rows }) => {
        const { label, icon: Icon } = KINDS[kind];
        return (
          <section key={kind} aria-label={label} className="space-y-1.5">
            <h3 className="flex items-center gap-2 text-sm font-semibold">
              <Icon className="h-4 w-4 text-muted-foreground" />
              {label}
              <span className="font-normal text-muted-foreground">({rows.length})</span>
            </h3>
            <ul className="divide-y rounded-md border">
              {rows.map((c) => {
                const href = canLink(c.kind) ? consumerHref(c) : undefined;
                return (
                  <li key={`${c.kind}:${c.id}:${c.name}`} className="px-3 py-2 text-sm">
                    {href ? (
                      <Link to={href} className={ENTITY_LINK_CLASS}>
                        {c.name}
                      </Link>
                    ) : (
                      <span>{c.name}</span>
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

/** What references a secret: loading, error and empty states included. */
export function SecretConsumers({
  secretId,
  enabled = true,
  fresh = false,
}: {
  secretId: string;
  enabled?: boolean;
  /** Refetch on mount and hold the empty state back until it lands: a cached `[]` may be out of date. */
  fresh?: boolean;
}) {
  const q = useControlPlaneSecretsUsedBy(secretId, {
    query: { retry: false, enabled, ...(fresh ? { refetchOnMount: "always" as const } : {}) },
  });
  const cachedEmpty = q.data?.status === 200 && q.data.data.length === 0;
  if (q.isLoading || (fresh && q.isFetching && cachedEmpty)) return <ListSkeleton rows={3} cols={1} />;
  if (q.isError || (q.data && q.data.status !== 200)) {
    return (
      <Alert variant="destructive">
        <AlertDescription>Could not load what uses this secret. Please try again.</AlertDescription>
      </Alert>
    );
  }
  const items = q.data?.status === 200 ? q.data.data : [];
  if (items.length === 0) {
    return (
      <p className="rounded-md border bg-muted/40 px-4 py-6 text-sm text-muted-foreground">
        Nothing uses this secret.
      </p>
    );
  }
  return <ConsumerGroups items={items} />;
}

/** Why a secret cannot be deleted: the list of what still references it. */
export function SecretInUseDialog({
  open,
  onOpenChange,
  secretId,
  secretName,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  secretId: string;
  secretName: string;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Can’t delete «{secretName}»</DialogTitle>
          <DialogDescription>
            It is still in use. Remove or change these references first, then delete the secret.
          </DialogDescription>
        </DialogHeader>
        <div className="max-h-80 overflow-y-auto" data-testid="secret-in-use-list">
          <SecretConsumers secretId={secretId} enabled={open} fresh />
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
