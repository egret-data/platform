# Golden results — demo_dwh

**Pending.** No Airflow golden has been recorded for this project yet. Recording is owned by the
`lib/golden` task (Airflow 3.4.1 + Cosmos 1.16.0 against the same Trino data, once the pinned
source is available to that task).

The files in this directory are a sentinel only: their keys are `__sentinel__` / `"pending"`
so the harness passes its non-empty-golden guard and a real run reaches the compare step. They
are **not** expected to match: compare will report the real `dim_date` / `seed_market_holidays`
tables and nodes as unexpected and the sentinel as missing, and `run.sh demo_dwh` exits 1 until
real golden results are recorded. That is intentional while golden is pending.

Recording command once `lib/golden` lands:

```sh
make -C tests/conformance golden PROJECT=demo_dwh
```
