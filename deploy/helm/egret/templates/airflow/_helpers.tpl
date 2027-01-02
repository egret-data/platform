{{- /*
Managed Airflow (slice A3). Every template of this folder starts with `egret.airflow.validate`, so a
wrong value stops the render with one sentence whichever template Helm renders first.
*/ -}}
{{- define "egret.airflow.validate" -}}
{{- $a := .Values.airflow -}}
{{- /* The task pods' admission policy is an API of 1.30; without it no wall stands around the scheduler. */ -}}
{{- if semverCompare "<1.30.0-0" .Capabilities.KubeVersion.Version -}}
{{- fail (printf "airflow.enabled=true needs Kubernetes 1.30 or newer, not %s" .Capabilities.KubeVersion.Version) -}}
{{- end -}}
{{- if ne (toString $a.iKnowThisIsNotReleased) "true" -}}
{{- fail "airflow.enabled=true is refused: Managed Airflow is not released yet. Leave airflow.enabled=false." -}}
{{- end -}}
{{- /* Without egret's ingress policy every pod of the cluster would reach the internal listener. */ -}}
{{- if not (.Values.engineNetworkPolicy | default dict).enabled -}}
{{- fail "airflow.enabled=true needs Egret's network policies: set engineNetworkPolicy.enabled=true, or airflow.enabled=false" -}}
{{- end -}}
{{- $missing := list -}}
{{- if not $a.namespaces -}}{{- $missing = append $missing "airflow.namespaces" -}}{{- end -}}
{{- if not $a.probeNamespace -}}{{- $missing = append $missing "airflow.probeNamespace" -}}{{- end -}}
{{- if and ($a.database | default dict).adminUrl ($a.database | default dict).existingSecret -}}
{{- fail "airflow: set airflow.database.adminUrl and airflow.database.existingSecret not both: the administrator URL has one source" -}}
{{- end -}}
{{- if eq (toString .Values.opa.port) (include "egret.airflow.internalPort" .) -}}
{{- fail (printf "airflow: opa.port %s is the port of egret's internal listener for Airflow instances" (toString .Values.opa.port)) -}}
{{- end -}}
{{- if not $a.image -}}{{- $missing = append $missing "airflow.image" -}}{{- end -}}
{{- if not ($a.database | default dict).egress -}}{{- $missing = append $missing "airflow.database.egress" -}}{{- end -}}
{{- if not ($a.logs | default dict).egress -}}{{- $missing = append $missing "airflow.logs.egress" -}}{{- end -}}
{{- if not (include "egret.airflow.apiServers" . | fromJsonArray) -}}
{{- $missing = append $missing "airflow.kubernetesApi (the `default/kubernetes` Endpoints could not be looked up)" -}}
{{- end -}}
{{- /* A destination written as an address is compared with the cluster's ranges, so they are needed then. */ -}}
{{- $byAddress := not (empty ($a.egress | default dict).extraRanges) -}}
{{- range $e := concat (($a.database | default dict).egress | default list) (($a.logs | default dict).egress | default list) -}}
{{- if and (kindIs "map" $e) (hasKey $e "cidr") -}}{{- $byAddress = true -}}{{- end -}}
{{- end -}}
{{- $ipv4 := false -}}
{{- range $c := $a.clusterCidrs -}}{{- if not (contains ":" (toString $c)) -}}{{- $ipv4 = true -}}{{- end -}}{{- end -}}
{{- if and $byAddress (not $ipv4) -}}
{{- $missing = append $missing "airflow.clusterCidrs (an IPv4 range is required with airflow.egress.extraRanges and with any {cidr, port} in airflow.database.egress or airflow.logs.egress)" -}}
{{- end -}}
{{- if or (kindIs "invalid" $a.maxTaskPods) (eq (toString $a.maxTaskPods) "") -}}
{{- $missing = append $missing "airflow.maxTaskPods (it has to be set: a whole number from 1)" -}}
{{- end -}}
{{- if $missing -}}
{{- fail (printf "airflow.enabled=true needs these values: %s" (join ", " $missing)) -}}
{{- end -}}
{{- include "egret.airflow.validateNamespaces" . -}}
{{- include "egret.airflow.validateAddresses" . -}}
{{- if not (regexMatch "^[1-9][0-9]{0,4}$" (toString $a.maxTaskPods)) -}}
{{- fail (printf "airflow.maxTaskPods must be a whole number from 1, not %v" $a.maxTaskPods) -}}
{{- end -}}
{{- end -}}

