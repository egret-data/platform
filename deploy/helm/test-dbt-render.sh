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
