import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

/** Commits arrived after the ones on screen. */
export function NewCommitsNotice({ onReload }: { onReload: () => void }) {
  return (
    <Alert role="status" data-testid="new-commits">
      <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
        <span>New commits were pushed. Reload to review them.</span>
        <Button type="button" size="sm" variant="outline" onClick={onReload}>
          Reload
        </Button>
      </AlertDescription>
    </Alert>
  );
}
