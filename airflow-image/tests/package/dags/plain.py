from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG

with DAG("plain", schedule=None):
    BashOperator(task_id="one", bash_command="true")
