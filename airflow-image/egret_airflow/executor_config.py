"""An instance does not use executor_config: the column is not loaded, and the value a
serialized Dag carries is left out. Both are replaced in Airflow's classes at start-up; no
file of Airflow is changed, so an Airflow upgrade has to pass this package's tests."""
from airflow.serialization.serialized_objects import OperatorSerialization
from airflow.utils.sqlalchemy import ExecutorConfigType

original = OperatorSerialization.__dict__["populate_operator"]


def _empty(self, dialect, coltype):
    """Every row reads as {}; the stored bytes are not looked at."""
    return lambda value: {}


def _populate_operator(cls, op, *args, **kwargs):
    original.__func__(cls, op, *args, **kwargs)
    if getattr(op, "is_mapped", False):
        op.partial_kwargs.pop("executor_config", None)
    else:
        op.executor_config = {}


def install():
    ExecutorConfigType.result_processor = _empty
    OperatorSerialization.populate_operator = classmethod(_populate_operator)


def installed():
    return ExecutorConfigType.result_processor is _empty
