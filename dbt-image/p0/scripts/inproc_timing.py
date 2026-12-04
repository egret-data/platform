"""P0 item 3b: what a long-lived session server (one Python process, dbtRunner) saves vs the CLI.
Run inside the egret-dbt image with the sample project as cwd and the EGRET_ENGINE_* env set."""
import time, os
t0 = time.time()
from dbt.cli.main import dbtRunner
print(f"import dbtRunner: {time.time()-t0:.2f}s")
r = dbtRunner()
def run(*args):
    t = time.time(); res = r.invoke(list(args) + ["--quiet", "--no-use-colors"]); 
    print(f"{' '.join(args):<60} {time.time()-t:5.2f}s  success={res.success}")
    return res
run("parse")                      # first parse in this process (target/ exists or not as left by the caller)
run("parse")                      # second: partial parse + warm caches
os.utime("models/marts/nation_revenue.sql")
run("parse")                      # one file touched
run("compile", "--select", "nation_revenue")
run("show", "--inline", "select 1 as x", "--limit", "1")   # preview path: fresh connection + query
run("show", "--select", "nation_revenue", "--limit", "5")
