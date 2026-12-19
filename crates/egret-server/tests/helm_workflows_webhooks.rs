//! KI-188: the opt-in `/workflows/v1/` proxy for workflow webhooks.
//!
//! Like `helm_opa_listener.rs` and `deployment_probes.rs`, these read the Go
//! templates as text and render the chart with `helm template`: the question is
//! whether the route exists only when `workflow.webhooksEnabled` is true, and
//! never as the broader `/workflows/` prefix.

fn read(rel: &str) -> String {
    let path = format!("{}/../../{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {path}: {e}"))
}

/// The opt-out for the render tests below, typed into the invocation. CI
/// installs helm in the `rust` job; a runner that loses it goes red instead of
/// silently green (same contract as `helm_opa_listener.rs`).
const ALLOW_HELM_SKIP: &str = "EGRET_ALLOW_HELM_SKIP";

fn helm_verdict(has_helm: bool, allow_skip: bool) -> Result<bool, String> {
    match (has_helm, allow_skip) {
        (true, _) => Ok(true),
        (false, true) => Ok(false),
        (false, false) => Err(format!(
            "helm is not installed, so the chart render tests cannot run. Install helm \
             (CI: azure/setup-helm in the `rust` job), or set {ALLOW_HELM_SKIP}=1 to skip them."
        )),
    }
}

#[test]
fn the_helm_gate_fails_rather_than_skipping_and_the_opt_out_must_be_typed() {
    assert_eq!(helm_verdict(true, false), Ok(true));
    assert_eq!(helm_verdict(true, true), Ok(true));
    assert_eq!(helm_verdict(false, true), Ok(false));
    let err = helm_verdict(false, false).expect_err("no helm, no opt-out: fail");
    assert!(err.contains(ALLOW_HELM_SKIP));
}

fn render(args: &[&str]) -> Option<String> {
    let chart = format!("{}/../../deploy/helm/egret", env!("CARGO_MANIFEST_DIR"));
    let out = match std::process::Command::new("helm")
        .args(["template", "egret", &chart])
        .args(args)
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match helm_verdict(false, std::env::var_os(ALLOW_HELM_SKIP).is_some()) {
                Ok(_) => {
                    eprintln!("helm not installed and {ALLOW_HELM_SKIP} set: render test skipped");
                    return None;
                }
                Err(msg) => panic!("{msg}"),
            }
        }
        Err(e) => panic!("could not run helm: {e}"),
    };
    assert!(
        out.status.success(),
        "helm template failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8(out.stdout).expect("utf8"))
}

/// Lines trimmed and stripped of their leading list marker, for exact path
/// comparisons on rendered YAML.
fn list_items(y: &str, key: &str) -> Vec<String> {
    y.lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix("- ").and_then(|l| l.strip_prefix(key)))
        .map(|l| l.trim().to_owned())
        .collect()
}

#[test]
fn values_default_webhooks_enabled_to_false() {
    let values = read("deploy/helm/egret/values.yaml");
    let workflow = values
        .split("\nworkflow:\n")
        .nth(1)
        .expect("no workflow: block");
    assert!(workflow.contains("  webhooksEnabled: false"));
}

#[test]
fn the_ingress_rule_is_exactly_workflows_v1_and_gated_by_the_value() {
    let ingress = read("deploy/helm/egret/templates/ingress.yaml");
    let at = ingress
        .find("          - path: /workflows/v1\n")
        .expect("no /workflows/v1 ingress rule");
    let before = &ingress[..at];
    let guard = before
        .rfind("{{- if")
        .expect("the rule must sit under an if");
    assert!(
        before[guard..].contains(".Values.workflow.webhooksEnabled"),
        "the /workflows/v1 rule must sit under `if .Values.workflow.webhooksEnabled`"
    );
    let rule = &ingress[at..];
    let block = &rule[..rule.find("{{- end }}").expect("unterminated rule")];
    assert!(block.contains("pathType: Prefix"));
    assert!(block.contains("name: egret"));
    assert!(block.contains("port: { number: 8080 }"));
    assert!(
        !ingress
            .lines()
            .any(|l| l.trim() == "- path: /workflows" || l.trim() == "- path: /workflows/"),
        "the broad /workflows prefix must never be routed"
    );
}

