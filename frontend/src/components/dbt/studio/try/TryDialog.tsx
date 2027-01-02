import { useEffect, useId, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { keepPreviousData, useQueryClient } from "@tanstack/react-query";
import { Play } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { getDbtDbtListTriesQueryKey, getDbtGitStatusQueryKey, useDbtDbtCreateTry, useDbtDbtGetTryOptions } from "@/api/generated/dbt/dbt";
import type { DbtDagCheck, DbtDagCheckError } from "@/api/generated/model";
import { dbtErrorMessage } from "../../dbtErrors";
import type { StudioFiles } from "../useStudioFiles";
import type { StudioGit } from "../useStudioGit";
import { CHECK_REASON, T, capitalize, dagsOfFile, needsPush, realTasks, sharedText, shortCommit } from "./tryTexts";
import { isCheckOver, optionsRefusal, refusalOf, useDagCheck, type Refusal } from "./useTry";

const OPTIONS_POLL_MS = 10_000;

type Props = {
  ws: string;
  projectId: string;
  envId: string;
  envName: string | null;
  branch: string;
  /** The DAG file the dialog was opened for. */
  path: string;
  files: StudioFiles;
  git: StudioGit;
  onClose: () => void;
  onStarted: () => void;
};

export function TryDialog(props: Props) {
  const { ws, projectId, envId, branch, path, files, git, onClose, onStarted } = props;
  const qc = useQueryClient();
  const { start: startCheck, check, error: checkError } = useDagCheck(ws, projectId);
  const [chosen, setChosen] = useState<string | null>(null);
  const dags = check?.state === "passed" ? dagsOfFile(check.dags, path) : [];
  const dag = dags.find((d) => d.dag_id === chosen) ?? dags[0];
  const optionsRead = useDbtDbtGetTryOptions(ws, projectId, envId, dag ? { dag_id: dag.dag_id } : undefined, {
    query: { retry: false, refetchInterval: OPTIONS_POLL_MS, gcTime: 0, placeholderData: keepPreviousData },
  });
  const options = optionsRead.data?.status === 200 ? optionsRead.data.data : null;
  const env = options?.environment_name ?? props.envName ?? "the environment";

  const status = git.status;
  const unsaved = files.tabs.some((t) => t.status === "ready" && t.text !== t.saved);
  const unpushed = status ? needsPush(status, unsaved) : null;
  // The change list may be as old as the last save: read it again.
  useEffect(() => {
    void qc.invalidateQueries({ queryKey: getDbtGitStatusQueryKey(ws, projectId) });
  }, [qc, ws, projectId]);
  const asked = useRef(false);
  useEffect(() => {
    if (unpushed !== false || asked.current) return;
    asked.current = true;
    void startCheck(branch);
  }, [unpushed, branch, startCheck]);

  const create = useDbtDbtCreateTry();
  const starting = useRef(false);
  const [refused, setRefused] = useState<Refusal | null>(null);
  const start = async () => {
    if (starting.current || !check || !dag) return;
    starting.current = true;
    setRefused(null);
    try {
      await create.mutateAsync({ workspace: ws, id: projectId, env: envId, data: { dag_check_id: check.id, dag_id: dag.dag_id, branch } });
      await qc.invalidateQueries({ queryKey: getDbtDbtListTriesQueryKey(ws, projectId) });
      onStarted();
      onClose();
    } catch (e) {
      setRefused(refusalOf(e, "The try could not be started."));
    } finally {
      starting.current = false;
    }
  };

  const refusal = refused ?? (options && !options.allowed && options.refusal ? optionsRefusal(options.refusal) : null);
  const optionsError = optionsRead.error && !options ? dbtErrorMessage(optionsRead.error, `What a try on ${env} would do could not be read.`) : null;
  const passed = unpushed === false && dag !== undefined && check !== null;

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle className="break-words">{dag ? `Try ${dag.dag_id} on ${env}` : `Try on ${env}`}</DialogTitle>
          <DialogDescription>Egret puts your branch on {env} and runs the DAG once.</DialogDescription>
        </DialogHeader>

        <div className="min-w-0 space-y-4 text-sm">
          {unpushed === null ? <p role="status">Reading your changes…</p> : null}
          {unpushed ? <CommitFirst files={files} git={git} /> : null}
          {unpushed === false ? <CheckState check={check} error={checkError} env={env} onAgain={() => void startCheck(branch)} /> : null}
          {unpushed === false && check?.state === "passed" && !dag ? <p>{T.noDag}</p> : null}

          {passed && dags.length > 1 ? (
            <RadioGroup aria-label="DAG" value={dag.dag_id} onValueChange={setChosen}>
              {dags.map((d) => (
                <Label key={d.dag_id} className="flex min-w-0 items-center gap-2 font-normal">
                  <RadioGroupItem value={d.dag_id} />
                  <span className="min-w-0 break-all">{d.dag_id}</span>
                </Label>
              ))}
            </RadioGroup>
          ) : null}

          {passed ? (
            <>
              {status && status.behind > 0 ? <p className="font-medium">{T.newer}</p> : null}
              <dl className="grid grid-cols-[9rem_minmax(0,1fr)] gap-y-2">
                <Row term="Branch" value={branch} mono />
                <Row term="Commit" value={shortCommit(check.commit)} mono />
                {options ? <Row term={`${capitalize(env)} now`} value={options.release_now ? `Release ${options.release_now.label}` : "No release"} /> : null}
                <Row term="Writes to" value={`${capitalize(env)} tables only`} />
              </dl>
            </>
          ) : null}

          {passed && options && !refusal ? (
            <div className="space-y-2 break-words rounded-lg border border-highlight/50 bg-highlight/10 p-4">
              <p>
                <strong>{capitalize(env)} is shared.</strong> {sharedText(env, options.release_now?.label ?? null)}
              </p>
              <p>
                <strong>{T.keptTables(env)}</strong> {options.release_now ? `Putting ${options.release_now.label} back does not undo it.` : `Clearing ${env} does not undo it.`}
              </p>
              <p>
                <strong>Every task really runs.</strong> {realTasks(dag.tasks)}
              </p>
              {options.scheduled_jobs > 0 ? <p>{T.jobs}</p> : null}
              {options.active_runs.length > 0 ? (
                <p>
                  In progress now: {options.active_runs.join(", ")}. {options.release_now ? `These runs go on with ${options.release_now.label}.` : "These runs go on."}
                </p>
              ) : null}
            </div>
          ) : null}

          {refusal ? <Refused ws={ws} projectId={projectId} refusal={refusal} releaseId={options?.release_now?.id} /> : null}
          {optionsError ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{optionsError}</AlertDescription>
            </Alert>
          ) : null}
        </div>

        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          {passed && options && !refusal ? (
            <Button disabled={create.isPending} onClick={() => void start()}>
              <Play className="mr-1 h-4 w-4" aria-hidden /> Start the try
            </Button>
          ) : null}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function Row({ term, value, mono }: { term: string; value: string; mono?: boolean }) {
  return (
    <>
      <dt className="text-muted-foreground">{term}</dt>
      <dd className={mono ? "min-w-0 break-all font-mono" : "min-w-0 break-words"}>{value}</dd>
    </>
  );
}

function CommitFirst({ files, git }: { files: StudioFiles; git: StudioGit }) {
  const [message, setMessage] = useState("");
  const [failure, setFailure] = useState<string | null>(null);
  const [pushOnly, setPushOnly] = useState(false);
  const [busy, setBusy] = useState(false);
  const id = useId();
  const dirty = files.tabs.filter((t) => t.status === "ready" && t.text !== t.saved);
  const nothingToCommit = dirty.length === 0 && (git.status?.changes.length ?? 0) === 0;
  const push = pushOnly || nothingToCommit;

  const submit = async () => {
    setBusy(true);
    setFailure(null);
    try {
      if (!push) for (const tab of dirty) if (!(await files.save(tab.path))) return setFailure(`${tab.path} could not be saved.`);
      const r = push ? await git.push() : await git.commitAndSync(message.trim());
      if (r.ok) return;
      setFailure(dbtErrorMessage(r.error, "The git action failed."));
      if (r.stage === "push") setPushOnly(true);
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <p>{push ? T.notPushedOnly : T.notPushed}</p>
      {push ? null : (
        <div className="space-y-1.5">
          <Label htmlFor={id}>Commit message</Label>
          <Input id={id} value={message} onChange={(e) => setMessage(e.target.value)} />
        </div>
      )}
      {failure ? (
        <Alert variant="destructive" role="alert">
          <AlertDescription className="break-words">{failure}</AlertDescription>
        </Alert>
      ) : null}
      <Button type="submit" disabled={busy || (!push && message.trim() === "")}>
        {push ? "Push" : "Commit and sync"}
      </Button>
    </form>
  );
}

function where(e: DbtDagCheckError) {
  return e.line ? `${e.file}, line ${e.line}` : e.file;
}

function CheckState({ check, error, env, onAgain }: { check: DbtDagCheck | null; error: string | null; env: string; onAgain: () => void }) {
  if (error)
    return (
      <div className="space-y-2">
        <Alert variant="destructive" role="alert">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
        <Button variant="outline" size="sm" onClick={onAgain}>
          Try again
        </Button>
      </div>
    );
  if (!check || !isCheckOver(check.state)) return <p role="status">{T.checking}</p>;
  if (check.state === "failed")
    return (
      <div className="space-y-2">
        <ul className="space-y-2" aria-label="DAG errors">
          {check.errors.map((problem, i) => (
            <li key={i} className="break-words">
              <span className="font-mono text-xs">{where(problem)}</span>
              <span className="block whitespace-pre-wrap">{problem.message}</span>
            </li>
          ))}
        </ul>
        <p className="font-medium">{capitalize(env)} was not touched.</p>
      </div>
    );
  if (check.state === "errored")
    return (
      <div className="space-y-2">
        <p role="alert">{check.reason ? CHECK_REASON[check.reason] : T.checkFailed}</p>
        {check.log_tail ? (
          <pre className="whitespace-pre-wrap break-words rounded-md border bg-muted p-2 text-xs">
            {check.log_tail}
          </pre>
        ) : null}
        <Button variant="outline" size="sm" onClick={onAgain}>
          Try again
        </Button>
      </div>
    );
  return null;
}

function Refused({ ws, projectId, refusal, releaseId }: { ws: string; projectId: string; refusal: Refusal; releaseId: string | undefined }) {
  const base = `/pipelines/${ws}/deploy/${projectId}`;
  const held = refusal.try;
  const to = refusal.deploymentId ? `${base}/deployments/${refusal.deploymentId}` : held && releaseId ? `${base}/releases/${releaseId}` : null;
  return (
    <Alert role="alert">
      <AlertDescription className="space-y-1 break-words">
        <p>{refusal.message}</p>
        {held ? (
          <p>
            {held.started_by?.display_name ?? "Someone"} is trying {held.dag_id}, started <RelativeTime iso={held.since} />.
          </p>
        ) : null}
        {to ? (
          <Link className="font-medium underline" to={to}>
            Open the release page
          </Link>
        ) : null}
      </AlertDescription>
    </Alert>
  );
}
