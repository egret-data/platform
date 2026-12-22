import { ArrowLeft, Sheet } from "lucide-react";
import { Link, useParams } from "react-router-dom";

import { useSheetsGetWorkbook } from "@/api/generated/sheets/sheets";
import { PageContainer } from "@/components/layout/PageContainer";
import { PageTitle } from "@/components/layout/PageTitle";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";

/**
 * The workbook screen's frame (F3): the title and a place for the tab strip and the grid. The real screen —
 * tabs, column menu, sort and filter, autosave, versions — is F4; this shell exists so the list, the create
 * dialog and every "Open in Sheets" button have somewhere to land.
 */
export default function SheetView() {
  const { workspace: ws = "", id = "" } = useParams();
  const { data, isLoading, isError, error } = useSheetsGetWorkbook(ws, id, { query: { retry: false } });
  const workbook = data && "name" in (data.data as object) ? (data.data as { name: string }) : null;

  return (
    <PageContainer>
      <Link to={`/explore/${ws}/sheets`} className="mb-2 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
        <ArrowLeft aria-hidden className="h-4 w-4" /> Sheets
      </Link>
      {isError ? (
        <p role="alert" className="text-sm text-destructive">{errorText(error, "Failed to load the workbook.")}</p>
      ) : isLoading ? (
        <Skeleton className="h-8 w-64" />
      ) : (
        <PageTitle className="flex items-center gap-2">
          <Sheet aria-hidden className="h-5 w-5 text-primary" />
          {workbook?.name ?? "Workbook"}
        </PageTitle>
      )}
      <div
        data-name="workbook-grid-area"
        className="mt-4 flex min-h-[320px] items-center justify-center rounded-md border border-dashed text-sm text-muted-foreground"
      >
        The grid opens here.
      </div>
    </PageContainer>
  );
}