{{- /* Every listed namespace and the probe namespace is used by nothing else. */ -}}
{{- define "egret.airflow.validateNamespaces" -}}
{{- $a := .Values.airflow -}}
{{- $taken := list .Release.Namespace .Values.engineNamespace .Values.workflow.tasks.namespace .Values.apps.pod.namespace .Values.dbt.pod.namespace .Values.dbt.job.namespace "default" -}}
{{- $taken = concat $taken (.Values.engineNetworkPolicy.operatorNamespaces | default list) -}}
{{- $seen := list -}}
{{- range $ns := append $a.namespaces $a.probeNamespace -}}
{{- if not (and (regexMatch "^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$" (toString $ns)) (kindIs "string" $ns)) -}}
{{- fail (printf "airflow: %q is not a namespace name" (toString $ns)) -}}
{{- end -}}
{{- if or (has $ns $taken) (hasPrefix "kube-" $ns) -}}
{{- fail (printf "airflow: namespace %q is egret's or the cluster's own and cannot hold an instance or the probes" $ns) -}}
{{- end -}}
{{- end -}}
{{- range $ns := $a.namespaces -}}
{{- if has $ns $seen -}}{{- fail (printf "airflow.namespaces: %q is listed twice" $ns) -}}{{- end -}}
{{- if eq $ns $a.probeNamespace -}}{{- fail (printf "airflow.namespaces: %q is the probe namespace" $ns) -}}{{- end -}}
{{- $seen = append $seen $ns -}}
{{- end -}}
{{- end -}}

