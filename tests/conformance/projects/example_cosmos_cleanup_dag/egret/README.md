# cleanup_dag — Egret pipeline and mapping

`pipeline.yaml` is the hand-written Egret equivalent of `airflow/cleanup_dag.py`; install it as
`pipelines/cleanup_dag.yml`. `egret.yml` goes at the root of the dbt project and lists the macro.

| Airflow / Cosmos | Egret | Notes |
|---|---|---|
| `DbtRunOperationOperator(macro_name="purge_old_rows", args={...})` | step `type: dbt.run_operation`, `params.macro`, `params.args` | The macro must be listed under `run_operations` in `egret.yml`. |
| `schedule="@daily"`, `start_date`, `catchup=False` | `partition` + one `schedule` trigger | As in `basic_cosmos_dag`. |
| `default_args={"retries": 0}` | No retry configuration | Steps have no automatic retry. |
| Operator `args` | `params.args` | Strings, whole numbers, booleans, and lists of those. No nested object, float or `null`. |

Writing the step needs the `pipeline:run_operation` permission (`ws_admin` by default).
