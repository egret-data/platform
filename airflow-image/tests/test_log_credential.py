#!/usr/bin/env python3
"""Renews the log credential under running processes: test_log_credential.py IMAGE [--source]

Needs Docker and the standard library. RustFS and the image run on a network of their own, both removed at
the end. --source mounts airflow-image/'s package over the image's, to work on it without a build.
"""
import subprocess
import sys
import uuid
from pathlib import Path

PACKAGE = Path(__file__).resolve().parents[1]
STORE = "rustfs/rustfs:1.0.1"

# Runs in the image. Two credentials stand for the old and the renewed one: each is allowed one folder
# only, so the store itself shows which of them a process signs with.
INSIDE = r'''
import importlib.util, json, os, subprocess, sys, time, uuid
from pathlib import Path

ENDPOINT, CREDENTIAL = "http://store:9000", Path("/tmp/credential/credentials")
ROOT = {"aws_access_key_id": "egret", "aws_secret_access_key": "egret-store-Passw0rd"}


def client(service):
    import boto3
    return boto3.client(service, endpoint_url=ENDPOINT, region_name="us-east-1", **ROOT)


def issue(folder):
    policy = {"Version": "2012-10-17", "Statement": [
        {"Effect": "Allow", "Action": ["s3:GetObject", "s3:PutObject"],
         "Resource": [f"arn:aws:s3:::warehouse/{folder}/*"]},
        {"Effect": "Allow", "Action": ["s3:ListBucket"], "Resource": ["arn:aws:s3:::warehouse"],
         "Condition": {"StringLike": {"s3:prefix": [f"{folder}/*"]}}}]}
    got = client("sts").assume_role(RoleArn="arn:aws:iam::000000000000:role/egret", RoleSessionName=folder,
                                    Policy=json.dumps(policy), DurationSeconds=900)["Credentials"]
    return ("[default]\naws_access_key_id = {AccessKeyId}\naws_secret_access_key = {SecretAccessKey}\n"
            "aws_session_token = {SessionToken}\n").format(**got)


def mount(text):
    """As the kubelet updates a mounted Secret: a new file takes the old one's name."""
    CREDENTIAL.parent.mkdir(exist_ok=True)
    CREDENTIAL.with_name("next").write_text(text)
    CREDENTIAL.with_name("next").rename(CREDENTIAL)


def reads(log, folder):
    return f"line of {folder}" in "".join(log.read(f"{folder}/seen.log", None)[1] or [])


def writes(log, folder):
    local = Path(os.environ["AIRFLOW__LOGGING__BASE_LOG_FOLDER"], folder, f"{uuid.uuid4()}.log")
    local.parent.mkdir(parents=True, exist_ok=True)
    local.write_text("written\n")
    try:
        log.upload(local, None)
        client("s3").head_object(Bucket="warehouse", Key=f"{folder}/{local.name}")
        return True
    except Exception:
        return False


def process(role, old, new):
    """One long-lived process: the API server reading, or a task's supervisor uploading."""
    mount(old)
    from airflow.logging_config import get_remote_task_log
    log = get_remote_task_log()
    assert type(log).__name__ == "S3RemoteLogIO", type(log)
    if role == "api-server":
        assert reads(log, "old"), "the first credential does not read"
        mount(new)
        assert reads(log, "new"), "still signs with the credential it started with"
    elif role == "supervisor":
        assert writes(log, "old"), "the first credential does not write"
        mount(new)
        assert writes(log, "new"), "still signs with the credential it started with"
    else:  # a task longer than its credential: nothing is sent before the end
        mount(new)
        assert writes(log, "new"), "signs with a credential from before the first use"


if sys.argv[1:]:
    process(sys.argv[1], os.environ["OLD"], os.environ["NEW"])
    sys.exit()

from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm
key = ec.generate_private_key(ec.SECP256R1()).public_key()
Path("/tmp/jwks.json").write_text(json.dumps({"keys": [{**json.loads(ECAlgorithm.to_jwk(key)), "kid": "k1"}]}))
s3 = client("s3")
for attempt in range(60):
    try:
        s3.create_bucket(Bucket="warehouse")
        break
    except Exception:
        if attempt == 59:
            raise
        time.sleep(1)
for folder in ("old", "new"):
    s3.put_object(Bucket="warehouse", Key=f"{folder}/seen.log", Body=f"line of {folder}\n".encode())
env = os.environ | {"OLD": issue("old"), "NEW": issue("new"), "EGRET_AIRFLOW_PUBLIC_KEYS": "/tmp/jwks.json"}
# Every component reads and writes logs through S3RemoteLogIO's boto3 client. The repair does not reach
# aiobotocore's own credential classes, and the image has no aiobotocore; an image that gets it fails here.
failed = importlib.util.find_spec("aiobotocore") is not None
print("FAIL no-async-client: aiobotocore is installed; prove how logs are signed with it" if failed
      else "PASS no-async-client")
for role in ("api-server", "supervisor", "long-task"):
    run = subprocess.run([sys.executable, __file__, role], env=env, capture_output=True, text=True)
    last = (run.stderr.strip().splitlines() or [""])[-1]
    print(f"{'PASS' if run.returncode == 0 else 'FAIL'} {role}" + ("" if run.returncode == 0 else f": {last}"))
    failed += run.returncode != 0
sys.exit(1 if failed else 0)
'''


def docker(*args, **kwargs):
    return subprocess.run(["docker", *args], **kwargs)


def main():
    image, source = sys.argv[1], "--source" in sys.argv[2:]
    name = f"egret-log-credential-{uuid.uuid4().hex[:8]}"
    docker("network", "create", name, check=True, capture_output=True)
    try:
        docker("run", "-d", "--name", name, "--network", name, "--network-alias", "store",
               "-e", "RUSTFS_ACCESS_KEY=egret", "-e", "RUSTFS_SECRET_KEY=egret-store-Passw0rd",
               STORE, check=True, capture_output=True)
        env = {
            "EGRET_AIRFLOW_INSTANCE_ID": str(uuid.uuid4()),
            "EGRET_AIRFLOW_WORKSPACE_ID": str(uuid.uuid4()),
            "AWS_SHARED_CREDENTIALS_FILE": "/tmp/credential/credentials",
            "AIRFLOW__LOGGING__REMOTE_LOGGING": "True",
            "AIRFLOW__LOGGING__REMOTE_BASE_LOG_FOLDER": "s3://warehouse",
            "AIRFLOW__LOGGING__BASE_LOG_FOLDER": "/tmp/logs",
            "AIRFLOW__LOGGING__REMOTE_LOG_CONN_ID": "egret_logs",
            "AIRFLOW_CONN_EGRET_LOGS": '{"conn_type": "aws", "extra": '
                                       '{"endpoint_url": "http://store:9000", "region_name": "us-east-1"}}',
        }
        args = [flag for key, value in env.items() for flag in ("-e", f"{key}={value}")]
        if source:
            args += ["-v", f"{PACKAGE}/egret_airflow:/opt/egret/egret_airflow:ro",
                     "-v", f"{PACKAGE}/airflow_local_settings.py:/opt/egret/airflow_local_settings.py:ro"]
        return docker("run", "-i", "--rm", "--name", f"{name}-airflow", "--network", name, *args, "--entrypoint", "sh", image,
                      "-c", "cat > /tmp/inside.py && python /tmp/inside.py",
                      input=INSIDE, text=True, timeout=600).returncode
    finally:
        docker("rm", "-vf", f"{name}-airflow", name, capture_output=True)
        docker("network", "rm", name, capture_output=True)


if __name__ == "__main__":
    sys.exit(main())
