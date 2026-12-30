# Golden results — g2_dataset_conditions

Recorded with `tests/conformance/run.sh --record-golden g2_dataset_conditions` on 2026-12-30 from
Airflow 3.4.1 + astronomer-cosmos 1.16.1 + dbt-core 1.10.23 + dbt-trino 1.10.6 against the same
throw-away Trino stack as the Egret run (fixed recording schema
`conf_g2_dataset_conditions_golden`).

The recorder loads all four DAGs (`consumer`, `produce_a`, `produce_b`, `produce_c`), unpauses
them, triggers the producers in scenario order with the step's partition as the logical date and
observes how many new consumer DAG runs Airflow creates after each consumer step:

- only `raw_a` on 2026-01-01: 0 consumer runs;
- `raw_a` + `raw_b` on 2026-01-01: 1 consumer run;
- republishing `raw_a` on 2026-01-01: still 1 consumer run;
- `raw_c` alone on 2026-01-02: a second consumer run.

Plain Airflow's `(raw_a & raw_b) | raw_c` answered exactly as the scenario expects: the recorded
`tables.json`, `nodes.json` and `assets.json` are the same as the earlier sentinel golden (the
asset list is now sorted), so the difference list is empty. Cosmos's model-level URI asset events
(GUIDE_GAPS gap 7) are not recorded; the scenario's declared outlet assets `raw_a`, `raw_b`,
`raw_c` and the consumer run events are.

- `tables.json`: 4 tables (`raw_a`, `raw_b`, `raw_c`, `consumer`), row counts and checksums.
- `nodes.json`: 10 nodes — four producer runs (`produce_a@2026-01-01#1`, `#2`, `produce_b`,
  `produce_c`), two consumer runs (`consumer@2026-01-01#1`, `consumer@2026-01-02#1`) and the four
  `consumer_step.*` observations.
- `assets.json`: 6 events — four producer publications and two consumer runs.
- `provenance.json`: recorder `airflow`, Airflow 3.4.1, Cosmos 1.16.1, the image digest, the six
  DAG runs and the recording time.
