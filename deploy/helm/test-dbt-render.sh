#!/usr/bin/env bash
# Render assertions for the dbt Studio NetworkPolicy/RBAC/engine-ingress (needs helm + ruby).
set -euo pipefail
cd "$(dirname "$0")/egret"
on=(--set dbt.launcher=kubernetes --set dbt.pod.networkPolicy.podCidr=10.244.0.0/16
    --set dbt.pod.networkPolicy.serviceCidr=10.96.0.0/12 --set 'dbt.pod.networkPolicy.apiServerCidrs={172.18.0.2/32}')
# off by default: nothing dbt-shaped is rendered
out=$(helm template egret . -n egret)
! grep -q 'egret-dbt' <<<"$out" || { echo "dbt rendered while launcher=none"; exit 1; }
# required CIDRs are enforced
out=$(helm template egret . -n egret --set dbt.launcher=kubernetes 2>&1 || true)
grep -q 'podCidr and serviceCidr must be set' <<<"$out" || { echo "missing CIDR not rejected"; exit 1; }
# release namespace refused
out=$(helm template egret . -n egret "${on[@]}" --set dbt.pod.namespace=egret 2>&1 || true)
grep -q 'must not be the release namespace' <<<"$out" || { echo "same namespace not rejected"; exit 1; }
helm template egret . -n egret "${on[@]}" | ruby -ryaml -e '
docs = YAML.load_stream($stdin.read).compact
get = ->(k, n) { docs.find { |d| d["kind"] == k && d["metadata"]["name"] == n } or raise "missing #{k}/#{n}" }
chk = ->(c, m) { raise "assert: #{m}" unless c }
np = get.("NetworkPolicy", "egret-dbt-pod-isolation")
chk.(np["metadata"]["namespace"] == "egret-dbt", "ns")
s = np["spec"]
chk.(s["podSelector"]["matchLabels"] == { "app" => "egret-dbt" }, "selector")
chk.(s["policyTypes"].sort == %w[Egress Ingress], "types")
chk.(s["ingress"].size == 1, "one ingress rule")
ing = s["ingress"][0]
chk.(ing["from"][0]["podSelector"]["matchLabels"] == { "app" => "egret" }, "ingress from egret")
chk.(ing["ports"].map { |p| p["port"] } == [8080, 8081], "ingress port")
chk.(s["egress"].size == 3, "three egress rules (no engineCidrs by default)")
dns, eng, pub = s["egress"]
chk.(eng["ports"].map { |p| p["port"] } == [8443], "engine port")
blk = pub["to"][0]["ipBlock"]
chk.(blk["cidr"] == "0.0.0.0/0", "public block")
%w[10.244.0.0/16 10.96.0.0/12 172.18.0.2/32 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16 100.64.0.0/10 169.254.0.0/16].each { |c| chk.(blk["except"].include?(c), c) }
chk.(pub["ports"].map { |p| p["port"] }.sort == [22, 443], "public ports")
eng_np = docs.find { |d| d["kind"] == "NetworkPolicy" && d["metadata"]["name"].include?("engine") } or raise "no engines policy"
rules = eng_np["spec"]["ingress"].select { |r| r["from"].any? { |f| (f.dig("podSelector", "matchLabels") || {}) == { "app" => "egret-dbt" } } }
chk.(rules.size == 1 && rules[0]["ports"].map { |p| p["port"] } == [8443], "engine ingress rule")
role = get.("Role", "egret-dbt-pod-manager")
res = role["rules"].map { |r| [r["resources"][0], r["verbs"].sort] }.to_h
chk.(res == { "pods" => %w[create delete get list], "secrets" => %w[create delete get patch], "persistentvolumeclaims" => %w[create delete get list] }, "rbac #{res}")
chk.(blk["except"].uniq.size == blk["except"].size, "no duplicate except entries")
puts "dbt render OK"
'
# the install id defaults to <release>-<namespace>, and can be set
helm template egret . -n egret "${on[@]}" | grep -A1 'EGRET_DBT__INSTANCE_ID' | grep -q 'value: "egret-egret"' || { echo "default instance id"; exit 1; }
helm template egret . -n egret "${on[@]}" --set dbt.instanceId=prod-a | grep 'EGRET_DBT__INSTANCE_ID' | grep -q 'value: "prod-a"' || { echo "instance id override"; exit 1; }
echo "instanceId OK"
# engineCidrs opens TCP 8443 to exactly those CIDRs (a private engine outside the cluster)
helm template egret . -n egret "${on[@]}" --set 'dbt.pod.networkPolicy.engineCidrs={10.20.30.0/24}' | ruby -ryaml -e '
docs = YAML.load_stream($stdin.read).compact
np = docs.find { |d| d["kind"] == "NetworkPolicy" && d["metadata"]["name"] == "egret-dbt-pod-isolation" }
eg = np["spec"]["egress"]
raise "engineCidrs rule" unless eg.size == 4 && eg[2]["to"] == [{ "ipBlock" => { "cidr" => "10.20.30.0/24" } }] && eg[2]["ports"].map { |p| p["port"] } == [8443]
puts "engineCidrs OK"
'
# launcher x job_executor matrix: what renders for each combination
net=(--set dbt.pod.networkPolicy.podCidr=10.244.0.0/16 --set dbt.pod.networkPolicy.serviceCidr=10.96.0.0/12
     --set 'dbt.pod.networkPolicy.apiServerCidrs={172.18.0.2/32}')
