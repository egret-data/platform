import type { ReactNode } from "react";
import { isFinalReadError } from "@/components/dbt/dbtErrors";
import { ListStates } from "@/components/explore/ListStates";
import { Failed } from "./Refused";

type Read = { data: unknown; error: unknown; isError: boolean; isPending: boolean; refetch: () => unknown };

/**
 * `ListStates` for a read that is asked again and again: one that fails in the background says so above what is
 * there. Only 403 and 404 take it away.
 */
export function ReadStates({
  read,
  errorText,
  skeletonCols,
  hasData = read.data !== undefined,
  empty = null,
  children,
}: {
  read: Read;
  errorText: string;
  skeletonCols: number;
  hasData?: boolean;
  empty?: ReactNode;
  children: ReactNode;
}) {
  const lost = read.isError && (read.data === undefined || isFinalReadError(read.error));
  const retry = () => void read.refetch();
  return (
    <>
      {read.isError && !lost ? <Failed error={read.error} retry={retry} fallback={errorText} /> : null}
      <ListStates
        isLoading={read.isPending}
        isError={lost}
        error={read.error}
        errorText={errorText}
        onRetry={retry}
        hasData={hasData}
        skeletonCols={skeletonCols}
        empty={empty}
      >
        {children}
      </ListStates>
    </>
  );
}
