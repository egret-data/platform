import { useDeferredValue, useState } from "react";
import { Check, Minus, Plus, Trash2 } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { usePermListPeople } from "@/api/generated/perm/perm";
import { getDbtGetEnvAccessQueryKey, getDbtListEnvironmentsQueryKey, useDbtGetEnvAccess, useDbtPutEnvAccess } from "@/api/generated/dbt/dbt";
import type { DbtAccessPrincipalKind, DbtEnvAccessItem, DbtEnvAccessPut } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { Forbidden } from "@/routes/Forbidden";

const yes = (v: boolean, what: string) => (v ? <Check className="h-4 w-4 text-success" aria-label={`Can ${what}`} /> : <Minus className="h-4 w-4 text-muted-foreground" aria-label={`Cannot ${what}`} />);

const toPut = (i: DbtEnvAccessItem): DbtEnvAccessPut => ({ principal_kind: i.principal_kind, principal_id: i.principal_id, can_request: i.can_request, can_approve: i.can_approve, can_rollback: i.can_rollback });

/**
 * Who may request, approve and roll back deployments in one environment, on top of `dbt:deploy`.
 * Everyone can read it (`dbt:release:read`); `canEdit` (`dbt:policy:manage`) replaces the whole list.
 */
export function EnvironmentAccessDialog({ ws, projectId, envId, envName, canEdit = false, onClose }: { ws: string; projectId: string; envId: string; envName: string; canEdit?: boolean; onClose: () => void }) {
  const qc = useQueryClient();
  const q = useDbtGetEnvAccess(ws, projectId, envId, { query: { retry: false } });
  const put = useDbtPutEnvAccess();
  const access = q.data?.status === 200 ? q.data.data : undefined;
  // `draft` is null until the first edit: the table then shows the saved list as it is.
  const [draft, setDraft] = useState<DbtEnvAccessPut[] | null>(null);
  const dirty = draft !== null;
  const rows = draft ?? (access ? access.items.map(toPut) : []);
  const setRows = (f: (r: DbtEnvAccessPut[]) => DbtEnvAccessPut[]) => setDraft(f(rows));
  const [kind, setKind] = useState<DbtAccessPrincipalKind>("group");
  const [who, setWho] = useState("");
  const [error, setError] = useState<string | null>(null);

  // Names of people picked in this session; saved rows carry `principal_name` from the server.
  const [picked, setPicked] = useState<Record<string, string>>({});
  const names = new Map<string, string | null | undefined>([...(access?.items ?? []).map((i) => [`${i.principal_kind}:${i.principal_id}`, i.principal_name] as const), ...Object.entries(picked)]);
  const search = useDeferredValue(who.trim());
  const people = usePermListPeople({ kind, q: search || undefined, limit: 6 }, { query: { enabled: canEdit && !!access, retry: false } });
  const found = people.data?.status === 200 ? people.data.data.items : [];
  const searchable = !people.isError;
  const edit = (idx: number, patch: Partial<DbtEnvAccessPut>) => {
    setRows((r) => r.map((x, i) => (i === idx ? { ...x, ...patch } : x)));
  };
  const add = (idIn?: string, label?: string) => {
    const id = (idIn ?? who).trim();
    if (!id || rows.some((r) => r.principal_kind === kind && r.principal_id === id)) return;
    if (label) setPicked((p) => ({ ...p, [`${kind}:${id}`]: label }));
    setRows((r) => [...r, { principal_kind: kind, principal_id: id, can_request: true, can_approve: false, can_rollback: false }]);
    setWho("");
  };
  async function save() {
    setError(null);
    try {
      await put.mutateAsync({ workspace: ws, id: projectId, env: envId, data: { items: rows } });
      await Promise.all([qc.invalidateQueries({ queryKey: getDbtGetEnvAccessQueryKey(ws, projectId, envId) }), qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) })]);
      setDraft(null);
      toast.success("Deploy access saved");
    } catch (e) {
      setError(dbtErrorMessage(e, "Could not save deploy access."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle>Deploy access: {envName}</DialogTitle>
          <DialogDescription>Who may deploy to this environment, on top of the dbt:deploy permission.</DialogDescription>
        </DialogHeader>
        {q.isLoading ? (
          <ListSkeleton rows={3} cols={4} />
        ) : q.isError || !access ? (
          dbtErrorKind(q.error) === "forbidden" ? (
            <Forbidden level="section" reason="You need the dbt:release:read permission to see who can deploy here." />
          ) : (
            <Alert variant="destructive">
              <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
                <span>{dbtErrorMessage(q.error, "Could not load deploy access.")}</span>
                <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
                  Try again
                </Button>
              </AlertDescription>
            </Alert>
          )
        ) : (
          <div className="space-y-4">
            {rows.length === 0 ? (
              <p className="text-sm text-muted-foreground" data-testid="access-empty">
                No one is listed, so everyone with the dbt:deploy permission can deploy to {envName}.{canEdit ? " Add a group, role or person to restrict it." : " Someone with dbt:policy:manage can restrict it."}
              </p>
            ) : (
              <ScrollX>
                <Table data-testid="access-table">
                  <TableHeader>
                    <TableRow>
                      <TableHead>Who</TableHead>
                      <TableHead>Request</TableHead>
                      <TableHead>Approve</TableHead>
                      <TableHead>Roll back</TableHead>
                      {canEdit ? <TableHead className="w-10"><span className="sr-only">Remove</span></TableHead> : null}
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {rows.map((i, idx) => {
                      const label = names.get(`${i.principal_kind}:${i.principal_id}`) ?? i.principal_id;
                      return (
                        <TableRow key={`${i.principal_kind}:${i.principal_id}`}>
                          <TableCell>
                            <span className="font-medium">{label}</span> <span className="text-xs text-muted-foreground">{i.principal_kind}</span>
                          </TableCell>
                          {(["can_request", "can_approve", "can_rollback"] as const).map((f) => (
                            <TableCell key={f}>
                              {canEdit ? (
                                <Checkbox checked={!!i[f]} onCheckedChange={(v) => edit(idx, { [f]: v === true })} aria-label={`${label} ${f.replace("can_", "can ").replace("rollback", "roll back")}`} />
                              ) : (
                                yes(!!i[f], f.slice(4).replace("rollback", "roll back"))
                              )}
                            </TableCell>
                          ))}
                          {canEdit ? (
                            <TableCell>
                              <Button variant="ghost" size="icon" aria-label={`Remove ${label}`} onClick={() => { setRows((r) => r.filter((_, k) => k !== idx)); }}>
                                <Trash2 className="h-4 w-4" />
                              </Button>
                            </TableCell>
                          ) : null}
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              </ScrollX>
            )}
            {canEdit ? (
              <form
                className="flex flex-wrap items-end gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  add();
                }}
              >
                <div className="space-y-1.5">
                  <Label htmlFor="access-kind">Kind</Label>
                  <Select value={kind} onValueChange={(v) => v && setKind(v as DbtAccessPrincipalKind)}>
                    <SelectTrigger id="access-kind" className="w-28">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="group">Group</SelectItem>
                      <SelectItem value="role">Role</SelectItem>
                      <SelectItem value="user">User</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                <div className="min-w-40 flex-1 space-y-1.5">
                  <Label htmlFor="access-who">{searchable ? (kind === "user" ? "Find a person" : `Find a ${kind}`) : kind === "user" ? "User id" : "Name"}</Label>
                  <Input id="access-who" value={who} placeholder={searchable ? (kind === "user" ? "Name or email" : "Name") : undefined} onChange={(e) => setWho(e.target.value)} autoComplete="off" />
                </div>
                {searchable ? null : (
                  <Button type="submit" variant="outline" disabled={who.trim() === ""}>
                    <Plus className="mr-1 h-4 w-4" /> Add
                  </Button>
                )}
              </form>
            ) : (
              <p className="text-xs text-muted-foreground" data-testid="access-readonly">
                You can read this list. Changing it needs the dbt:policy:manage permission.
              </p>
            )}
            {canEdit && searchable ? (
              <ul className="max-h-48 divide-y overflow-y-auto rounded-md border text-sm" data-testid="access-people" aria-label="Matches">
                {found.filter((p) => !rows.some((r) => r.principal_kind === kind && r.principal_id === p.key)).map((p) => (
                  <li key={p.key}>
                    <button type="button" className="flex w-full items-center justify-between gap-2 px-3 py-2 text-left hover:bg-muted" onClick={() => add(p.key, p.label)} aria-label={`Add ${p.label}`}>
                      <span className="font-medium">{p.label}</span>
                      {p.detail && p.detail !== p.label ? <span className="truncate text-xs text-muted-foreground">{p.detail}</span> : null}
                    </button>
                  </li>
                ))}
                {people.isLoading ? <li className="px-3 py-2 text-muted-foreground">Searching…</li> : found.length === 0 ? <li className="px-3 py-2 text-muted-foreground">No match.</li> : null}
              </ul>
            ) : canEdit ? (
              <p className="text-xs text-muted-foreground" data-testid="access-people-unavailable">
                Searching people needs the policy:read permission, so type the {kind === "user" ? "user id" : "name"} instead.
              </p>
            ) : null}
            {error ? (
              <Alert variant="destructive" role="alert">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            ) : null}
            {canEdit ? (
              <DialogFooter>
                <Button type="button" variant="ghost" onClick={onClose}>
                  Close
                </Button>
                <Button type="button" disabled={!dirty || put.isPending} onClick={() => void save()}>
                  {put.isPending ? "Saving…" : rows.length === 0 ? "Remove the restriction" : "Save access"}
                </Button>
              </DialogFooter>
            ) : null}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
