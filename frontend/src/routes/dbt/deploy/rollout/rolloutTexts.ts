/** Every sentence of the release page that is about Airflow or new with the page. */
export const T = {
  unknown: "Unknown step",
  noApproval: "No approval needed",
  approvedBy: (names: string) => `Approved by ${names}`,
  rejectedBy: (name: string) => `Rejected by ${name}`,
  waitingApproval: (n: number) => `Waiting for ${n} more ${n === 1 ? "approval" : "approvals"}`,
  checking: "DAG files load",
  pointing: (release: string) => `Airflow pointed at ${release}`,
  confirmingRunning: "Waiting for Airflow to load it",
  confirmed: (done: number, total: number) => `Airflow loaded ${done} of ${total} DAGs`,
  notConfirmed: (release: string) => `Airflow did not load ${release}`,
  loadedSoFar: (done: number, total: number) => `${done} of ${total} DAGs loaded.`,
  stillWaiting: (names: string[], more: number) => `Still waiting for ${names.join(", ")}${more > 0 ? ` and ${more} more` : ""}.`,
  putBack: (before: string | null) => (before ? `Put ${before} back` : "Airflow cleared"),
  seconds: (s: number) => `${s}s`,
  ofSeconds: (s: number, limit: number) => `${s} of ${limit}s`,
  deadline: (release: string, before: string | null, limit: number) =>
    `If Airflow has not loaded ${release} within ${limit} seconds, Egret ${before ? `puts ${before} back` : "clears Airflow"} and marks this deployment as failed.`,
  waitsForTry: (who: string, dag: string) => `Waits for ${who}'s try of ${dag}`,
  stopTry: "Stop the try",
  unconfirmed: (release: string) => `Airflow has not confirmed ${release}.`,
  olderDeployment: (release: string, env: string) => `An older deployment of ${release} to ${env}`,
  newestLink: "Show the newest",
  notDeployed: "Not deployed",
  runsNow: (release: string) => `Runs ${release} now.`,
  runsNothing: "Runs no release yet.",
  deploy: "Deploy…",
  dagsHeading: "DAGs in this release",
  noDags: "This release has no DAGs.",
  neverChecked: "The DAG files of this release have not been checked yet.",
  dag: "DAG",
  change: "Change",
  changeFrom: (release: string) => `Change from ${release}`,
} as const;

export const CODE_TEXT: Record<string, string> = {
  dags_do_not_load: "A DAG file of this release does not load.",
  dag_id_taken: "Another project of this Airflow instance has a DAG with the same name.",
  archive_failed: "The release could not be packed for Airflow.",
  archive_too_large: "The release is too large for Airflow.",
  not_confirmed: "Airflow did not load the release in time.",
  airflow_unreachable: "The Airflow instance does not answer.",
};

export const CHANGE_TEXT: Record<string, string> = { new: "New", changed: "Changed", none: "None", removed: "Removed" };

export const DAG_STATE_TEXT: Record<string, string> = { loaded: "Loaded", waiting: "Waiting", failed: "Failed", not_deployed: "Not deployed", unknown: "Unknown" };
