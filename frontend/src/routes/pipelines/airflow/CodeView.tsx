import { ListStates } from "@/components/explore/ListStates";
import MonacoEditor from "@/components/monaco/MonacoEditor";
import { useCode } from "./runsApi";

const MISSING = {
  archive_gone: "The files of this release are no longer kept.",
  not_in_release: "This DAG is not in the current release.",
};

/** The DAG file of the release, read only. */
export function CodeView({ ws, env, dag }: { ws: string; env: string; dag: string }) {
  const read = useCode(ws, env, dag);
  const code = read.data;
  return (
    <ListStates
      isLoading={read.isPending}
      isError={read.isError}
      error={read.error}
      errorText="The code could not be read."
      onRetry={() => void read.refetch()}
      hasData={code !== undefined}
      skeletonCols={1}
      empty={null}
    >
      {code && (code.missing || code.text === null) ? (
        <p className="text-sm text-muted-foreground">{(code.missing && MISSING[code.missing]) || "There is no code to show."}</p>
      ) : code ? (
        <div className="space-y-2">
          <p className="break-all text-sm text-muted-foreground">
            {[code.path, code.release ? `release ${code.release.label}` : null].filter(Boolean).join(" · ")}
          </p>
          {code.truncated ? <p className="text-sm">The file is long. Only its first part is shown.</p> : null}
          <div className="h-[32rem] overflow-hidden rounded-md border">
            <MonacoEditor
              language="python"
              value={code.text ?? ""}
              options={{ readOnly: true, minimap: { enabled: false }, scrollBeyondLastLine: false, links: false }}
            />
          </div>
        </div>
      ) : null}
    </ListStates>
  );
}
