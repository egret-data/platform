This dbt project exists so the `cleanup_dag` DAG's `purge_old_rows` macro can run: it holds the
seed `events` and the macro only, no models.