{{- /*
Addresses. IPv4 only: every egress rule is IPv4, so on an IPv6 or dual-stack cluster IPv6 stays denied,
and no IPv6 spelling of a refused range can get through. A rule that lost its destination or its port
would open everything, so an entry has exactly the keys of one form.
*/ -}}
{{- define "egret.airflow.validateAddresses" -}}
{{- $a := .Values.airflow -}}
{{- range $c := $a.clusterCidrs -}}
{{- if not (contains ":" (toString $c)) -}}
{{- include "egret.airflow.cidr" (dict "cidr" $c "where" "airflow.clusterCidrs") -}}
{{- end -}}
{{- end -}}
{{- range $where, $list := dict "airflow.database.egress" $a.database.egress "airflow.logs.egress" $a.logs.egress -}}
{{- range $e := $list -}}
{{- $form := keys $e | sortAlpha | join "," -}}
{{- if eq $form "cidr,port" -}}
{{- include "egret.airflow.allowedRange" (dict "cidr" $e.cidr "where" $where "cluster" $a.clusterCidrs) -}}
{{- else if and (eq $form "namespace,podSelector,port") $e.namespace $e.podSelector -}}
{{- /* The release namespace is Egret's own: a rule into it opens Egret's API or a store it did not name. The port of a bundled store is checked by `egret.airflow.opens`. */ -}}
{{- if eq (toString $e.namespace) $.Release.Namespace -}}
{{- $bundled := list -}}
{{- if include "egret.bundledPostgres" $ -}}{{- $bundled = append $bundled (toJson (dict "app" "postgres")) -}}{{- end -}}
{{- if include "egret.bundledRustfs" $ -}}{{- $bundled = append $bundled (toJson (dict "app" "rustfs")) -}}{{- end -}}
{{- if not (has (toJson $e.podSelector) $bundled) -}}
{{- fail (printf "%s: in the release namespace %q only the bundled database ({app: postgres}, 5432) and object store ({app: rustfs}, 9000) can be a destination, not %s" $where $.Release.Namespace (toJson $e.podSelector)) -}}
{{- end -}}
{{- end -}}
{{- if or (has $e.namespace $a.namespaces) (eq $e.namespace $a.probeNamespace) -}}
{{- fail (printf "%s: namespace %q holds Airflow instances or probes; a neighbour is never a destination" $where $e.namespace) -}}
{{- end -}}
{{- else -}}
{{- fail (printf "%s: each entry is {cidr, port} or {namespace, podSelector, port}, not %s" $where (toJson $e)) -}}
{{- end -}}
{{- include "egret.airflow.port" (dict "port" $e.port "where" $where) -}}
{{- end -}}
{{- end -}}
{{- range $e := ($a.egress | default dict).extraRanges -}}
{{- if not (and (eq (keys $e | sortAlpha | join ",") "cidr,ports") $e.ports) -}}
{{- fail (printf "airflow.egress.extraRanges: each entry is {cidr, ports} with at least one port, not %s" (toJson $e)) -}}
{{- end -}}
{{- include "egret.airflow.allowedRange" (dict "cidr" $e.cidr "where" "airflow.egress.extraRanges" "cluster" $a.clusterCidrs) -}}
{{- range $p := $e.ports -}}
{{- include "egret.airflow.port" (dict "port" $p "where" "airflow.egress.extraRanges") -}}
{{- end -}}
{{- end -}}
{{- range $e := include "egret.airflow.apiServers" . | fromJsonArray -}}
{{- $ip := toString $e.address -}}
{{- if contains ":" $ip -}}{{- fail (printf "airflow.kubernetesApi: IPv4 only, not %q" $ip) -}}{{- end -}}
{{- include "egret.airflow.allowedRange" (dict "cidr" (printf "%s/32" $ip) "where" "airflow.kubernetesApi" "cluster" (list)) -}}
{{- if eq $ip "0.0.0.0" -}}{{- fail "airflow.kubernetesApi: 0.0.0.0 is not an address" -}}{{- end -}}
{{- include "egret.airflow.port" (dict "port" $e.port "where" "airflow.kubernetesApi") -}}
{{- end -}}
{{- end -}}

{{- /* The largest container of an instance: the limit range's `max` and the bound of a task pod. */ -}}
{{- define "egret.airflow.containerMax" -}}{"cpu": "2", "memory": "4Gi"}{{- end -}}

{{- /* egret's internal listener for instances (`egret_airflow::INTERNAL_PORT`). */ -}}
{{- define "egret.airflow.internalPort" -}}8084{{- end -}}

{{- /* One NetworkPolicy peer: every pod of the instance namespaces. */ -}}
{{- define "egret.airflow.instancePeer" -}}
- namespaceSelector:
    matchExpressions:
      - { key: kubernetes.io/metadata.name, operator: In, values: {{ toJson .Values.airflow.namespaces }} }
{{- end -}}

{{- /*
"true" when a database or log destination IS the bundled store `.app`: the release namespace and
the selector of its pods. Such a store admits the instances on its data port `.port` only, so an
entry with another port is refused rather than rendered as a rule that cannot work.
*/ -}}
{{- define "egret.airflow.opens" -}}
{{- $root := .root -}}
{{- $a := $root.Values.airflow | default dict -}}
{{- $found := "" -}}
{{- if $a.enabled -}}
{{- include "egret.airflow.validate" $root -}}
{{- range $e := concat $a.database.egress $a.logs.egress -}}
{{- if and (hasKey $e "namespace") (eq (toString $e.namespace) $root.Release.Namespace) (eq (toJson $e.podSelector) (toJson (dict "app" $.app))) -}}
{{- if ne (toString $e.port) (toString $.port) -}}
{{- fail (printf "airflow: the bundled %s is a destination on port %s, but instances are admitted on %s only" $.app (toString $e.port) (toString $.port)) -}}
{{- end -}}
{{- $found = "true" -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $found -}}
{{- end -}}