#[test]
fn nginx_includes_only_a_webhooks_v1_snippet_and_the_chart_mounts_it_on_demand() {
    let nginx = read("frontend/nginx-prod.conf");
    assert!(nginx.contains("include /etc/nginx/workflows-webhooks/*.conf;"));
    assert!(
        !nginx.contains("location /workflows/ {"),
        "nginx-prod.conf must not route the broad /workflows prefix on its own"
    );

    let snippet = read("deploy/helm/egret/files/workflows-v1-location.conf");
    assert!(snippet.contains("location /workflows/v1/ {"));
    assert!(snippet.contains("proxy_pass http://egret:8080;"));
    assert!(!snippet.contains("location /workflows/ {"));

    let configmap = read("deploy/helm/egret/templates/frontend-workflows-webhooks.yaml");
    assert!(configmap.starts_with("{{- if .Values.workflow.webhooksEnabled }}"));
    assert!(configmap.contains(r#".Files.Get "files/workflows-v1-location.conf""#));

    let deployment = read("deploy/helm/egret/templates/frontend-deployment.yaml");
    let at = deployment
        .find("mountPath: /etc/nginx/workflows-webhooks")
        .expect("frontend Deployment never mounts the snippet");
    let before = &deployment[..at];
    let guard = before
        .rfind("{{- if")
        .expect("the mount must sit under an if");
    assert!(
        before[guard..].contains(".Values.workflow.webhooksEnabled"),
        "the snippet mount must sit under `if .Values.workflow.webhooksEnabled`"
    );
    assert!(deployment.contains("name: egret-frontend-workflows-webhooks"));
}

#[test]
fn rendered_off_has_no_workflows_path_and_no_snippet() {
    for args in [
        vec!["--set", "ingress.enabled=true"],
        vec![
            "--set",
            "ingress.enabled=true",
            "--set",
            "workflow.webhooksEnabled=false",
        ],
    ] {
        let Some(y) = render(&args) else { return };
        // Comments may mention the route (configmap-env.yaml documents the
        // switch); no rendered Kubernetes object or path may carry it.
        let code: String = y
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("/workflows"),
            "off must render no /workflows path anywhere: {:?}\n{code}",
            args
        );
        assert!(!code.contains("workflows-webhooks"));
        assert!(!code.contains("workflows-v1.conf"));
    }
}

#[test]
fn rendered_on_proxies_only_workflows_v1_on_both_edges() {
    let Some(y) = render(&[
        "--set",
        "ingress.enabled=true",
        "--set",
        "workflow.webhooksEnabled=true",
    ]) else {
        return;
    };

    // The ingress rule: exactly /workflows/v1, backend service, 8080.
    let paths = list_items(&y, "path: ");
    assert!(paths.iter().any(|p| p == "/workflows/v1"));
    let workflows: Vec<&String> = paths
        .iter()
        .filter(|p| p.starts_with("/workflows"))
        .collect();
    assert_eq!(
        workflows.len(),
        1,
        "only /workflows/v1 may be routed, never a broader prefix: {paths:?}"
    );
    assert_eq!(workflows[0], "/workflows/v1");
    let at = y.find("- path: /workflows/v1").expect("rendered rule");
    let block: String = y[at..].lines().take(6).collect::<Vec<_>>().join("\n");
    assert!(
        block.contains("name: egret") && block.contains("port: { number: 8080 }"),
        "the rule must target the backend service: {block}"
    );

    // The frontend nginx snippet: rendered and mounted only with the value on.
    assert!(y.contains("name: egret-frontend-workflows-webhooks"));
    assert!(y.contains("location /workflows/v1/ {"));
    assert!(y.contains("proxy_pass http://egret:8080;"));
    assert!(!y.contains("location /workflows/ {"));
    assert!(y.contains("mountPath: /etc/nginx/workflows-webhooks"));

    // The backend switch itself stays wired to the same value.
    assert!(y.contains(r#"EGRET_WORKFLOW__WEBHOOKS_ENABLED: "true""#));
}

#[test]
fn rendered_on_without_ingress_still_proxies_through_the_frontend() {
    let Some(y) = render(&["--set", "workflow.webhooksEnabled=true"]) else {
        return;
    };
    assert!(y.contains("name: egret-frontend-workflows-webhooks"));
    assert!(y.contains("location /workflows/v1/ {"));
    assert!(
        !y.contains("- path: /workflows/v1"),
        "no ingress is rendered when ingress.enabled is false"
    );
    assert!(y.contains(r#"EGRET_WORKFLOW__WEBHOOKS_ENABLED: "true""#));
}
