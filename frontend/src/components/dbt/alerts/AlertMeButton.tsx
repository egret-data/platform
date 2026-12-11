import { useState } from "react";
import { Bell } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { DbtAlertDialog, type DbtAlertPreset } from "./DbtAlertDialog";

/** "Alert me": opens "New dbt alert". Left out for someone without `alert:manage` or `dbt:read`. */
export function AlertMeButton({ ws, projectId, envId, preset, label = "Alert me", ariaLabel }: { ws: string; projectId: string; envId: string | undefined; preset: DbtAlertPreset; label?: string; ariaLabel?: string }) {
  const can = useWorkspacePermission();
  const [open, setOpen] = useState(false);
  if (!can("alert:manage") || !can("dbt:read")) return null;
  return (
    <>
      <Button size="sm" variant="outline" aria-label={ariaLabel ?? label} onClick={() => setOpen(true)}>
        <Bell aria-hidden /> {label}
      </Button>
      {open ? <DbtAlertDialog ws={ws} projectId={projectId} environmentId={envId} preset={preset} open={open} onOpenChange={setOpen} /> : null}
    </>
  );
}
