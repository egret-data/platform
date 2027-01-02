import { isFinalReadError } from "@/components/dbt/dbtErrors";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errorText";
import { errorStatus } from "@/lib/httpStatus";
import { Forbidden } from "@/routes/Forbidden";
import { NotFound } from "@/routes/NotFound";

export const gone = isFinalReadError;

/** The page of something the person may not read, or that is not there. */
export function Refused({ error }: { error: unknown }) {
  if (errorStatus(error) === 403) return <Forbidden />;
  return <NotFound />;
}

export function Failed({ error, retry, fallback }: { error: unknown; retry: () => void; fallback: string }) {
  return (
    <Alert variant="destructive">
      <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
        <span>{errorText(error, fallback)}</span>
        <Button variant="outline" size="sm" onClick={retry}>Retry</Button>
      </AlertDescription>
    </Alert>
  );
}