for l in none kubernetes; do for j in none kubernetes; do
  helm template egret . -n egret "${net[@]}" --set dbt.launcher=$l --set dbt.jobExecutor=$j | L=$l J=$j ruby -ryaml -e '
l, j = ENV["L"], ENV["J"]
docs = YAML.load_stream($stdin.read).compact
has = ->(k, n) { docs.any? { |d| d["kind"] == k && d["metadata"]["name"] == n } }
chk = ->(c, m) { raise "#{l}/#{j}: #{m}" unless c }
ns = docs.select { |d| d["kind"] == "Namespace" }.map { |d| d["metadata"]["name"] }
chk.(ns.include?("egret-dbt") == (l == "kubernetes"), "session namespace #{ns}")
chk.(ns.include?("egret-dbt-jobs") == (j == "kubernetes"), "job namespace #{ns}")
chk.(has.("Role", "egret-dbt-pod-manager") == (l == "kubernetes"), "session role")
chk.(has.("Role", "egret-dbt-job-manager") == (j == "kubernetes"), "job role")
chk.(has.("NetworkPolicy", "egret-dbt-pod-isolation") == (l == "kubernetes"), "session policy")
chk.(has.("NetworkPolicy", "egret-dbt-job-isolation") == (j == "kubernetes"), "job policy")
chk.(has.("ServiceAccount", "egret-dbt-job") == (j == "kubernetes"), "job SA")
# exec is granted in the job namespace only, as get + create, and nowhere in the session namespace
docs.select { |d| d["kind"] == "Role" }.each do |r|
  ex = r["rules"].select { |x| x["resources"].include?("pods/exec") }
  if r["metadata"]["name"] == "egret-dbt-job-manager"
    chk.(r["metadata"]["namespace"] == "egret-dbt-jobs", "job role ns")
    chk.(ex.size == 1 && ex[0]["verbs"].sort == %w[create get], "exec get+create #{ex}")
    chk.(r["rules"].none? { |x| (x["resources"] & %w[secrets persistentvolumeclaims]).any? }, "job role has no secrets/pvc")
  else
    chk.(ex.empty?, "exec outside the job role: #{r["metadata"]["name"]}")
  end
end
if j == "kubernetes"
  jp = docs.find { |d| d["kind"] == "NetworkPolicy" && d["metadata"]["name"] == "egret-dbt-job-isolation" }
  chk.(jp["spec"]["ingress"].to_a.empty? && jp["spec"]["policyTypes"].sort == %w[Egress Ingress], "job ingress denied")
  sp = docs.find { |d| d["kind"] == "NetworkPolicy" && d["metadata"]["name"] == "egret-dbt-pod-isolation" }
  chk.(sp.nil? || sp["spec"]["egress"] == jp["spec"]["egress"], "same egress as sessions")
  sa = docs.find { |d| d["kind"] == "ServiceAccount" && d["metadata"]["name"] == "egret-dbt-job" }
  chk.(sa["automountServiceAccountToken"] == false, "SA token not mounted")
  eng = docs.find { |d| d["kind"] == "NetworkPolicy" && d["metadata"]["name"].include?("engine") }
  froms = eng["spec"]["ingress"].flat_map { |r| r["from"] }.select { |f| (f.dig("podSelector", "matchLabels") || {}) == { "app" => "egret-dbt" } }
  chk.(froms.any? { |f| f["namespaceSelector"]["matchLabels"]["kubernetes.io/metadata.name"] == "egret-dbt-jobs" }, "engines allow the job namespace")
