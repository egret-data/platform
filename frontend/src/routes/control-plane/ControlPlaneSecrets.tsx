import { useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { KeyRound, Loader2, Plus, Trash2 } from "lucide-react";

import {
  type Secret,
  type SecretInput,
  createSecret,
  deleteSecret,
  listSecrets,
} from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { SYSTEM_SECRET_REASON } from "@/lib/systemSecrets";
import { EmptyState } from "@/components/explore/EmptyState";
import { FilterableTable, type Column } from "@/components/explore/FilterableTable";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { SummaryStrip } from "@/components/explore/SummaryStrip";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { useCan } from "@/auth/useAuth";
import { Button } from "@/components/ui/button";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  SECRET_TYPES,
  SecretDataFields,
  type SecretDataHandle,
} from "@/routes/control-plane/SecretDataFields";
import { PageContainer } from "@/components/layout/PageContainer";
import { PageTitle } from "@/components/layout/PageTitle";
import { toast } from "sonner";
import { SecretInUseDialog, isInUseConflict } from "@/routes/control-plane/SecretConsumers";
import { ENTITY_LINK_CLASS } from "@/components/ui/entity-link";
import { errorText } from "@/lib/errorText";

export const secretsQueryKey = ["control-plane", "secrets"] as const;

/**
 * Control Plane → Secrets
 *
 * Platform-admin registry of GLOBAL named secrets. Lists, adds, and deletes
 * typed secrets. Plaintext values are never displayed — write-only on create.
 */
export default function ControlPlaneSecrets() {
  const canCreate = useCan("secret:create");
  const canDelete = useCan("secret:delete");
  const secrets = useQuery<Secret[], ApiError>({
    queryKey: secretsQueryKey,
    queryFn: listSecrets,
    retry: false,
  });
  const queryClient = useQueryClient();
  const [blocked, setBlocked] = useState<Secret | null>(null);
  const deleteMutation = useMutation<void, ApiError, string>({
    mutationFn: deleteSecret,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: secretsQueryKey }),
    // Attached by someone since the list loaded: show what holds it.
    onError: (e, id) => {
      const target = (secrets.data ?? []).find((x) => x.id === id) ?? null;
      if (e.status !== 409) return;
      if (!isInUseConflict(e, target?.system_managed)) {
        toast.error(errorText(e, "Failed to delete the secret."));
        return;
      }
      setBlocked(target);
      queryClient.invalidateQueries({ queryKey: secretsQueryKey });
    },
  });

  const [addOpen, setAddOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<Secret | null>(null);

  const rows = secrets.data ?? [];
  // KI-435: on a failed list read, hide the zero-count strip and disable Add.
  const listFailed = secrets.isError;
  const failedTitle = "The secrets list could not be loaded. Reload the page to try again.";

  const columns: Column<Secret>[] = [
    {
      key: "name",
      label: "Name",
      sortable: true,
      // KI-437: a system-generated name (`engine-ranger-…`) is one ~64-char token; the cell
      // truncates so it cannot push Created/Delete off-screen, while its column takes whatever
      // width the fixed table leaves (the full name stays in the link's title).
      className: "font-medium",
      value: (s) => `${s.name} ${s.keys.join(" ")}`,
      cell: (s) => (
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            <Link
              to={`/control-plane/secrets/${s.id}`}
              title={s.name}
              className={`${ENTITY_LINK_CLASS} min-w-0 truncate`}
            >
              {s.name}
            </Link>
            {s.system_managed && (
              <Badge variant="secondary" className="shrink-0 text-xs" title={SYSTEM_SECRET_REASON}>
                System
              </Badge>
            )}
          </div>
          {s.keys.length > 0 && (
            <div
              className="truncate font-mono text-xs font-normal text-muted-foreground"
              title={s.keys.join(", ")}
            >
              {s.keys.join(", ")}
            </div>
          )}
        </div>
      ),
    },
    {
      key: "type",
      label: "Type",
      sortable: true,
      // Below `sm` the pinned Delete cell would cut this column off; the type stays on the
      // secret's own page (the name links there) and the search still matches it.
      className: "hidden sm:table-cell w-48",
      value: (s) => s.type,
      cell: (s) => (
        <Badge variant="outline" className="font-mono text-xs">
          {s.type}
        </Badge>
      ),
    },
    {
      key: "description",
      label: "Description",
      // Hidden below `sm` with Type: reachable on the secret's page below.
      className: "hidden sm:table-cell w-52",
      value: (s) => s.description ?? "",
      cell: (s) => (
        <span
          className="block truncate text-muted-foreground"
          title={s.description ?? undefined}
        >
          {s.description ?? "—"}
        </span>
      ),
    },
    {
      key: "used_by",
      label: "Used by",
      sortable: true,
      className: "w-20 tabular-nums",
      value: (s) => s.used_by,
      cell: (s) => (
        <Badge variant={s.used_by > 0 ? "secondary" : "outline"}>{s.used_by}</Badge>
      ),
    },
    {
      key: "created",
      label: "Created",
      sortable: true,
      // Hidden below `sm`; the secret's page shows the full created date.
      className: "hidden sm:table-cell w-28",
      value: (s) => s.created_at,
      cell: (s) => (
        <span className="text-muted-foreground">
          {new Date(s.created_at).toLocaleDateString()}
        </span>
      ),
    },
    {
      key: "actions",
      label: "",
      className: "w-28 text-right",
      pinEnd: true,
      cell: (s) => {
        const inUse = s.used_by > 0;
        const reason = s.system_managed
          ? SYSTEM_SECRET_REASON
          : inUse
            ? `In use by ${s.used_by} reference${s.used_by === 1 ? "" : "s"}: see what`
            : undefined;
        if (!canDelete) return null;
        return (
          <div className="flex justify-end">
            <Button
              variant="ghost"
              size="sm"
              className="text-muted-foreground hover:text-destructive"
              onClick={() => (inUse ? setBlocked(s) : setDeleteTarget(s))}
              disabled={s.system_managed}
              title={reason}
              aria-label={`Delete ${s.name}`}
            >
              <Trash2 className="h-4 w-4" />
              Delete
            </Button>
          </div>
        );
      },
    },
  ];

  return (
    <PageContainer>
      <div className="space-y-4" data-testid="secrets-frame">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="max-w-3xl">
          <PageTitle>Secrets</PageTitle>
          <p className="text-sm text-muted-foreground">
            Global named secrets that storage and database connections across the platform can
            reference. Values are never displayed. Secrets marked System are created by egret for
            engines and catalogs and are managed with them.
          </p>
        </div>
        {canCreate && (
          <Button
            className="shrink-0"
            onClick={() => setAddOpen(true)}
            disabled={listFailed}
            title={listFailed ? failedTitle : undefined}
          >
            <Plus className="h-4 w-4" />
            Add secret
          </Button>
        )}
      </div>

      {!listFailed && <SummaryStrip items={[{ label: "secrets", value: rows.length }]} />}

      {secrets.isError ? (
        <Alert variant="destructive">
          <AlertDescription>Failed to load secrets. Please try again.</AlertDescription>
        </Alert>
      ) : secrets.isLoading ? (
        <ListSkeleton rows={5} cols={6} />
      ) : (
        <FilterableTable
          rows={rows}
          columns={columns}
          getId={(s) => s.id}
          searchPlaceholder="Search secrets…"
          initialSort={{ key: "name", dir: "asc" }}
          pageSize={25}
          bordered
          tableClassName="table-fixed sm:min-w-[56rem]"
          emptyText={
            <EmptyState
              icon={KeyRound}
              title="No secrets yet"
              description="Add a global named secret that storage and database connections can reference."
              action={
                canCreate ? (
                  <Button size="sm" onClick={() => setAddOpen(true)}>
                    <Plus className="mr-1 h-4 w-4" />
                    Add secret
                  </Button>
                ) : undefined
              }
            />
          }
        />
      )}

      <AddSecretDialog open={addOpen} onOpenChange={setAddOpen} />

      <SecretInUseDialog
        open={blocked !== null}
        onOpenChange={(o) => {
          if (!o) setBlocked(null);
        }}
        secretId={blocked?.id ?? ""}
        secretName={blocked?.name ?? ""}
      />

      <ConfirmDeleteDialog
        open={deleteTarget !== null}
        onOpenChange={(o) => {
          if (!o) setDeleteTarget(null);
        }}
        title={deleteTarget ? `Delete «${deleteTarget.name}»?` : "Delete secret?"}
        description="This secret will be permanently removed. Connections that reference it will lose their credentials."
        confirmText="delete"
        onConfirm={() => {
          if (deleteTarget) deleteMutation.mutate(deleteTarget.id);
        }}
      />
      </div>
    </PageContainer>
  );
}

function AddSecretDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const createMutation = useMutation<Secret, ApiError, SecretInput>({
    mutationFn: createSecret,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: secretsQueryKey }),
  });

  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [type, setType] = useState<string>("Opaque");
  const [error, setError] = useState<string | null>(null);
  const dataRef = useRef<SecretDataHandle>(null);
  // Bump on each open to remount SecretDataFields with cleared, write-only inputs.
  const [formSeq, setFormSeq] = useState(0);
  useEffect(() => {
    if (open) setFormSeq((s) => s + 1);
  }, [open]);

  function reset() {
    setName("");
    setDescription("");
    setType("Opaque");
    setError(null);
    createMutation.reset();
  }

  function handleOpenChange(next: boolean) {
    if (!next) reset();
    onOpenChange(next);
  }

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    setError(null);

    const data = dataRef.current?.getData() ?? {};
    if (Object.keys(data).length === 0) {
      setError("Add at least one data key.");
      return;
    }

    const input: SecretInput = {
      name: name.trim(),
      description: description.trim().length > 0 ? description.trim() : null,
      type,
      data,
    };

    try {
      await createMutation.mutateAsync(input);
      handleOpenChange(false);
    } catch (err) {
      setError(errorText(err, "Failed to save secret."));
    }
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent>
        <form onSubmit={handleSubmit}>
          <DialogHeader>
            <DialogTitle>Add secret</DialogTitle>
            <DialogDescription>
              Create a global named secret that storage and database connections
              can reference.
            </DialogDescription>
          </DialogHeader>

          <div className="my-4 space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="cp-secret-name">Name</Label>
              <Input
                id="cp-secret-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="e.g. prod-s3-secret"
                required
                autoFocus
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="cp-secret-description">Description</Label>
              <Input
                id="cp-secret-description"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder="Optional"
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="cp-secret-type">Type</Label>
              <Select value={type} onValueChange={setType}>
                <SelectTrigger id="cp-secret-type">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {SECRET_TYPES.map((t) => (
                    <SelectItem key={t} value={t}>
                      {t}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>

            <SecretDataFields key={`${type}-${formSeq}`} ref={dataRef} type={type} />

            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
          </div>

          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => handleOpenChange(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={createMutation.isPending}>
              {createMutation.isPending && (
                <Loader2 className="h-4 w-4 animate-spin" />
              )}
              Add secret
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
