import { useState } from "react";
import { Sheet } from "lucide-react";
import { useNavigate, useParams } from "react-router-dom";
import { toast } from "sonner";

import { sourceForbiddenObject, useWorkbookMutations } from "@/api/sheets";
import type { TabSource } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { useWorkspaceFeatures, useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { errorText } from "@/lib/errorText";

/** Whether this reader may start a workbook here: the `sheets` entitlement and `sheet:write`. */
export function useCanCreateWorkbook(): boolean {
  const features = useWorkspaceFeatures();
  const holds = useWorkspacePermission();
  return features.includes("sheets") && holds("sheet:write");
}

/**
 * "Open in Sheets" (spec §7): makes a workbook named after the source and opens it. Withheld, not
 * disabled, without `sheet:write` or with the feature off, so a page never advertises what it cannot do.
 * A `403 source_forbidden` is said in words, with the Access requests link, instead of a toast that
 * vanishes.
 */
export function OpenInSheetsButton({
  source,
  name,
  size = "sm",
  variant = "outline",
  className,
}: {
  source: TabSource;
  name: string;
  size?: "sm" | "default";
  variant?: "outline" | "ghost" | "default";
  className?: string;
}) {
  const ws = useParams().workspace!;
  const nav = useNavigate();
  const can = useCanCreateWorkbook();
  const { create } = useWorkbookMutations(ws);
  const [forbidden, setForbidden] = useState<string | null>(null);
  if (!can) return null;

  async function open() {
    setForbidden(null);
    try {
      const w = await create.mutateAsync({ name, source });
      nav(`/explore/${ws}/sheets/${w.id}`);
    } catch (e) {
      const object = sourceForbiddenObject(e);
      if (object) setForbidden(object);
      else toast.error(errorText(e));
    }
  }

  return (
    <>
      <Button size={size} variant={variant} className={`gap-1.5 ${className ?? ""}`} disabled={create.isPending} onClick={open}>
        <Sheet className="h-4 w-4" aria-hidden /> Open in Sheets
      </Button>
      {forbidden && <div className="basis-full"><SourceForbidden ws={ws} object={forbidden} /></div>}
    </>
  );
}
