FROM apache/airflow:3.4.1

USER airflow
RUN pip install --no-cache-dir \
    "astronomer-cosmos==1.16.0" \
    "dbt-core==1.10.23" \
    "dbt-trino==1.10.6" \
    "dbt-starrocks==1.12.3" \
    "psycopg2-binary"
