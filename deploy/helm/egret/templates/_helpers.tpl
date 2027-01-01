{{/* The base URL a BROWSER uses to reach egret, scheme included.

     `https` when the ingress terminates TLS, `http` otherwise. Hardcoding
     `http://` was a real defect on three keys at once, and the OIDC ones bite
     hardest: an issuer that disagrees with the browser's scheme fails token
     validation, and a redirect_uri that does not match what the provider has
     registered fails the login outright. The notification link merely arrives
     wrong.

     Deliberately keyed on `tls.enabled` rather than on whether a cert is set —
     `secretName` (bring-your-own, e.g. cert-manager) and inline `cert`/`key`
     are two ways of doing the same thing, and either means TLS. */}}
{{- define "egret.externalUrl" -}}
{{- if .Values.ingress.tls.enabled -}}https://{{ .Values.ingress.host }}{{- else -}}http://{{ .Values.ingress.host }}{{- end -}}
{{- end -}}
{{- define "egret.fullname" -}}egret{{- end -}}
{{/* Reuse an existing egret-secrets value if present (stable across upgrades),
     else generate. master_key >=32 bytes b64; secret_key >=64 bytes b64. */}}
{{- define "egret.masterKey" -}}
{{- $s := (lookup "v1" "Secret" .Release.Namespace "egret-secrets") -}}
{{- if and $s (index $s.data "master-key") -}}{{ index $s.data "master-key" | b64dec }}{{- else -}}{{ randBytes 32 }}{{- end -}}
{{- end -}}
{{- define "egret.secretKey" -}}
{{- $s := (lookup "v1" "Secret" .Release.Namespace "egret-secrets") -}}
{{- if and $s (index $s.data "secret-key") -}}{{ index $s.data "secret-key" | b64dec }}{{- else -}}{{ randBytes 64 }}{{- end -}}
{{- end -}}
{{- define "egret.catalogAuthToken" -}}
{{- $s := (lookup "v1" "Secret" .Release.Namespace "egret-secrets") -}}
{{- if and $s (index $s.data "catalog-auth-token") -}}{{ index $s.data "catalog-auth-token" | b64dec }}{{- else -}}{{ randAlphaNum 40 }}{{- end -}}
{{- end -}}
{{/* The password of the bundled Postgres. Postgres reads it only when it initialises an empty data
     directory, so it must never change under a running database. In order: the value set by hand;
     the one already in egret-secrets; the one the running Deployment was given (releases from
     before the password lived in egret-secrets); else a new random one. A data volume without
     either of the first two is refused: its password cannot be guessed. Without a cluster to read (helm template, client dry run) a
     random password would differ at every render, so that is refused.
     Include it ONCE per render (secret.yaml): a second include would draw another password. */}}
{{- define "egret.postgresPassword" -}}
{{- if .Values.deps.postgres.password -}}
{{- .Values.deps.postgres.password -}}
{{- else -}}
{{- $stored := "" -}}
{{- $s := lookup "v1" "Secret" .Release.Namespace "egret-secrets" -}}
{{- if $s -}}{{- with index ($s.data | default dict) "postgres-password" -}}{{- $stored = b64dec . -}}{{- end -}}{{- end -}}
{{- $running := "" -}}
{{- $d := lookup "apps/v1" "Deployment" .Release.Namespace "postgres" -}}
{{- if $d -}}
{{- range $d.spec.template.spec.containers -}}{{- range .env -}}
{{- if and (eq .name "POSTGRES_PASSWORD") .value -}}{{- $running = .value -}}{{- end -}}
{{- end -}}{{- end -}}
{{- end -}}
{{- if $stored -}}{{- $stored -}}
{{- else if $running -}}{{- $running -}}
{{- else if lookup "v1" "PersistentVolumeClaim" .Release.Namespace "postgres-data" -}}
{{- fail "bundled Postgres: set deps.postgres.password to the password this database was created with ('egret' if it was installed with the chart defaults and no password was generated for it). The data volume postgres-data exists, but neither the Secret egret-secrets nor the running Deployment postgres gives the password." -}}
{{- else if lookup "v1" "Service" "default" "kubernetes" -}}{{- randAlphaNum 32 -}}
{{- else -}}
{{- fail "bundled Postgres: set deps.postgres.password. The cluster cannot be read here (helm template, a client dry run, Argo CD), so a generated password would change at every render. A release installed with the chart defaults so far uses 'egret': keep that value, the database keeps the password it was created with." -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{/* An egret image published by .github/workflows/images.yml, at the chart's appVersion:
     `include "egret.image" (dict "name" "egret-apps" "root" $)`. */}}
{{- define "egret.image" -}}ghcr.io/egret-data/{{ .name }}:{{ .root.Chart.AppVersion }}{{- end -}}

{{- /*
The egress rules of a dbt pod (session or job): DNS, the in-cluster engines on 8443, engines outside
the cluster on `engineCidrs`, and public git/hub endpoints, never an in-cluster, private or API
address. Shared by networkpolicy-dbt.yaml (sessions) and networkpolicy-dbt-jobs.yaml (jobs) so the
two cannot drift. Call with the root context.
*/ -}}
{{- define "egret.dbtEgress" -}}
{{- $np := .Values.dbt.pod.networkPolicy }}
{{- $api := list }}
{{- range $np.apiServerCidrs }}{{ $api = append $api . }}{{ end }}
{{- $ep := lookup "v1" "Endpoints" "default" "kubernetes" }}
{{- if $ep }}{{ range $ep.subsets }}{{ range .addresses }}{{ $api = append $api (printf "%s/32" .ip) }}{{ end }}{{ end }}{{ end }}
{{- if not (and $np.podCidr $np.serviceCidr) }}
{{- fail "dbt.pod.networkPolicy.podCidr and serviceCidr must be set to the cluster's pod and service CIDRs (kind: 10.244.0.0/16, 10.96.0.0/12): with wrong ones the rule that keeps dbt pods off in-cluster addresses silently fails on CNIs that match ipBlock against pod IPs" }}
{{- end }}
{{- if not $api }}
{{- fail "dbt.pod.networkPolicy.apiServerCidrs is empty and the API server's endpoints could not be looked up: set the API server's addresses (kubectl get endpoints kubernetes -n default) so dbt pods cannot reach it" }}
{{- end }}
# 1. DNS
- to:
    - namespaceSelector:
        matchLabels: { kubernetes.io/metadata.name: kube-system }
  ports:
    - { protocol: UDP, port: 53 }
    - { protocol: TCP, port: 53 }
# 2. the engines egret provisions (in-cluster): TLS port only
- to:
    - namespaceSelector:
        matchLabels: { kubernetes.io/metadata.name: {{ .Values.engineNamespace }} }
  ports:
    - { protocol: TCP, port: 8443 }
{{- if $np.engineCidrs }}
# 2b. engines outside the cluster on private addresses: TLS port, listed CIDRs only
- to:
    {{- range $np.engineCidrs }}
    - ipBlock: { cidr: {{ . }} }
    {{- end }}
  ports:
    - { protocol: TCP, port: 8443 }
{{- end }}
{{- if $np.starrocks.enabled }}
# 2c. StarRocks FE query port (MySQL protocol, JWT over TLS): in-cluster engines and listed CIDRs only
- to:
    - namespaceSelector:
        matchLabels: { kubernetes.io/metadata.name: {{ .Values.engineNamespace }} }
    {{- range $np.starrocks.cidrs }}
    - ipBlock: { cidr: {{ . }} }
    {{- end }}
  ports:
    - { protocol: TCP, port: {{ $np.starrocks.port }} }
{{- end }}
# 3. git remotes, the dbt hub, GitHub, engines outside the cluster: public addresses only
- to:
    - ipBlock:
        cidr: 0.0.0.0/0
        except:
          - {{ $np.podCidr }}
          - {{ $np.serviceCidr }}
          {{- range (uniq $api) }}
          - {{ . }}
          {{- end }}
          {{- range $np.deniedCidrs }}
          - {{ . }}
          {{- end }}
  ports:
    - { protocol: TCP, port: 443 }
    - { protocol: TCP, port: 22 }
    {{- range $np.extraPorts }}
    - { protocol: TCP, port: {{ . }} }
    {{- end }}
{{- end -}}

{{/* "true" (non-empty) when egret signs certificates for dbt session pods */}}
{{- define "egret.dbtTls" -}}
{{- if and (eq .Values.dbt.launcher "kubernetes") (ne .Values.dbt.pod.tls.mode "off") -}}true{{- end -}}
{{- end -}}

{{- define "egret.dbtCaSecret" -}}
{{- .Values.dbt.pod.tls.caSecret | default "egret-dbt-ca" -}}
{{- end -}}
{{/* Bundled vs external Postgres / S3 (KI-150). The bundled pieces render when
     `deps.enabled` AND the per-dependency switch are on (both default true).
     Otherwise the matching `external*` block is required: validation fails the
     render rather than leaving the ConfigMap pointing at a Service that is not
     there. Credentials of an external dependency are only ever `secretKeyRef`s
     to a Secret the operator owns; they are never written into the ConfigMap or
     into egret-secrets. */}}
{{- define "egret.bundledPostgres" -}}
{{- if and .Values.deps.enabled .Values.postgresql.enabled -}}true{{- end -}}
{{- end -}}
{{- define "egret.bundledRustfs" -}}
{{- if and .Values.deps.enabled .Values.rustfs.enabled -}}true{{- end -}}
{{- end -}}
{{- define "egret.externalDbUrlMode" -}}
{{- if .Values.externalDatabase.existingSecretUrlKey -}}true{{- end -}}
{{- end -}}
{{- define "egret.validateExternal" -}}
{{- $db := .Values.externalDatabase -}}
{{- $s3 := .Values.externalS3 -}}
{{- if not (include "egret.bundledPostgres" .) -}}
  {{- if not $db.existingSecret -}}{{- fail "external database: set externalDatabase.existingSecret (a Secret holding the password, or the full URL when externalDatabase.existingSecretUrlKey is set), or re-enable the bundled Postgres (deps.enabled=true, postgresql.enabled=true)" -}}{{- end -}}
  {{- if include "egret.externalDbUrlMode" . -}}
  {{- else -}}
    {{- if not $db.host -}}{{- fail "external database: set externalDatabase.host (or externalDatabase.existingSecretUrlKey to take the whole URL from the Secret)" -}}{{- end -}}
    {{- if not $db.existingSecretPasswordKey -}}{{- fail "external database: externalDatabase.existingSecretPasswordKey must name the password key in externalDatabase.existingSecret" -}}{{- end -}}
  {{- end -}}
{{- end -}}
{{- if not (include "egret.bundledRustfs" .) -}}
  {{- if not $s3.endpoint -}}{{- fail "external S3: set externalS3.endpoint, or re-enable the bundled RustFS (deps.enabled=true, rustfs.enabled=true)" -}}{{- end -}}
  
  {{- if not $s3.bucket -}}{{- fail "external S3: set externalS3.bucket (the chart does not create it)" -}}{{- end -}}
  {{- if not $s3.existingSecret -}}{{- fail "external S3: set externalS3.existingSecret (a Secret holding the access and secret keys)" -}}{{- end -}}
  {{- if not (and $s3.accessKeyKey $s3.secretKeyKey) -}}{{- fail "external S3: externalS3.accessKeyKey and externalS3.secretKeyKey must name the keys in externalS3.existingSecret" -}}{{- end -}}
{{- end -}}
{{- end -}}
{{/* The bucket the catalog warehouse and the storage layer use. */}}
{{- define "egret.bucket" -}}
{{- if include "egret.bundledRustfs" . -}}{{ .Values.deps.rustfs.bucket }}{{- else -}}{{ .Values.externalS3.bucket }}{{- end -}}
{{- end -}}
{{/* Env entries for storage credentials and, for an external database, the
     connection. Rendered into the backend Deployment and the init Job. */}}
{{- define "egret.dataEnv" -}}
{{- if include "egret.bundledRustfs" . }}
- { name: EGRET_STORAGE__ACCESS_KEY, valueFrom: { secretKeyRef: { name: egret-secrets, key: storage-access-key } } }
- { name: EGRET_STORAGE__SECRET_KEY, valueFrom: { secretKeyRef: { name: egret-secrets, key: storage-secret-key } } }
{{- else }}
- { name: EGRET_STORAGE__ACCESS_KEY, valueFrom: { secretKeyRef: { name: {{ .Values.externalS3.existingSecret | quote }}, key: {{ .Values.externalS3.accessKeyKey | quote }} } } }
- { name: EGRET_STORAGE__SECRET_KEY, valueFrom: { secretKeyRef: { name: {{ .Values.externalS3.existingSecret | quote }}, key: {{ .Values.externalS3.secretKeyKey | quote }} } } }
{{- end }}
{{- if include "egret.bundledPostgres" . }}
- { name: EGRET_DB_PASSWORD_URL, valueFrom: { secretKeyRef: { name: egret-secrets, key: postgres-password-url } } }
- { name: EGRET_DATABASE__URL, value: {{ printf "postgres://%s:$(EGRET_DB_PASSWORD_URL)@postgres:5432/%s" (urlquery .Values.deps.postgres.user | replace "+" "%20") (urlquery .Values.deps.postgres.db | replace "+" "%20") | quote }} }
{{- else }}
{{- $db := .Values.externalDatabase }}
{{- if include "egret.externalDbUrlMode" . }}
- { name: EGRET_DATABASE__URL, valueFrom: { secretKeyRef: { name: {{ $db.existingSecret | quote }}, key: {{ $db.existingSecretUrlKey | quote }} } } }
{{- else }}
- { name: EGRET_DB_PASSWORD, valueFrom: { secretKeyRef: { name: {{ $db.existingSecret | quote }}, key: {{ $db.existingSecretPasswordKey | quote }} } } }
- { name: EGRET_DATABASE__URL, value: {{ printf "postgres://%s:$(EGRET_DB_PASSWORD)@%s:%v/%s?sslmode=%s" (urlquery $db.user | replace "+" "%20") $db.host $db.port (urlquery $db.database | replace "+" "%20") $db.sslmode | quote }} }
{{- end }}
{{- end }}
{{- end -}}
