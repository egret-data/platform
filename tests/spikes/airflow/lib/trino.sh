# Sourced: the A0 Trino, a Docker container beside the kind node (plan: core = 14 GB node plus
# a 4 GB engine). Its certificate and the broker's public key are made for each run.

TRINO_IMAGE=trinodb/trino:483
TRINO_HOST=trino.egret-engine.svc

trino_files() { # trino_files <new dir> <engine private key>: ca.crt, tls/server.pem, auth/engine.pub.pem
  mkdir -p "$1/tls" "$1/auth"
  openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=egret-a0-ca \
    -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign \
    -keyout "$1/ca.key" -out "$1/ca.crt" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=$TRINO_HOST" -keyout "$1/server.key" -out "$1/server.csr" 2>/dev/null
  printf 'subjectAltName=DNS:%s,DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid\n' \
    "$TRINO_HOST" >"$1/server.ext"
  openssl x509 -req -in "$1/server.csr" -CA "$1/ca.crt" -CAkey "$1/ca.key" -CAcreateserial -days 2 \
    -extfile "$1/server.ext" -out "$1/server.crt" 2>/dev/null
  # Readable by the container's user; the caller's state directory is private.
  cat "$1/server.crt" "$1/server.key" >"$1/tls/server.pem"
  openssl pkey -in "$2" -pubout -out "$1/auth/engine.pub.pem"
  chmod 644 "$1/tls/server.pem" "$1/auth/engine.pub.pem"
  chmod 755 "$1/tls" "$1/auth"
}

trino_start() { # trino_start <name> <files dir> <etc dir> [docker run options...]
  local name=$1 files=$2 etc=$3
  shift 3
  TRINO_SHARED_SECRET=$(openssl rand -hex 32) docker run -d --name "$name" --label egret.io/spike=airflow-a0 \
    --memory 4g --memory-swap 4g --cpus 4 -e TRINO_SHARED_SECRET \
    -v "$etc/config.properties:/etc/trino/config.properties:ro" \
    -v "$etc/access-control.properties:/etc/trino/access-control.properties:ro" \
    -v "$etc/rules.json:/etc/trino/rules.json:ro" -v "$etc/catalog:/etc/trino/catalog:ro" \
    -v "$files/tls:/etc/trino/tls:ro" -v "$files/auth:/etc/trino/auth:ro" \
    "$@" "$TRINO_IMAGE" >/dev/null
}

trino_wait() { # trino_wait <name>
  local i
  for i in $(seq 60); do
    docker logs "$1" 2>&1 | grep -q 'SERVER STARTED' && return 0
    [ "$(docker inspect -f '{{.State.Running}}' "$1")" = true ] || break
    sleep 2
  done
  echo "Trino did not start:" >&2
  docker logs "$1" 2>&1 | grep -E 'ERROR|Exception' | head -20 >&2
  return 1
}
