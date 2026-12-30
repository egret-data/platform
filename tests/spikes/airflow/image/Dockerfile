# The spike image: Airflow 3.4.1, Cosmos 1.16.1 and the dbt pins of the plan.
FROM apache/airflow:3.4.1

USER airflow
RUN pip install --no-cache-dir \
    "apache-airflow==3.4.1" \
    "astronomer-cosmos==1.16.1" \
    "dbt-core==1.10.23" \
    "dbt-trino==1.10.6" \
    "dbt-starrocks==1.12.3"
COPY --chown=airflow:root dags/ /opt/airflow/dags/
COPY --chown=airflow:root egret_spike/ /opt/airflow/egret_spike/
ENV PYTHONPATH=/opt/airflow:/opt/airflow/dags
