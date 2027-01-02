// Mocked answers of the Airflow API, typed by the generated client. Used by the component tests and the mock e2e
// spec, so it imports types only, by relative path.
import type { AirflowInstance } from "../../../../api/generated/model/airflowInstance";
import type { AirflowInstanceDetail } from "../../../../api/generated/model/airflowInstanceDetail";
import type { AirflowWorkspaceEnvironment } from "../../../../api/generated/model/airflowWorkspaceEnvironment";
import type { AirflowWorkspaceInstanceList } from "../../../../api/generated/model/airflowWorkspaceInstanceList";
import type { AirflowOptions } from "../../../../api/generated/model/airflowOptions";
import type { AirflowWorkspaceInstance } from "../../../../api/generated/model/airflowWorkspaceInstance";
import type { WorkspaceDto } from "../../../../api/generated/model/workspaceDto";

export const NOW = "2027-01-02T03:10:00Z";

export function instance(over: Partial<AirflowInstance> = {}): AirflowInstance {
  return {
    id: "i1", name: "sales-prod", workspace_id: "w1", workspace_name: "Sales", tier: "production",
    namespace: "airflow-1", desired: "running", delete_data: false, max_task_pods: 20, phase: "running",
    phase_since: NOW, version: "3.4.1", generation: 1, observed_generation: 1, created_at: "2026-12-21T03:00:00Z",
    ...over,
  };
}

export function detail(over: Partial<AirflowInstance> = {}, rest: Partial<AirflowInstanceDetail> = {}): AirflowInstanceDetail {
  return {
    instance: instance(over),
    components: [
      { component: "api_server", ready: true },
      { component: "scheduler", ready: true },
      { component: "dag_processor", ready: true },
      { component: "triggerer", ready: true },
    ],
    checks: [
      { check: "network", state: "passed", checked_at: NOW },
      { check: "database", state: "passed", checked_at: NOW },
      { check: "task_pods", state: "passed", checked_at: NOW },
      { check: "logs", state: "not_checked", checked_at: null },
      { check: "api_access", state: "passed", checked_at: NOW },
    ],
    environments: [{ environment_id: "e1", environment_name: "production", project_id: "p1", project_name: "shop" }],
    events: [{ at: NOW, phase: "running", message: "Airflow started" }],
    keys: [],
    namespace_gone: false,
    ...rest,
  };
}

export function options(over: Partial<AirflowOptions> = {}): AirflowOptions {
  return { configured: true, missing: [], namespaces: ["airflow-4", "airflow-5"], max_task_pods: 20, database_mode: "managed", version: "3.4.1", ...over };
}

export function workspace(id: string, name: string): WorkspaceDto {
  return { id, name, slug: name.toLowerCase(), status: "active", created_at: NOW } as WorkspaceDto;
}

export function wsInstance(over: Partial<AirflowWorkspaceInstance> = {}): AirflowWorkspaceInstance {
  return { id: "i1", name: "sales-prod", tier: "production", state: "running", version: "3.4.1", environments: [], ...over };
}

export function wsEnvironment(over: Partial<AirflowWorkspaceEnvironment> = {}): AirflowWorkspaceEnvironment {
  return { environment_id: "e1", environment_name: "production", deployment_type: "production", project_id: "p1", project_name: "shop", instance_id: null, ...over };
}

export function wsView(over: Partial<AirflowWorkspaceInstanceList> = {}): AirflowWorkspaceInstanceList {
  return { enabled: true, instances: [wsInstance()], environments: [wsEnvironment()], ...over };
}
