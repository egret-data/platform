{{- /*
Managed Airflow (slice A3). Every template of this folder starts with `egret.airflow.validate`, so a
wrong value stops the render with one sentence whichever template Helm renders first.
*/ -}}
{{- define "egret.airflow.validate" -}}
{{- $a := .Values.airflow -}}
{{- if ne (toString $a.iKnowThisIsNotReleased) "true" -}}
{{- fail "airflow.enabled=true is refused: Managed Airflow is not released yet. Leave airflow.enabled=false." -}}
{{- end -}}
{{- $missing := list -}}
{{- if not $a.namespaces -}}{{- $missing = append $missing "airflow.namespaces" -}}{{- end -}}
{{- if not $a.probeNamespace -}}{{- $missing = append $missing "airflow.probeNamespace" -}}{{- end -}}
{{- if not $a.image -}}{{- $missing = append $missing "airflow.image" -}}{{- end -}}
{{- if not $a.database.egress -}}{{- $missing = append $missing "airflow.database.egress" -}}{{- end -}}
{{- if not $a.logs.egress -}}{{- $missing = append $missing "airflow.logs.egress" -}}{{- end -}}
{{- if not (include "egret.airflow.apiServers" . | fromJsonArray) -}}
{{- $missing = append $missing "airflow.kubernetesApi (the `default/kubernetes` Endpoints could not be looked up)" -}}
{{- end -}}
{{- if and $a.egress.extraRanges (not $a.clusterCidrs) -}}
{{- $missing = append $missing "airflow.clusterCidrs (required with airflow.egress.extraRanges)" -}}
{{- end -}}
{{- if $missing -}}
{{- fail (printf "airflow.enabled=true needs these values: %s" (join ", " $missing)) -}}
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
