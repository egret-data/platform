# Golden results — g2_dataset_conditions

This directory holds a **sentinel golden** only. It was produced from the real Egret run of this
project on the conformance stack (2026-12-16) to make `run.sh` reach `compare`; it was **not**
recorded from Airflow 3.4.1 + Cosmos 1.16.0. The Airflow golden recorder is owned by Task B
(`make golden PROJECT=g2_dataset_conditions`); replace these three files with the recorded Airflow
golden once that lands.

The sentinel asserts the four scenario outcomes: no consumer run for `2026-01-01` after only
`raw_a`; one run after `raw_a` + `raw_b`; still one run after republishing `raw_a`; one run for
`2026-01-02` after `raw_c` alone.