{{- /*
Egress entries as the backend's config loader reads them from an environment variable:
`[{cidr="10.0.0.5/32",port=5432}]`, not JSON objects.
*/ -}}
{{- define "egret.airflow.egressEnv" -}}
{{- $out := list -}}
{{- range $e := . -}}
{{- $port := int $e.port -}}
{{- if hasKey $e "cidr" -}}
{{- $out = append $out (printf "{cidr=%s,port=%d}" (toJson $e.cidr) $port) -}}
{{- else -}}
{{- $labels := list -}}
{{- range $k, $v := $e.podSelector -}}
{{- $labels = append $labels (printf "%s=%s" (toJson $k) (toJson (toString $v))) -}}
{{- end -}}
{{- $out = append $out (printf "{namespace=%s,podSelector={%s},port=%d}" (toJson $e.namespace) (join "," $labels) $port) -}}
{{- end -}}
{{- end -}}
[{{ join "," $out }}]
{{- end -}}

{{- /* The backend's `[airflow]` settings, as its container's env. */ -}}
{{- define "egret.airflow.env" -}}
{{- $a := .Values.airflow -}}
- { name: EGRET_AIRFLOW__ENABLED, value: "true" }
- { name: EGRET_AIRFLOW__NAMESPACES, value: {{ toJson $a.namespaces | quote }} }
- { name: EGRET_AIRFLOW__IMAGE, value: {{ $a.image | quote }} }
- { name: EGRET_AIRFLOW__MAX_TASK_PODS, value: {{ int $a.maxTaskPods | quote }} }
{{- if $a.defaultPriorityClass }}
- { name: EGRET_AIRFLOW__DEFAULT_PRIORITY_CLASS, value: {{ $a.defaultPriorityClass | quote }} }
{{- end }}
{{- if $a.database.existingSecret }}
- { name: EGRET_AIRFLOW__DATABASE__ADMIN_URL, valueFrom: { secretKeyRef: { name: {{ $a.database.existingSecret | quote }}, key: admin-url } } }
{{- else if $a.database.adminUrl }}
- { name: EGRET_AIRFLOW__DATABASE__ADMIN_URL, valueFrom: { secretKeyRef: { name: egret-secrets, key: airflow-admin-url } } }
{{- end }}
- { name: EGRET_AIRFLOW__DATABASE__EGRESS, value: {{ include "egret.airflow.egressEnv" $a.database.egress | quote }} }
- { name: EGRET_AIRFLOW__LOGS__EGRESS, value: {{ include "egret.airflow.egressEnv" $a.logs.egress | quote }} }
- { name: EGRET_AIRFLOW__LOGS__PREFIX, value: {{ include "egret.airflow.logPrefix" . | quote }} }
{{- if $a.logs.bucket }}
- { name: EGRET_AIRFLOW__LOGS__BUCKET, value: {{ $a.logs.bucket | quote }} }
{{- end }}
{{- end -}}

{{- /*
The prefix of the task logs. The backend refuses the same at start; this refuses it at render. Egret's own
prefixes are the server's defaults: the chart sets none of them.
*/ -}}
{{- define "egret.airflow.logPrefix" -}}
{{- $logs := .Values.airflow.logs -}}
{{- $p := "airflow/" -}}
{{- if hasKey $logs "prefix" -}}{{- $p = toString $logs.prefix -}}{{- end -}}
{{- if not (and (regexMatch "^[!-~]+/$" $p) (not (hasPrefix "/" $p)) (not (regexMatch "//|\\.\\.|[*?$]" $p))) -}}
{{- fail (printf "airflow.logs.prefix: %q must be a folder: non-empty, ending with '/', not starting with one, without '//', '..', '*', '?', '$' or spaces" $p) -}}
{{- end -}}
{{- $own := .Values.deps.rustfs.bucket -}}
{{- if not (include "egret.bundledRustfs" .) -}}{{- $own = .Values.externalS3.bucket -}}{{- end -}}
{{- if or (not $logs.bucket) (eq (lower (toString $logs.bucket)) (lower (toString $own))) -}}
{{- range $egret := list "query-results/" "apps/" "workflow/" -}}
{{- if or (hasPrefix $egret (lower $p)) (hasPrefix (lower $p) $egret) -}}
{{- fail (printf "airflow.logs.prefix: %q overlaps %q, where Egret keeps its own objects" $p $egret) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $p -}}
{{- end -}}

