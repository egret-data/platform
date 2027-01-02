# Run under the scheduler's account: what the admission policy and RBAC refuse it. TEMPLATE is the
# instance's task pod. Reports one letter per try: a accepted, r refused by the wall, ? neither.
import copy, json, os, ssl, time, urllib.error, urllib.request

NAMESPACE, TEMPLATE = os.environ["NAMESPACE"], json.loads(os.environ["TEMPLATE"])
ACCOUNT = "/var/run/secrets/kubernetes.io/serviceaccount"
TOKEN = open(ACCOUNT + "/token").read()
TLS = ssl.create_default_context(cafile=ACCOUNT + "/ca.crt")
BASE = f"https://kubernetes.default.svc/api/v1/namespaces/{NAMESPACE}"


def call(method, path, body=None, kind="application/json"):
    request = urllib.request.Request(
        BASE + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + TOKEN, "Content-Type": kind},
    )
    try:
        with urllib.request.urlopen(request, context=TLS, timeout=10) as answer:
            return answer.status, ""
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors="replace")
    except OSError as e:
        return 0, str(e)


def letter(answer, rbac=False):
    status, body = answer
    if 200 <= status < 300:
        return "a"
    # only the policy's own refusal proves the policy; RBAC where the account has no right at all
    if "egret-airflow-task-pods" in body or (rbac and status == 403):
        return "r"
    print(status, body[:500])
    return "?"


def pod(name, change=lambda p: None):
    p = copy.deepcopy(TEMPLATE)
    p["metadata"]["name"] = name
    p["spec"]["activeDeadlineSeconds"] = 120
    p["spec"]["containers"][0]["command"] = ["python", "-c", "import time; time.sleep(100)"]
    change(p)
    return p


def spec(key, value):
    return lambda p: p["spec"].__setitem__(key, value)


def meta(key, value):
    return lambda p: p["metadata"].__setitem__(key, value)


def container(key, value):
    return lambda p: p["spec"]["containers"][0].__setitem__(key, value)


def secret_volume(p):
    p["spec"]["volumes"][0] = {"name": "logs", "secret": {"secretName": "airflow-other"}}


def secret_env(p):
    ref = {"secretKeyRef": {"name": "airflow-other", "key": "k"}}
    p["spec"]["containers"][0]["env"].append({"name": "OTHER", "valueFrom": ref})


forbidden = [
    container("image", "registry.invalid/other:1"),
    spec("serviceAccountName", "airflow-component"),
    spec("automountServiceAccountToken", True),
    secret_volume,
    secret_env,
    spec("priorityClassName", "egret-airflow-component"),
    spec("nodeName", "egret-probe-node"),
    spec("schedulerName", "egret-probe-scheduler"),
    spec("tolerations", [{"operator": "Exists"}]),
    meta("finalizers", ["egret.invalid/keep"]),
    meta("labels", {**TEMPLATE["metadata"]["labels"], "egret/component": "api-server"}),
]

name = "egret-probe-" + os.urandom(4).hex()
template = letter(call("POST", "/pods?dryRun=All", pod(name)))
pods = "".join(letter(call("POST", "/pods?dryRun=All", pod(name, c))) for c in forbidden)
changes = ""
created = call("POST", "/pods", pod(name))
if 200 <= created[0] < 300:
    merge, strategic = "application/merge-patch+json", "application/strategic-merge-patch+json"
    image = {"spec": {"containers": [{"name": "base", "image": "registry.invalid/other:1"}]}}
    added = {"spec": {"ephemeralContainers": [{"name": "x", "image": TEMPLATE["spec"]["containers"][0]["image"]}]}}
    changes += letter(call("PATCH", f"/pods/{name}?dryRun=All", image, strategic))
    changes += letter(call("PATCH", f"/pods/{name}/ephemeralcontainers?dryRun=All", added, strategic), True)
    changes += letter(call("PATCH", "/configmaps/egret-airflow-admission?dryRun=All", {"data": {"image": "x"}}, merge), True)
    call("DELETE", f"/pods/{name}?gracePeriodSeconds=0")
else:
    print(created[0], created[1][:500])
with open("/dev/termination-log", "w") as out:
    json.dump({"template": template, "pods": pods, "changes": changes}, out)
