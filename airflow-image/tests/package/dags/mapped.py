from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG

with DAG("mapped", schedule=None):
    BashOperator.partial(task_id="many").expand(bash_command=["true", "true"])
