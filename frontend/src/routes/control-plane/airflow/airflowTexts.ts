// The words of the Airflow screens. Every value of the contract has its own, so a new one fails the type check.
import type { AirflowCheckName, AirflowComponentName, AirflowPhase, AirflowReason, AirflowTier } from "@/api/generated/model";
import type { StatusTone } from "@/components/ui/status-badge";

export const TIER_TEXT: Record<AirflowTier, string> = { production: "Production", non_production: "Non-production" };

export const CREATING_PHASES = ["waiting", "checking", "installing", "migrating", "starting"] as const;
export type CreatingPhase = (typeof CREATING_PHASES)[number];
export const isCreating = (phase: AirflowPhase): phase is CreatingPhase => (CREATING_PHASES as readonly string[]).includes(phase);

export const STEP_TEXT: Record<CreatingPhase, string> = {
  waiting: "Waiting to start",
  checking: "Checking the namespace and its network",
  installing: "Creating keys and the database, then checking database, network and logs",
  migrating: "Preparing the Airflow database",
  starting: "Starting Airflow",
};

// A newer server may send a value this build does not know: every lookup below has an answer for that.
const known = <T,>(map: Record<string, T>, key: string): T | undefined => (Object.hasOwn(map, key) ? map[key] : undefined);

export const tierText = (tier: AirflowTier) => known(TIER_TEXT, tier) ?? "Unknown";
export const componentText = (component: AirflowComponentName) => known(COMPONENT_TEXT, component) ?? component;
export const isKnownPhase = (phase: AirflowPhase) => known(PHASE_BADGE, phase) !== undefined;
export const phaseBadge = (phase: AirflowPhase) => known(PHASE_BADGE, phase) ?? ({ text: "Unknown", tone: "neutral" } as const);

const ON_DATABASE = "Run this on the PostgreSQL server, then try again:";
const ON_CLUSTER = "Run this against the Kubernetes cluster, then try again:";
const RUN_WHERE: Record<AirflowReason, string> = {
  namespace: ON_CLUSTER,
  admission_policy: ON_CLUSTER,
  network_policy: ON_CLUSTER,
  database_access: ON_DATABASE,
  database_unreachable: ON_DATABASE,
  keys: ON_CLUSTER,
  log_store: "Run this on the log store, then try again:",
  image: ON_CLUSTER,
  migration: ON_DATABASE,
  quota: ON_CLUSTER,
};
export const runWhere = (reason: string | null | undefined) => known(RUN_WHERE, reason ?? "") ?? "Run this, then try again:";

const BEING_CREATED = { text: "Being created", tone: "primary" } as const;
export const PHASE_BADGE: Record<AirflowPhase, { text: string; tone: StatusTone }> = {
  waiting: BEING_CREATED,
  checking: BEING_CREATED,
  installing: BEING_CREATED,
  migrating: BEING_CREATED,
  starting: BEING_CREATED,
  running: { text: "Running", tone: "success" },
  degraded: { text: "Degraded", tone: "highlight" },
  stopping: { text: "Stopping", tone: "primary" },
  stopped: { text: "Stopped", tone: "neutral" },
  blocked: { text: "Blocked", tone: "destructive" },
  deleting: { text: "Being deleted", tone: "primary" },
  deleted: { text: "Deleted", tone: "inactive" },
};

export const COMPONENT_TEXT: Record<AirflowComponentName, string> = {
  api_server: "API server",
  scheduler: "Scheduler",
  dag_processor: "DAG processor",
  triggerer: "Triggerer",
};

export const CHECK_TEXT: Record<AirflowCheckName, { name: string; what: string }> = {
  namespace: { name: "Namespace", what: "Egret may create and remove what the instance needs there" },
  network: { name: "Network", what: "Other instances, Egret's database and the engines' admin ports cannot be reached" },
  database: { name: "Database", what: "The instance can open its own database only" },
  keys: { name: "Keys", what: "The instance has keys of its own, shared with no other" },
  logs: { name: "Logs", what: "Only the folder of this instance can be read and written" },
  task_pods: { name: "Task pods", what: "The cluster refuses pods that ask for more than they may" },
  api_access: { name: "Airflow API", what: "Only Egret and this instance can call it" },
};

export const REASON_TEXT: Record<AirflowReason, { title: string; why: string }> = {
  namespace: { title: "The namespace cannot be used", why: "It is missing, or Egret is not allowed to work in it." },
  admission_policy: { title: "The cluster does not refuse unsafe pods here", why: "Airflow is not started until the namespace has its admission policy." },
  network_policy: { title: "The network rules are not enforced", why: "Without them this instance could reach others, so it was not started." },
  database_access: { title: "The database refused the instance", why: "Airflow keeps its run history there, so it was not started." },
  database_unreachable: { title: "The database cannot be reached", why: "Airflow keeps its run history there. Check that the server is up and that the network allows it." },
  keys: { title: "The keys could not be created", why: "Airflow needs keys of its own to start." },
  log_store: { title: "The log folder cannot be used", why: "Airflow writes the log of every task there." },
  image: { title: "The Airflow image cannot be pulled", why: "Check the image name and that the cluster may pull it." },
  migration: { title: "The Airflow database could not be prepared", why: "The upgrade of the database stopped with an error." },
  quota: { title: "The namespace has no room", why: "A resource quota of the cluster refused the pods." },
};

const UNKNOWN_REASON = { title: "Airflow could not be started", why: "The Events tab says what happened." };

/** A newer server may send a reason this build does not know. */
export function reasonText(reason: string | null | undefined): { title: string; why: string } {
  return reason && Object.hasOwn(REASON_TEXT, reason) ? REASON_TEXT[reason as AirflowReason] : UNKNOWN_REASON;
}
