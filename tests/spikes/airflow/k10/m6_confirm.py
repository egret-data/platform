"""Point 6: time to confirm a release of 50 DAG files, and until an import error shows."""

from lib import *

for n in (1, 2, 3):
    ids = [f"d{i:02d}" for i in range(50)]
    deploy(f"m6r{n}", {i: dag(i) + f"# release {n}\n" for i in ids}, limit=120)
release("m6bad", {**{i: dag(i) for i in ids}, "broken": "from airflow.sdk import DAG\nimport no_such_module\n"})
point("m6bad")
secs = until(lambda: any("broken" in e["filename"] for e in api("GET", "/api/v2/importErrors").get("import_errors", [])), 120)
log("import error visible after", secs, "s; the other 50 loaded:", loaded("m6bad", ids))
