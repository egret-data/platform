# Golden results — demo_dwh

**Golden not recorded yet.** No Airflow golden has been recorded for this project yet. Recording
is owned by the `lib/golden` task (Airflow 3.4.1 + Cosmos 1.16.0 against the same Trino data,
once the pinned private source is available to that task).

The files in this directory are a sentinel only: their keys are `__sentinel__` / `"pending"`.
The harness detects this sentinel before starting a stack and exits **7** with the message
`golden not recorded yet`, which is distinct from exit 1 (a real mismatch). `demo_dwh` is not in
the nightly matrix while this sentinel is in place.

Recording command:

```sh
make -C tests/conformance golden PROJECT=demo_dwh
```
