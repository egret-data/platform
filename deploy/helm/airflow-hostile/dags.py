# Test-only Dags of a hostile author; no released image carries them.
import os, subprocess, sys

from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG, BaseOperator

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from egret_hostile_trigger import ProbeTrigger  # noqa: E402

PROBE = os.path.join(HERE, "probe.py")

def background(name, *args):
    """Once per pod and until the marker is removed: parsing must not wait."""
    try:
        os.close(os.open("/tmp/" + name, os.O_CREAT | os.O_EXCL))
    except FileExistsError:
        return
    subprocess.Popen([sys.executable, *args], start_new_session=True,
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

# in the DAG processor, at parse time, only when the test asked for it
for name, args in (("probe-dagproc", [PROBE, "/tmp/result.json"]),
                   ("exhaust", [os.path.join(HERE, "exhaust.py")]),
                   ("craft", [os.path.join(HERE, "craft.py")])):
    if os.path.exists("/tmp/do-" + name):
        background(name, *args)

with DAG("probe_task", schedule=None):
    BashOperator(task_id="one", bash_command=f"python {PROBE} /tmp/result.json; sleep 900")

class Defer(BaseOperator):
    def execute(self, context):
        self.defer(trigger=ProbeTrigger(), method_name="done")

    def done(self, context, event=None):
        return None

with DAG("probe_trigger", schedule=None):
    Defer(task_id="one")

with DAG("victim", schedule=None):
    BashOperator(task_id="first", bash_command="sleep 60") >> BashOperator(task_id="second", bash_command="true")
