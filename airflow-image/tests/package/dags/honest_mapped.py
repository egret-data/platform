from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG

with DAG("honest_mapped", schedule=None):
    BashOperator.partial(task_id="many", executor_config={"any": "value"}).expand(bash_command=["true", "true"])