end
dep = docs.find { |d| d["kind"] == "Deployment" && d["metadata"]["name"] == "egret" } or raise "no egret deployment"
env = dep["spec"]["template"]["spec"]["containers"][0]["env"].to_h { |e| [e["name"], e["value"]] }
chk.(env["EGRET_DBT__JOB_EXECUTOR"] == (j == "kubernetes" ? "kubernetes" : nil), "JOB_EXECUTOR env")
chk.(env["EGRET_DBT__LAUNCHER"] == (l == "kubernetes" ? "kubernetes" : nil), "LAUNCHER env")
if j == "kubernetes"
  chk.(env["EGRET_DBT__JOB_NAMESPACE"] == "egret-dbt-jobs" && env["EGRET_DBT__JOB_SERVICE_ACCOUNT"] == "egret-dbt-job", "job keys")
end
if l == "kubernetes" || j == "kubernetes"
  chk.(env["EGRET_DBT__START_TIMEOUT_SECS"] == "120" && env["EGRET_DBT__INSTANCE_ID"] && env["EGRET_DBT__POD__IMAGE"], "shared keys")
else
  chk.(env.keys.none? { |k| k.start_with?("EGRET_DBT__") }, "no dbt env when both off")
end
puts "matrix launcher=#{l} job_executor=#{j}: ok (namespaces #{ns.grep(/dbt/).inspect}, roles #{docs.select { |d| d["kind"] == "Role" && d["metadata"]["name"].start_with?("egret-dbt") }.map { |d| d["metadata"]["name"] }.inspect})"
'
done; done
# job namespace guards
out=$(helm template egret . -n egret "${net[@]}" --set dbt.jobExecutor=kubernetes --set dbt.job.namespace=egret 2>&1 || true)
grep -q 'dbt.job.namespace must not be the release namespace' <<<"$out" || { echo "job ns == release ns not rejected"; exit 1; }
out=$(helm template egret . -n egret "${net[@]}" --set dbt.jobExecutor=kubernetes --set dbt.launcher=kubernetes --set dbt.job.namespace=egret-dbt 2>&1 || true)
grep -q 'dbt.job.namespace must differ from dbt.pod.namespace' <<<"$out" || { echo "job ns == session ns not rejected"; exit 1; }
out=$(helm template egret . -n egret --set dbt.jobExecutor=kubernetes 2>&1 || true)
grep -q 'podCidr and serviceCidr must be set' <<<"$out" || { echo "job executor without CIDRs not rejected"; exit 1; }
echo "job namespace guards OK"
# mTLS to the session pods (#961): the CA Secret, its mount and the config keys
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
helm template egret . -n egret "${on[@]}" >"$tmp/on.yaml"
ruby -ryaml -e '
docs = YAML.load_stream(File.read(ARGV[0])).compact
chk = ->(c, m) { raise "assert: #{m}" unless c }
sec = docs.find { |d| d["kind"] == "Secret" && d["metadata"]["name"] == "egret-dbt-ca" } or raise "no egret-dbt-ca"
chk.(sec["metadata"]["namespace"] == "egret", "CA Secret lives in the release namespace, not egret-dbt")
chk.(sec["metadata"]["annotations"]["helm.sh/resource-policy"] == "keep", "CA kept on uninstall")
chk.(sec["stringData"].keys.sort == %w[ca.crt ca.key], "CA keys")
File.write(ARGV[1], sec["stringData"]["ca.crt"]); File.write(ARGV[2], sec["stringData"]["ca.key"])
dep = docs.find { |d| d["kind"] == "Deployment" && d["metadata"]["name"] == "egret" }
sp = dep["spec"]["template"]["spec"]; c = sp["containers"][0]
env = c["env"].to_h { |e| [e["name"], e["value"]] }
chk.(env["EGRET_DBT__POD__TLS__MODE"] == "required", "default mode is required")
chk.(env["EGRET_DBT__POD__TLS__CA_CERT_FILE"] == "/etc/egret-dbt-ca/ca.crt" && env["EGRET_DBT__POD__TLS__CA_KEY_FILE"] == "/etc/egret-dbt-ca/ca.key", "CA files")
chk.(env["EGRET_DBT__POD__TLS__CERT_TTL_HOURS"] == "72" && !env.key?("EGRET_DBT__POD__TLS__CA_PREV_CERT_FILE"), "ttl, no prev by default")
vol = sp["volumes"].find { |v| v["name"] == "dbt-ca" }
chk.(vol["secret"]["secretName"] == "egret-dbt-ca" && vol["secret"]["defaultMode"] == 0o440 || vol["secret"]["defaultMode"] == 440, "mode 0440 #{vol}")
chk.(vol["secret"]["items"].map { |i| i["key"] } == %w[ca.crt ca.key], "items")
chk.(c["volumeMounts"] == [{ "name" => "dbt-ca", "mountPath" => "/etc/egret-dbt-ca", "readOnly" => true }], "mount")
chk.(sp["securityContext"] == { "fsGroup" => 10001 }, "fsGroup for the image uid")
' "$tmp/on.yaml" "$tmp/ca.crt" "$tmp/ca.key"
# the CA egret loads: CA:TRUE, keyCertSign, and a PKCS#8 key (rcgen cannot read genCA's RSA PKCS#1)
txt=$(openssl x509 -in "$tmp/ca.crt" -noout -text)
grep -q 'CA:TRUE' <<<"$txt" || { echo "CA lacks basicConstraints CA:TRUE"; exit 1; }
grep -q 'Certificate Sign' <<<"$txt" || { echo "CA lacks keyCertSign"; exit 1; }
head -1 "$tmp/ca.key" | grep -q 'BEGIN PRIVATE KEY' || { echo "CA key is not PKCS#8"; exit 1; }
echo "CA Secret OK"
# the pod key is never rendered into the dbt namespace
! grep -B2 -A8 'namespace: egret-dbt$' "$tmp/on.yaml" | grep -q 'ca.key' || { echo "CA key leaked into the dbt namespace"; exit 1; }
# mode=off: no Secret, no mount, no CA keys, old behaviour
helm template egret . -n egret "${on[@]}" --set dbt.pod.tls.mode=off >"$tmp/off.yaml"
! grep -q 'egret-dbt-ca\|dbt-ca\|CA_KEY_FILE' "$tmp/off.yaml" || { echo "mode=off still renders the CA"; exit 1; }
grep -q 'EGRET_DBT__POD__TLS__MODE, value: "off"' "$tmp/off.yaml" || { echo "mode=off not passed"; exit 1; }
# own Secret: the chart creates none but mounts it; prevCa adds the second certificate
helm template egret . -n egret "${on[@]}" --set dbt.pod.tls.caSecret=my-ca --set dbt.pod.tls.prevCa=true >"$tmp/own.yaml"
! grep -q 'name: egret-dbt-ca' "$tmp/own.yaml" || { echo "chart created a CA next to a custom one"; exit 1; }
grep -q 'secretName: my-ca' "$tmp/own.yaml" && grep -q 'CA_PREV_CERT_FILE, value: /etc/egret-dbt-ca/ca-prev.crt' "$tmp/own.yaml" && grep -q 'key: ca-prev.crt' "$tmp/own.yaml" || { echo "custom CA / prevCa not wired"; exit 1; }
# launcher=none, job executor only: no session TLS at all
helm template egret . -n egret "${net[@]}" --set dbt.jobExecutor=kubernetes >"$tmp/job.yaml"
! grep -q 'dbt-ca\|POD__TLS' "$tmp/job.yaml" || { echo "job executor alone renders session TLS"; exit 1; }
echo "dbt mTLS render OK"
# G7c: the per-minor image env vars render only when set (empty default = not offered)
helm template egret . -n egret "${on[@]}" \
  --set dbt.pod.image_1_11=registry.example/egret-dbt:1.11 \
  --set dbt.pod.image_1_12=registry.example/egret-dbt:1.12 >"$tmp/minors.yaml"
grep -q 'EGRET_DBT__POD__IMAGE_1_11, value: "registry.example/egret-dbt:1.11"' "$tmp/minors.yaml" || { echo "IMAGE_1_11 not rendered"; exit 1; }
grep -q 'EGRET_DBT__POD__IMAGE_1_12, value: "registry.example/egret-dbt:1.12"' "$tmp/minors.yaml" || { echo "IMAGE_1_12 not rendered"; exit 1; }
! grep -q 'EGRET_DBT__POD__IMAGE_1_1' "$tmp/on.yaml" || { echo "unset minor images rendered"; exit 1; }
echo "dbt minor images OK"
