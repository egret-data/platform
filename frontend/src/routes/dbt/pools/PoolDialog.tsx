import { useState } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useDbtCreatePool, useDbtUpdatePool } from "@/api/generated/dbt/dbt";
import type { DbtPoolDto } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { errCode } from "@/routes/dbt/pipelines/pipelineModel";

const NAME = /^[a-z][a-z0-9_]{0,40}$/;
const whole = (v: string) => /^\d+$/.test(v.trim()) && Number(v) >= 1 && Number(v) <= 256;

/** Create (no `pool`) or edit a pool. The name is fixed once created. */
export function PoolDialog({ ws, pool, onClose, onSaved }: { ws: string; pool?: DbtPoolDto; onClose: () => void; onSaved: () => void }) {
  const [name, setName] = useState(pool?.name ?? "");
  const [prod, setProd] = useState(String(pool?.slots.production ?? 2));
  const [stg, setStg] = useState(String(pool?.slots.staging ?? 1));
  const [desc, setDesc] = useState(pool?.description ?? "");
  const [error, setError] = useState<string | null>(null);
  const create = useDbtCreatePool();
  const update = useDbtUpdatePool();
  const busy = create.isPending || update.isPending;

  const problem = !pool && !NAME.test(name) ? "Name: lower case letters, digits and _, starting with a letter (up to 41 characters)." : !whole(prod) || !whole(stg) ? "Slots are whole numbers from 1 to 256." : null;
  const lowering = pool && (Number(prod) < pool.used.production || Number(stg) < pool.used.staging);

  const save = async () => {
    setError(null);
    const slots = { production: Number(prod), staging: Number(stg) };
    const description = desc.trim() === "" ? null : desc.trim();
    try {
      if (pool) await update.mutateAsync({ workspace: ws, name: pool.name, data: { slots, description } });
      else await create.mutateAsync({ workspace: ws, data: { name, slots, description } });
      onSaved();
      onClose();
    } catch (e) {
      const c = errCode(e);
      setError(c === "pool_exists" ? "A pool with this name already exists." : c === "slots_invalid" ? "Slots are whole numbers from 1 to 256." : c === "pool_not_found" ? "This pool was deleted meanwhile." : errorText(e, "Could not save the pool."));
    }
  };

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent data-testid="pool-dialog">
        <DialogHeader>
          <DialogTitle>{pool ? `Edit ${pool.name}` : "New pool"}</DialogTitle>
          <DialogDescription>Slots are how many runs may hold the pool at once.</DialogDescription>
        </DialogHeader>
        <div className="grid gap-3">
          {!pool ? (
            <div className="grid gap-1">
              <Label htmlFor="pool-name">Name</Label>
              <Input id="pool-name" value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" />
            </div>
          ) : null}
          <div className="grid grid-cols-2 gap-3">
            <div className="grid gap-1">
              <Label htmlFor="pool-prod">Production slots</Label>
              <Input id="pool-prod" inputMode="numeric" value={prod} onChange={(e) => setProd(e.target.value)} />
            </div>
            <div className="grid gap-1">
              <Label htmlFor="pool-stg">Staging slots</Label>
              <Input id="pool-stg" inputMode="numeric" value={stg} onChange={(e) => setStg(e.target.value)} />
            </div>
          </div>
          <div className="grid gap-1">
            <Label htmlFor="pool-desc">Description</Label>
            <Input id="pool-desc" value={desc} onChange={(e) => setDesc(e.target.value)} />
          </div>
          {lowering ? <p className="text-sm text-muted-foreground" data-testid="lowering-note">More runs hold slots than the new limit. It applies as runs finish.</p> : null}
          {name !== "" || pool ? (problem ? <p className="text-sm text-destructive" data-testid="pool-problem">{problem}</p> : null) : null}
          {error ? (
            <Alert variant="destructive" data-testid="pool-error">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button data-testid="save-pool" disabled={busy || !!problem} onClick={() => void save()}>
            {pool ? "Save" : "Create pool"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