{{- define "egret.airflow.port" -}}
{{- $p := toString .port -}}
{{- if not (and (regexMatch "^[1-9][0-9]{0,4}$" $p) (le (atoi $p) 65535)) -}}
{{- fail (printf "%s: %q is not a port" .where $p) -}}
{{- end -}}
{{- end -}}

{{- /* Fails unless .cidr is an IPv4 range, written without leading zeros. */ -}}
{{- define "egret.airflow.cidr" -}}
{{- $c := toString .cidr -}}
{{- if contains ":" $c -}}{{- fail (printf "%s: IPv4 only, not %q" .where $c) -}}{{- end -}}
{{- $octet := "(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])" -}}
{{- if not (regexMatch (printf "^(%s\\.){3}%s/(3[0-2]|[12]?[0-9])$" $octet $octet) $c) -}}
{{- fail (printf "%s: %q is not an IPv4 range such as 10.0.1.0/24" .where $c) -}}
{{- end -}}
{{- end -}}

{{- /* "first last" of an IPv4 range, as numbers. */ -}}
{{- define "egret.airflow.bounds" -}}
{{- $parts := splitList "/" . -}}
{{- $ip := 0 -}}
{{- range splitList "." (index $parts 0) -}}{{- $ip = add (mul $ip 256) (atoi .) -}}{{- end -}}
{{- $size := 1 -}}
{{- range until (sub 32 (atoi (index $parts 1)) | int) -}}{{- $size = mul $size 2 -}}{{- end -}}
{{- $first := mul (div $ip $size) $size -}}
{{- printf "%d %d" $first (sub (add $first $size) 1) -}}
{{- end -}}

{{- define "egret.airflow.overlap" -}}
{{- $x := include "egret.airflow.bounds" (index . 0) | splitList " " -}}
{{- $y := include "egret.airflow.bounds" (index . 1) | splitList " " -}}
{{- if and (le (atoi (index $x 0)) (atoi (index $y 1))) (le (atoi (index $y 0)) (atoi (index $x 1))) -}}true{{- end -}}
{{- end -}}

{{- /* A range an instance may be given: not everything, not the cluster's, not a metadata service. */ -}}
{{- define "egret.airflow.allowedRange" -}}
{{- include "egret.airflow.cidr" . -}}
{{- $c := toString .cidr -}}
{{- if hasSuffix "/0" $c -}}{{- fail (printf "%s: %q is every address" .where $c) -}}{{- end -}}
{{- $where := .where -}}
{{- range $cl := .cluster -}}
{{- if and (not (contains ":" (toString $cl))) (include "egret.airflow.overlap" (list $c (toString $cl))) -}}
{{- fail (printf "%s: %q overlaps the cluster range %s" $where $c $cl) -}}
{{- end -}}
{{- end -}}
{{- /* link-local (cloud metadata), then Alibaba, Azure and Oracle */ -}}
{{- range $m := list "169.254.0.0/16" "100.100.100.200/32" "168.63.129.16/32" "192.0.0.192/32" -}}
{{- if include "egret.airflow.overlap" (list $c $m) -}}
{{- fail (printf "%s: %q overlaps the metadata address %s" $where $c $m) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- /* The Kubernetes API server as a JSON list of {address, port}: the override, else the lookup. */ -}}
{{- define "egret.airflow.apiServers" -}}
{{- $out := list -}}
{{- if .Values.airflow.kubernetesApi -}}
{{- $out = .Values.airflow.kubernetesApi -}}
{{- else -}}
{{- $ep := lookup "v1" "Endpoints" "default" "kubernetes" -}}
{{- if $ep -}}
{{- range $s := $ep.subsets -}}
{{- range $addr := $s.addresses -}}
{{- range $p := $s.ports -}}
{{- $out = append $out (dict "address" $addr.ip "port" $p.port) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toJson $out -}}
{{- end -}}
