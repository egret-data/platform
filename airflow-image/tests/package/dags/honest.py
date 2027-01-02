from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG

with DAG("honest", schedule=None):
    BashOperator(task_id="one", bash_command="true", executor_config={"any": "value"})
