"""Stands in for sqlfluff and sqlfmt in the server tests (the real ones run in the image)."""
import json
import os
import sys
import time

args = sys.argv[1:]
sql = sys.stdin.read()
if "NAP" in sql:
    time.sleep(1.5)  # a slow but successful run: holds a concurrency slot
if "TRACE" in sql:
    sys.stderr.write(
        "Traceback (most recent call last):\n"
        '  File "/usr/local/lib/python3.12/site-packages/sqlfmt/api.py", line 9, in run\n'
        "    raise SqlfmtError\n"
        "jinja2.exceptions.TemplateSyntaxError: Jinja parse error in "
        "/workspace/repo/proj/models/a.sql\n  line 1\n")
    sys.exit(1)
if "SLEEP" in sql:
    # "SLEEP:<file>": say who we are, so the test can check we are gone afterwards.
    if ":" in sql:
        with open(sql.split(":", 1)[1].strip(), "w") as f:
            f.write(str(os.getpid()))
    time.sleep(60)
if "KEYERR" in sql:  # what sqlfluff 4.6.0 prints for an unknown dialect
    sys.stderr.write(
        "Traceback (most recent call last):\n"
        '  File "/usr/lib/sqlfluff/core/dialects/__init__.py", line 72, in load_raw_dialect\n'
        "    raise KeyError(\"Unknown dialect\")\n"
        "KeyError: 'Unknown dialect'\n")
    sys.exit(1)
if "BADCFG" in sql:
    sys.stderr.write("ValueError: unknown dialect 'foo' in /workspace/repo/proj/.sqlfluff\n")
    sys.exit(2)
if "CRASH" in sql:
    sys.stderr.write("boom\n")
    sys.exit(2)
if args and args[0] == "lint":
    v = []
    if "bad" in sql:
        v.append({"code": "LT01", "description": "spacing", "start_line_no": 2,
                  "start_line_pos": 3, "end_line_no": 2, "end_line_pos": 5})
    # Proves the child gets neither the session bearer nor the egret environment.
    v.append({"code": "ENV", "description": "token" if "EGRET_DBT_TOKEN" in os.environ else "clean",
              "start_line_no": 1, "start_line_pos": 1})
    v.append({"code": "HOME", "description": os.environ.get("HOME", ""), "start_line_no": 1,
              "start_line_pos": 1})
    v.append({"code": "ARGS", "description": " ".join(args), "start_line_no": 1,
              "start_line_pos": 1})
    print(json.dumps([{"filepath": "stdin", "violations": v}]))
    sys.exit(1)
if args and args[0] == "fix":
    sys.stdout.write(sql.replace("bad", "good"))
    sys.exit(0)
sys.stdout.write(sql.strip() + "\n")  # format
