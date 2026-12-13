import type { ReactNode } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { errorText as plainErrorText } from "@/lib/errorText";

/**
 * The four-way branch every Explore list page opens with: loading, error, empty,
 * or data.
 *
 * Written out as a nested ternary in all six pages, and they have already drifted
 * — `Dashboards.tsx` checks `hasData` before `isError`, so a failed refetch that
 * still holds cached rows renders the table and swallows the error, while the
 * other five render the alert.
 *
 * **`isError` is checked before `hasData`, and empty is never used to stand in
 * for a failure.** Collapsing the two is the defect two account pickers shipped:
 * an operator was told to create a service account that already existed.
 */
export function ListStates({
  isLoading,
  isError,
  error,
  errorText,
  onRetry,
  hasData,
  skeletonCols,
  empty,
  children,
}: {
  isLoading: boolean;
  isError: boolean;
  error?: unknown;
  /** Shown when the thrown error carries no message of its own. */
  errorText: string;
  /** Adds a Retry button to the error alert. */
  onRetry?: () => void;
  hasData: boolean;
  skeletonCols: number;
  empty: ReactNode;
  children: ReactNode;
}) {
  if (isLoading) return <ListSkeleton cols={skeletonCols} />;
  if (isError) {
    // `|| errorText`, not `??`: a message-less `UnauthorizedError` and an
    // `ApiError` built from an empty `statusText` both produce "", which `??`
    // would happily render as a blank alert.
    // A 403 or 5xx says so in plain words (`plainErrorText`), not the bare
    // "forbidden" the server sends.
    const message = plainErrorText(error, errorText);
    return (
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{message}</span>
          {onRetry ? (
            <Button variant="outline" size="sm" onClick={onRetry}>
              Retry
            </Button>
          ) : null}
        </AlertDescription>
      </Alert>
    );
  }
  if (!hasData) return <>{empty}</>;
  return <>{children}</>;
}
