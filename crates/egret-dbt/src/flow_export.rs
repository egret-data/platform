//! R1.5 PR 7: map a legacy workflow (Kestra-style YAML) to a draft pipeline.
//!
//! Pure: flow source text and the workspace's connections in, a [`Mapped`] draft or the reasons
//! it cannot be mapped out. It never touches the flow. A flow maps only when *everything* in it
//! has an equivalent; a flow that half-maps would silently drop behaviour, so one reason is
//! enough to refuse it, and every reason found is listed.

use std::collections::{BTreeMap, HashMap, HashSet};

use egret_dbt_api::pipeline::legacy_codes as c;
use egret_dbt_api::{
    DbtLegacyReason, DbtPipelineSpec, DbtPipelineStepDto, DbtPipelineTrigger, DbtStepOnFailure,
    DbtStepType,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A draft and what to tell the author about it.
#[derive(Debug)]
pub struct Mapped {
    pub spec: DbtPipelineSpec,
    pub notes: Vec<String>,
    pub enabled: bool,
}

/// The outcome for one flow: `Ok` is a draft, `Err` is every reason it cannot be one.
pub type Outcome = Result<Mapped, Vec<DbtLegacyReason>>;

const FLOW_KEYS: &[&str] = &[
    "id",
    "namespace",
    "description",
    "labels",
    "revision",
    "disabled",
    "deleted",
    "tasks",
    "triggers",
    "errors",
    "finally",
    "afterExecution",
];
const TASK_BASE: &[&str] = &[
    "id",
    "type",
    "description",
    "timeout",
    "disabled",
    "allowFailure",
    "retry",
    "runIf",
    "allowWarning",
    "logLevel",
    "logToFile",
];
const FLOWABLES: &[&str] = &[
    "Sequential",
    "Parallel",
    "If",
    "Switch",
    "Dag",
    "ForEach",
    "EachSequential",
    "EachParallel",
    "Loop",
    "LoopUntil",
    "Subflow",
    "Flow",
    "AllowFailure",
    "WorkingDirectory",
    "Pause",
];

/// A pipeline name from a flow id: `^[a-z][a-z0-9_]{0,62}$`.
pub fn pipeline_name(flow_id: &str) -> String {
    slug(flow_id, 63, "flow")
}

fn slug(s: &str, max: usize, prefix: &str) -> String {
    let mut out: String = s
        .to_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if !out.starts_with(|ch: char| ch.is_ascii_lowercase()) {
        out = format!("{prefix}_{out}");
    }
    out.truncate(max);
    out
}

/// `PT1H30M`, `P1D`, `PT45S` to seconds. No fractions, months or years.
pub fn iso_seconds(s: &str) -> Option<u64> {
    let rest = s.trim().strip_prefix('P')?;
    let (date, time) = match rest.split_once('T') {
        Some((d, t)) => (d, t),
        None => (rest, ""),
    };
    if date.is_empty() && time.is_empty() {
        return None;
    }
    fn part(mut s: &str, units: &[(char, u64)]) -> Option<u64> {
        let mut total = 0u64;
        let mut last = 0usize;
        while !s.is_empty() {
            let end = s.find(|ch: char| !ch.is_ascii_digit())?;
            if end == 0 {
                return None;
            }
            let n: u64 = s[..end].parse().ok()?;
            let unit = s[end..].chars().next()?;
            let (idx, mult) = units
                .iter()
                .enumerate()
                .find(|(_, (u, _))| *u == unit)
                .map(|(i, (_, m))| (i, *m))?;
            if idx < last {
                return None;
            }
            last = idx + 1;
            total = total.checked_add(n.checked_mul(mult)?)?;
            s = &s[end + unit.len_utf8()..];
        }
        Some(total)
    }
    let d = part(date, &[('D', 86_400)])?;
    let t = part(time, &[('H', 3600), ('M', 60), ('S', 1)])?;
    Some(d + t)
}

struct Cx<'a> {
    reasons: Vec<DbtLegacyReason>,
    notes: Vec<String>,
    conns: &'a HashMap<Uuid, String>,
}

impl Cx<'_> {
    fn why(
        &mut self,
        code: &str,
        path: impl Into<String>,
        task: Option<&str>,
        msg: impl Into<String>,
    ) {
        self.reasons.push(DbtLegacyReason {
            code: code.into(),
            message: msg.into(),
            path: path.into(),
            task_id: task.map(str::to_owned),
        });
    }
}

/// Map one flow. `connections` is `connection id -> connection name` of the flow's workspace.
pub fn map_flow(source: &str, flow_id: &str, connections: &HashMap<Uuid, String>) -> Outcome {
    let mut cx = Cx {
        reasons: vec![],
        notes: vec![],
        conns: connections,
    };
    let doc: Value = match serde_norway::from_str(source) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("the source is not valid YAML: {e}");
            cx.why(c::SOURCE_INVALID, "", None, msg);
            return Err(cx.reasons);
        }
    };
    let Some(root) = doc.as_object() else {
        cx.why(
            c::SOURCE_INVALID,
            "",
            None,
            "the source is not a flow (a mapping)",
        );
        return Err(cx.reasons);
    };

    for k in root.keys() {
        if !FLOW_KEYS.contains(&k.as_str()) {
            cx.why(
                c::FLOW_PROPERTY_UNSUPPORTED,
                k.as_str(),
                None,
                format!("`{k}` has no pipeline equivalent"),
            );
        }
    }
    for k in ["errors", "finally", "afterExecution"] {
        if root
            .get(k)
            .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
        {
            cx.why(
                c::ERROR_HANDLERS_UNSUPPORTED,
                k,
                None,
                format!("`{k}` handlers have no pipeline equivalent; use `on_failure` on a step"),
            );
        }
    }
    let enabled = !root
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        cx.notes.push("the flow is disabled; the draft has no trigger enabled by itself — enable it on purpose".into());
    }

    let triggers = map_triggers(&mut cx, root.get("triggers"));
    let steps = map_tasks(&mut cx, root.get("tasks"));

    if !cx.reasons.is_empty() {
        return Err(cx.reasons);
    }
    let description = root
        .get("description")
        .and_then(Value::as_str)
        .map(|d| d.chars().take(500).collect::<String>());
    let spec = DbtPipelineSpec {
        name: pipeline_name(flow_id),
        description,
        partition: None,
        triggers: if enabled { triggers } else { vec![] },
        pool: None,
        on_overlap: Default::default(),
        retry: None,
        notify: None,
        inputs: vec![],
        steps,
    };
    Ok(Mapped {
        spec,
        notes: cx.notes,
        enabled,
    })
}

fn map_triggers(cx: &mut Cx, v: Option<&Value>) -> Vec<DbtPipelineTrigger> {
    let mut out = vec![];
    let Some(list) = v.and_then(Value::as_array) else {
        return out;
    };
    for (i, t) in list.iter().enumerate() {
        let path = format!("triggers[{i}]");
        let Some(m) = t.as_object() else {
            cx.why(c::TRIGGER_UNSUPPORTED, path, None, "a trigger is a mapping");
            continue;
        };
        let ty = m.get("type").and_then(Value::as_str).unwrap_or("");
        if last_segment(ty) != "Schedule" {
            cx.why(
                c::TRIGGER_UNSUPPORTED,
                path,
                None,
                format!("trigger type `{ty}` has no pipeline equivalent (only schedules do)"),
            );
            continue;
        }
        let mut bad = false;
        for k in m.keys() {
            if !["id", "type", "cron", "timezone", "disabled", "description"].contains(&k.as_str())
            {
                cx.why(
                    c::TRIGGER_OPTION_UNSUPPORTED,
                    format!("{path}.{k}"),
                    None,
                    format!("schedule option `{k}` has no pipeline equivalent"),
                );
                bad = true;
            }
        }
        if bad {
            continue;
        }
        if m.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
            cx.notes
                .push(format!("{path}: a disabled schedule was left out"));
            continue;
        }
        let Some(cron) = m.get("cron").and_then(Value::as_str) else {
            cx.why(
                c::VALUE_UNSUPPORTED,
                format!("{path}.cron"),
                None,
                "the schedule has no cron",
            );
            continue;
        };
        let tz = m.get("timezone").and_then(Value::as_str).unwrap_or("UTC");
        out.push(DbtPipelineTrigger::Schedule {
            cron: cron.trim().to_owned(),
            timezone: tz.to_owned(),
        });
    }
    out
}

fn last_segment(ty: &str) -> &str {
    ty.rsplit('.').next().unwrap_or(ty)
}

fn map_tasks(cx: &mut Cx, v: Option<&Value>) -> Vec<DbtPipelineStepDto> {
    let mut steps: Vec<DbtPipelineStepDto> = vec![];
    let Some(list) = v.and_then(Value::as_array) else {
        cx.why(c::VALUE_UNSUPPORTED, "tasks", None, "the flow has no tasks");
        return steps;
    };
    let mut used: HashSet<String> = HashSet::new();
    for (i, t) in list.iter().enumerate() {
        let path = format!("tasks[{i}]");
        let Some(m) = t.as_object() else {
            cx.why(c::VALUE_UNSUPPORTED, path, None, "a task is a mapping");
            continue;
        };
        let tid = m.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let task = Some(tid.as_str());
        let ty = m.get("type").and_then(Value::as_str).unwrap_or("");

        if m.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
            cx.notes
                .push(format!("{path} (`{tid}`): a disabled task was left out"));
            continue;
        }
        if FLOWABLES.contains(&last_segment(ty)) {
            cx.why(
                c::FLOWABLE_UNSUPPORTED,
                path,
                task,
                format!("`{ty}` runs tasks in parallel, in a branch or in a loop; pipeline steps run one after the other"),
            );
            continue;
        }
        if m.contains_key("retry") {
            cx.why(
                c::RETRY_UNSUPPORTED,
                format!("{path}.retry"),
                task,
                "pipeline steps have no retries",
            );
        }
        if m.contains_key("runIf") {
            cx.why(
                c::PROPERTY_UNSUPPORTED,
                format!("{path}.runIf"),
                task,
                "`runIf` has no pipeline equivalent",
            );
        }
        let timeout = match m.get("timeout") {
            None => None,
            Some(Value::String(s)) => match iso_seconds(s) {
                Some(n) if n >= 1 => Some(n),
                _ => {
                    cx.why(
                        c::VALUE_UNSUPPORTED,
                        format!("{path}.timeout"),
                        task,
                        format!("`{s}` is not an ISO 8601 duration of at least a second"),
                    );
                    None
                }
            },
            Some(_) => {
                cx.why(
                    c::VALUE_UNSUPPORTED,
                    format!("{path}.timeout"),
                    task,
                    "`timeout` is an ISO 8601 duration",
                );
                None
            }
        };

        let before = cx.reasons.len();
        let mapped = map_task(cx, &path, task, ty, m, timeout);
        let Some((step_type, params, label)) = mapped else {
            if cx.reasons.len() == before {
                cx.why(
                    c::TASK_TYPE_UNSUPPORTED,
                    path,
                    task,
                    format!("task type `{ty}` has no pipeline step type"),
                );
            }
            continue;
        };

        let mut id = slug(&tid, 41, "step");
        let base = id.clone();
        let mut n = 2;
        while !used.insert(id.clone()) {
            let suffix = format!("_{n}");
            id = format!("{}{suffix}", &base[..base.len().min(41 - suffix.len())]);
            n += 1;
        }
        let label = label.or_else(|| {
            m.get("description")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        steps.push(DbtPipelineStepDto {
            label: label.map(|l| l.chars().take(80).collect()),
            id,
            step_type,
            params,
            after: steps.last().map(|p| vec![p.id.clone()]).unwrap_or_default(),
            on_failure: if m
                .get("allowFailure")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                DbtStepOnFailure::Continue
            } else {
                DbtStepOnFailure::Stop
            },
            retry: None,
            publish_assets: vec![],
        });
    }
    if steps.is_empty() && cx.reasons.is_empty() {
        cx.why(
            c::VALUE_UNSUPPORTED,
            "tasks",
            None,
            "no task is left to run (all are disabled)",
        );
    }
    if steps.len() > 30 {
        cx.why(
            c::VALUE_UNSUPPORTED,
            "tasks",
            None,
            "a pipeline has at most 30 steps",
        );
    }
    steps
}

type Step = (DbtStepType, Value, Option<String>);

/// Reject keys that are neither base keys nor in `own`.
fn only_keys(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    m: &Map<String, Value>,
    own: &[&str],
) -> bool {
    let mut ok = true;
    for k in m.keys() {
        if !TASK_BASE.contains(&k.as_str()) && !own.contains(&k.as_str()) {
            cx.why(
                c::PROPERTY_UNSUPPORTED,
                format!("{path}.{k}"),
                task,
                format!("property `{k}` has no pipeline equivalent"),
            );
            ok = false;
        }
    }
    ok
}

fn text<'a>(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    m: &'a Map<String, Value>,
    k: &str,
) -> Option<&'a str> {
    match m.get(k).and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Some(s),
        _ => {
            cx.why(
                c::VALUE_UNSUPPORTED,
                format!("{path}.{k}"),
                task,
                format!("`{k}` is required text"),
            );
            None
        }
    }
}

fn map_task(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    ty: &str,
    m: &Map<String, Value>,
    timeout: Option<u64>,
) -> Option<Step> {
    match ty {
        "egret.sql" => map_sql(cx, path, task, m, timeout),
        t if last_segment(t) == "Sleep" && t.contains("flow") => {
            map_sleep(cx, path, task, m, timeout)
        }
        t if t.ends_with("http.Request") => map_http(cx, path, task, m, timeout),
        "egret.container" | "io.kestra.plugin.scripts.shell.Commands" => {
            map_container(cx, path, task, m, timeout)
        }
        "io.kestra.plugin.dbt.cli.DbtCLI" => map_dbt(cx, path, task, m),
        _ => None,
    }
}

fn has_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

fn map_sql(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    m: &Map<String, Value>,
    timeout: Option<u64>,
) -> Option<Step> {
    let mut ok = only_keys(
        cx,
        path,
        task,
        m,
        &["database", "sql", "fetchType", "fetch"],
    );
    let sql = text(cx, path, task, m, "sql");
    let db = text(cx, path, task, m, "database");
    let fetch = m
        .get("fetchType")
        .or_else(|| m.get("fetch"))
        .and_then(Value::as_str)
        .unwrap_or("NONE");
    if fetch != "NONE" {
        cx.why(
            c::SQL_ROWS_UNSUPPORTED,
            format!("{path}.fetchType"),
            task,
            format!("`fetchType: {fetch}` keeps rows; `sql.query` keeps none"),
        );
        ok = false;
    }
    if let Some(s) = sql {
        if has_template(s) {
            cx.why(
                c::TEMPLATE_UNSUPPORTED,
                format!("{path}.sql"),
                task,
                "`sql` uses a template; `sql.query` runs the statement as written",
            );
            ok = false;
        }
    }
    let mut conn = None;
    if let Some(d) = db {
        let found = match Uuid::parse_str(d) {
            Ok(u) => cx.conns.get(&u).cloned(),
            Err(_) => cx.conns.values().find(|n| n.as_str() == d).cloned(),
        };
        match found {
            Some(n) => conn = Some(n),
            None => {
                cx.why(
                    c::CONNECTION_UNKNOWN,
                    format!("{path}.database"),
                    task,
                    format!("`{d}` is no connection of this workspace"),
                );
                ok = false;
            }
        }
    }
    if !ok {
        return None;
    }
    cx.notes.push(format!(
        "{path}: `catalog` is empty — a flow's `egret.sql` has none; pick one before deploying"
    ));
    Some((
        DbtStepType::SqlQuery,
        json!({"connection": conn?, "catalog": "", "sql": sql?, "timeout_s": timeout.unwrap_or(300)}),
        None,
    ))
}

fn map_sleep(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    m: &Map<String, Value>,
    timeout: Option<u64>,
) -> Option<Step> {
    let ok = only_keys(cx, path, task, m, &["duration"]);
    let d = text(cx, path, task, m, "duration")?;
    let Some(secs) = iso_seconds(d).filter(|s| *s >= 1) else {
        cx.why(
            c::VALUE_UNSUPPORTED,
            format!("{path}.duration"),
            task,
            format!("`{d}` is not an ISO 8601 duration of at least a second"),
        );
        return None;
    };
    let t = timeout.unwrap_or(secs + 60).max(secs);
    if t > 172_800 {
        cx.why(
            c::VALUE_UNSUPPORTED,
            format!("{path}.duration"),
            task,
            "`wait.time` waits at most 48 hours",
        );
        return None;
    }
    ok.then(|| {
        (
            DbtStepType::WaitTime,
            json!({"duration_s": secs, "timeout_s": t}),
            None,
        )
    })
}

fn secret_only(s: &str) -> bool {
    let t = s.trim();
    let Some(inner) = t.strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) else {
        return false;
    };
    let i = inner.trim();
    let name = i
        .strip_prefix("secret('")
        .and_then(|r| r.strip_suffix("')"))
        .or_else(|| {
            i.strip_prefix("secret(\"")
                .and_then(|r| r.strip_suffix("\")"))
        });
    name.is_some_and(|n| {
        !n.is_empty()
            && n.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.')
    })
}

/// Text that may carry templates: only a whole `secret('X')` is allowed.
fn tmpl_ok(cx: &mut Cx, path: String, task: Option<&str>, s: &str) -> bool {
    if has_template(s) && !secret_only(s) {
        cx.why(
            c::TEMPLATE_UNSUPPORTED,
            path,
            task,
            "only a whole `{{ secret('NAME') }}` is allowed as a value",
        );
        return false;
    }
    true
}

fn map_http(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    m: &Map<String, Value>,
    timeout: Option<u64>,
) -> Option<Step> {
    let mut ok = only_keys(
        cx,
        path,
        task,
        m,
        &["uri", "method", "headers", "body", "contentType"],
    );
    let uri = text(cx, path, task, m, "uri");
    if let Some(u) = uri {
        if has_template(u) {
            cx.why(
                c::TEMPLATE_UNSUPPORTED,
                format!("{path}.uri"),
                task,
                "`uri` uses a template; a url cannot carry one",
            );
            ok = false;
        }
    }
    let method = m
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_uppercase();
    if !["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&method.as_str()) {
        cx.why(
            c::VALUE_UNSUPPORTED,
            format!("{path}.method"),
            task,
            format!("method `{method}` is not allowed; use GET, POST, PUT, PATCH or DELETE"),
        );
        ok = false;
    }
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    if let Some(h) = m.get("headers") {
        match h.as_object() {
            Some(o) => {
                for (k, v) in o {
                    match v.as_str() {
                        Some(s) => {
                            ok &= tmpl_ok(cx, format!("{path}.headers.{k}"), task, s);
                            headers.insert(k.clone(), s.to_owned());
                        }
                        None => {
                            cx.why(
                                c::VALUE_UNSUPPORTED,
                                format!("{path}.headers.{k}"),
                                task,
                                "a header value is text",
                            );
                            ok = false;
                        }
                    }
                }
            }
            None => {
                cx.why(
                    c::VALUE_UNSUPPORTED,
                    format!("{path}.headers"),
                    task,
                    "`headers` is a mapping of text",
                );
                ok = false;
            }
        }
    }
    if let Some(ct) = m.get("contentType").and_then(Value::as_str) {
        headers
            .entry("Content-Type".into())
            .or_insert_with(|| ct.to_owned());
    }
    let mut p = json!({"method": method, "url": uri?, "timeout_s": timeout.unwrap_or(60)});
    if !headers.is_empty() {
        p["headers"] = json!(headers);
    }
    match m.get("body") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => {
            ok &= tmpl_ok(cx, format!("{path}.body"), task, s);
            p["body"] = json!(s);
        }
        Some(_) => {
            cx.why(
                c::VALUE_UNSUPPORTED,
                format!("{path}.body"),
                task,
                "`body` is text",
            );
            ok = false;
        }
    }
    ok.then_some((DbtStepType::HttpRequest, p, None))
}

fn map_container(
    cx: &mut Cx,
    path: &str,
    task: Option<&str>,
    m: &Map<String, Value>,
    timeout: Option<u64>,
) -> Option<Step> {
    let mut ok = only_keys(
        cx,
        path,
        task,
        m,
        &["containerImage", "image", "commands", "env"],
    );
    let image = m
        .get("containerImage")
        .or_else(|| m.get("image"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    if image.is_none() {
        cx.why(
            c::VALUE_UNSUPPORTED,
            format!("{path}.containerImage"),
            task,
            "a container image is required",
        );
        ok = false;
    }
    let mut cmds: Vec<String> = vec![];
    match m.get("commands").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => {
            for (j, v) in a.iter().enumerate() {
                match v.as_str() {
                    Some(s) => {
                        if has_template(s) {
                            cx.why(
                                c::TEMPLATE_UNSUPPORTED,
                                format!("{path}.commands[{j}]"),
                                task,
                                "a command uses a template",
                            );
                            ok = false;
                        }
                        cmds.push(s.to_owned());
                    }
                    None => {
                        cx.why(
                            c::VALUE_UNSUPPORTED,
                            format!("{path}.commands[{j}]"),
                            task,
                            "a command is text",
                        );
                        ok = false;
                    }
                }
            }
        }
        _ => {
            cx.why(
                c::VALUE_UNSUPPORTED,
                format!("{path}.commands"),
                task,
                "`commands` is a list of at least one command",
            );
            ok = false;
        }
    }
    let mut env = BTreeMap::new();
    if let Some(e) = m.get("env") {
        match e.as_object() {
            Some(o) => {
                for (k, v) in o {
                    match v.as_str() {
                        Some(s) => {
                            ok &= tmpl_ok(cx, format!("{path}.env.{k}"), task, s);
                            env.insert(k.clone(), s.to_owned());
                        }
                        None => {
                            cx.why(
                                c::VALUE_UNSUPPORTED,
                                format!("{path}.env.{k}"),
                                task,
                                "an env value is text",
                            );
                            ok = false;
                        }
                    }
                }
            }
            None => {
                cx.why(
                    c::VALUE_UNSUPPORTED,
                    format!("{path}.env"),
                    task,
                    "`env` is a mapping of text",
                );
                ok = false;
            }
        }
    }
    if !ok {
        return None;
    }
    let mut p = json!({"image": image?, "commands": cmds, "timeout_s": timeout.unwrap_or(300)});
    if !env.is_empty() {
        p["env"] = json!(env);
    }
    Some((DbtStepType::ScriptContainer, p, None))
}

fn map_dbt(cx: &mut Cx, path: &str, task: Option<&str>, m: &Map<String, Value>) -> Option<Step> {
    let mut ok = only_keys(cx, path, task, m, &["commands"]);
    let cmds: Vec<&str> = m
        .get("commands")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if cmds.len() != 1 {
        cx.why(
            c::VALUE_UNSUPPORTED,
            format!("{path}.commands"),
            task,
            "exactly one dbt command maps to one step",
        );
        return None;
    }
    let words: Vec<&str> = cmds[0].split_whitespace().collect();
    if words.first() != Some(&"dbt") || has_template(cmds[0]) {
        let code = if has_template(cmds[0]) {
            c::TEMPLATE_UNSUPPORTED
        } else {
            c::VALUE_UNSUPPORTED
        };
        cx.why(
            code,
            format!("{path}.commands[0]"),
            task,
            "the command must be a plain `dbt ...` command",
        );
        return None;
    }
    let (ty, mut i) = match (words.get(1).copied(), words.get(2).copied()) {
        (Some("build"), _) => (DbtStepType::DbtBuild, 2),
        (Some("run"), _) => (DbtStepType::DbtRun, 2),
        (Some("test"), _) => (DbtStepType::DbtTest, 2),
        (Some("seed"), _) => (DbtStepType::DbtSeed, 2),
        (Some("snapshot"), _) => (DbtStepType::DbtSnapshot, 2),
        (Some("source"), Some("freshness")) => (DbtStepType::DbtSourceFreshness, 3),
        _ => {
            cx.why(
                c::VALUE_UNSUPPORTED,
                format!("{path}.commands[0]"),
                task,
                "only dbt build, run, test, seed, snapshot and source freshness map",
            );
            return None;
        }
    };
    let mut p = Map::new();
    while i < words.len() {
        let w = words[i];
        let key = match w {
            "--select" | "-s" | "--models" | "-m" => "select",
            "--exclude" => "exclude",
            _ => {
                cx.why(c::VALUE_UNSUPPORTED, format!("{path}.commands[0]"), task, format!("dbt option `{w}` has no pipeline equivalent; only --select and --exclude do"));
                ok = false;
                break;
            }
        };
        // A selector may be several words (`--select a b`) up to the next option.
        let mut j = i + 1;
        let mut parts = vec![];
        while j < words.len() && !words[j].starts_with('-') {
            parts.push(words[j]);
            j += 1;
        }
        if parts.is_empty() {
            cx.why(
                c::VALUE_UNSUPPORTED,
                format!("{path}.commands[0]"),
                task,
                format!("`{w}` has no value"),
            );
            ok = false;
            break;
        }
        p.insert(key.into(), json!(parts.join(" ")));
        i = j;
    }
    ok.then(|| (ty, Value::Object(p), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conns() -> HashMap<Uuid, String> {
        HashMap::from([(Uuid::from_u128(7), "warehouse".to_owned())])
    }
    fn ok(src: &str) -> Mapped {
        map_flow(src, "My-Flow", &conns()).unwrap_or_else(|r| panic!("{r:#?}"))
    }
    fn codes(src: &str) -> Vec<String> {
        map_flow(src, "f", &conns())
            .expect_err("not mappable")
            .into_iter()
            .map(|r| r.code)
            .collect()
    }
    const SQL: &str = "id: f\nnamespace: n\ntasks:\n  - id: q\n    type: egret.sql\n    database: warehouse\n    sql: select 1\n";

    #[test]
    fn durations() {
        assert_eq!(iso_seconds("PT1H30M"), Some(5400));
        assert_eq!(iso_seconds("P1D"), Some(86_400));
        assert_eq!(iso_seconds("PT45S"), Some(45));
        assert_eq!(iso_seconds("P1DT2H"), Some(93_600));
        for bad in ["", "P", "PT", "1H", "PT1.5S", "PTM", "P1M", "PT1S2H"] {
            assert_eq!(iso_seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_are_slugs() {
        assert_eq!(pipeline_name("My-Flow"), "my_flow");
        assert_eq!(pipeline_name("1st.run"), "flow_1st_run");
        assert_eq!(pipeline_name(&"a".repeat(100)).len(), 63);
    }

    #[test]
    fn sql_by_name_and_by_id() {
        let m = ok(SQL);
        assert_eq!(m.spec.name, "my_flow");
        let s = &m.spec.steps[0];
        assert_eq!(s.step_type, DbtStepType::SqlQuery);
        assert_eq!(s.params["connection"], "warehouse");
        assert_eq!(s.params["timeout_s"], 300);
        assert!(m.notes.iter().any(|n| n.contains("catalog")));
        let by_id = SQL.replace("warehouse", &Uuid::from_u128(7).to_string());
        assert_eq!(ok(&by_id).spec.steps[0].params["connection"], "warehouse");
    }

    #[test]
    fn sql_unmappable() {
        assert_eq!(
            codes(&SQL.replace("warehouse", "nope")),
            [c::CONNECTION_UNKNOWN]
        );
        assert_eq!(
            codes(&format!("{SQL}    fetchType: FETCH\n")),
            [c::SQL_ROWS_UNSUPPORTED]
        );
        assert_eq!(
            codes(&SQL.replace("select 1", "select '{{ inputs.d }}'")),
            [c::TEMPLATE_UNSUPPORTED]
        );
    }

    #[test]
    fn sleep() {
        let m = ok(
            "tasks:\n  - id: s\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT5M\n",
        );
        let s = &m.spec.steps[0];
        assert_eq!(s.step_type, DbtStepType::WaitTime);
        assert_eq!(s.params, json!({"duration_s": 300, "timeout_s": 360}));
        let long =
            "tasks:\n  - id: s\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: P3D\n";
        assert_eq!(codes(long), [c::VALUE_UNSUPPORTED]);
        let junk = long.replace("P3D", "soon");
        assert_eq!(codes(&junk), [c::VALUE_UNSUPPORTED]);
    }

    #[test]
    fn http() {
        let m = ok("tasks:\n  - id: h\n    type: io.kestra.plugin.core.http.Request\n    uri: https://a.test/x\n    method: post\n    contentType: application/json\n    headers:\n      Authorization: \"{{ secret('TOKEN') }}\"\n    body: '{\"a\":1}'\n    timeout: PT30S\n");
        let s = &m.spec.steps[0];
        assert_eq!(s.step_type, DbtStepType::HttpRequest);
        assert_eq!(s.params["method"], "POST");
        assert_eq!(s.params["timeout_s"], 30);
        assert_eq!(s.params["headers"]["Content-Type"], "application/json");
        assert_eq!(
            s.params["headers"]["Authorization"],
            "{{ secret('TOKEN') }}"
        );
        let get = ok("tasks:\n  - id: h\n    type: io.kestra.plugin.fs.http.Request\n    uri: https://a.test\n");
        assert_eq!(get.spec.steps[0].params["method"], "GET");
        assert_eq!(get.spec.steps[0].params["timeout_s"], 60);
    }

    #[test]
    fn http_unmappable() {
        let base = "tasks:\n  - id: h\n    type: io.kestra.plugin.core.http.Request\n    uri: https://a.test\n";
        assert_eq!(
            codes(&format!("{base}    method: HEAD\n")),
            [c::VALUE_UNSUPPORTED]
        );
        assert_eq!(
            codes(&format!(
                "{base}    headers:\n      X: \"{{{{ vars.x }}}}\"\n"
            )),
            [c::TEMPLATE_UNSUPPORTED]
        );
        assert_eq!(
            codes(&format!("{base}    body: \"a {{{{ secret('T') }}}} b\"\n")),
            [c::TEMPLATE_UNSUPPORTED]
        );
        assert_eq!(
            codes(&base.replace("https://a.test", "https://a.test/{{ inputs.p }}")),
            [c::TEMPLATE_UNSUPPORTED]
        );
        assert_eq!(
            codes(&format!("{base}    options:\n      readTimeout: PT1S\n")),
            [c::PROPERTY_UNSUPPORTED]
        );
    }

    #[test]
    fn container() {
        let m = ok("tasks:\n  - id: c\n    type: io.kestra.plugin.scripts.shell.Commands\n    containerImage: alpine:3\n    commands:\n      - echo hi\n    env:\n      A: b\n    timeout: PT10M\n");
        let s = &m.spec.steps[0];
        assert_eq!(s.step_type, DbtStepType::ScriptContainer);
        assert_eq!(
            s.params,
            json!({"image": "alpine:3", "commands": ["echo hi"], "env": {"A": "b"}, "timeout_s": 600})
        );
    }

    #[test]
    fn container_unmappable() {
        let base = "tasks:\n  - id: c\n    type: egret.container\n    containerImage: alpine:3\n    commands: [echo hi]\n";
        assert_eq!(
            codes(&format!("{base}    taskRunner:\n      type: docker\n")),
            [c::PROPERTY_UNSUPPORTED]
        );
        assert_eq!(
            codes(&base.replace("[echo hi]", "[\"echo {{ execution.id }}\"]")),
            [c::TEMPLATE_UNSUPPORTED]
        );
        assert_eq!(
            codes(&base.replace("    containerImage: alpine:3\n", "")),
            [c::VALUE_UNSUPPORTED]
        );
    }

    #[test]
    fn dbt() {
        let t = |cmd: &str| {
            format!("tasks:\n  - id: d\n    type: io.kestra.plugin.dbt.cli.DbtCLI\n    commands:\n      - {cmd}\n")
        };
        let m = ok(&t("dbt build --select tag:daily+ --exclude legacy"));
        let s = &m.spec.steps[0];
        assert_eq!(s.step_type, DbtStepType::DbtBuild);
        assert_eq!(
            s.params,
            json!({"select": "tag:daily+", "exclude": "legacy"})
        );
        assert_eq!(
            ok(&t("dbt source freshness")).spec.steps[0].step_type,
            DbtStepType::DbtSourceFreshness
        );
        assert_eq!(
            ok(&t("dbt test")).spec.steps[0].step_type,
            DbtStepType::DbtTest
        );
        assert_eq!(
            codes(&t("dbt build --full-refresh")),
            [c::VALUE_UNSUPPORTED]
        );
        assert_eq!(codes(&t("dbt docs generate")), [c::VALUE_UNSUPPORTED]);
        assert_eq!(
            codes(&t("dbt run --select {{ inputs.m }}")),
            [c::TEMPLATE_UNSUPPORTED]
        );
        assert_eq!(codes(&t("ls")), [c::VALUE_UNSUPPORTED]);
    }

    #[test]
    fn chain_ids_and_failure() {
        let m = ok("description: nightly\ntasks:\n  - id: Load-Data\n    type: egret.sql\n    database: warehouse\n    sql: select 1\n    description: load\n    allowFailure: true\n  - id: load_data\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT1S\n  - id: off\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT1S\n    disabled: true\n");
        assert_eq!(m.spec.description.as_deref(), Some("nightly"));
        assert_eq!(m.spec.steps.len(), 2);
        assert_eq!(m.spec.steps[0].id, "load_data");
        assert_eq!(m.spec.steps[1].id, "load_data_2");
        assert_eq!(m.spec.steps[1].after, ["load_data"]);
        assert_eq!(m.spec.steps[0].on_failure, DbtStepOnFailure::Continue);
        assert_eq!(m.spec.steps[0].label.as_deref(), Some("load"));
        assert!(m.notes.iter().any(|n| n.contains("disabled task")));
    }

    #[test]
    fn schedule_trigger() {
        let m = ok(&format!("{SQL}triggers:\n  - id: t\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: \"0 6 * * *\"\n    timezone: Asia/Ho_Chi_Minh\n"));
        assert!(
            matches!(&m.spec.triggers[0], DbtPipelineTrigger::Schedule { cron, timezone } if cron == "0 6 * * *" && timezone == "Asia/Ho_Chi_Minh")
        );
        let d = ok(&format!("{SQL}triggers:\n  - id: t\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: \"0 6 * * *\"\n    disabled: true\n"));
        assert!(d.spec.triggers.is_empty());
        let off = ok(&format!("disabled: true\n{SQL}triggers:\n  - id: t\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: \"0 6 * * *\"\n"));
        assert!(!off.enabled && off.spec.triggers.is_empty());
    }

    #[test]
    fn trigger_unmappable() {
        let t = |body: &str| format!("{SQL}triggers:\n  - id: t\n{body}");
        assert_eq!(
            codes(&t(
                "    type: io.kestra.plugin.core.trigger.Webhook\n    key: k\n"
            )),
            [c::TRIGGER_UNSUPPORTED]
        );
        assert_eq!(codes(&t("    type: io.kestra.plugin.core.trigger.Schedule\n    cron: \"* * * * *\"\n    backfill:\n      start: 2024-01-01T00:00:00Z\n")), [c::TRIGGER_OPTION_UNSUPPORTED]);
    }

    #[test]
    fn flow_level_unmappable() {
        assert_eq!(
            codes(&format!("{SQL}inputs:\n  - id: d\n    type: STRING\n")),
            [c::FLOW_PROPERTY_UNSUPPORTED]
        );
        assert_eq!(
            codes(&format!("{SQL}concurrency:\n  limit: 1\n")),
            [c::FLOW_PROPERTY_UNSUPPORTED]
        );
        for k in ["errors", "finally", "afterExecution"] {
            let src = format!(
                "{SQL}{k}:\n  - id: e\n    type: io.kestra.plugin.core.log.Log\n    message: x\n"
            );
            assert_eq!(codes(&src), [c::ERROR_HANDLERS_UNSUPPORTED], "{k}");
        }
        // An empty list is not a handler.
        ok(&format!("{SQL}errors: []\n"));
    }

    #[test]
    fn task_level_unmappable() {
        let t = |extra: &str| {
            format!("tasks:\n  - id: s\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT1S\n{extra}")
        };
        assert_eq!(
            codes(&t(
                "    retry:\n      type: constant\n      interval: PT1S\n      maxAttempt: 3\n"
            )),
            [c::RETRY_UNSUPPORTED]
        );
        assert_eq!(
            codes(&t("    runIf: \"{{ true }}\"\n")),
            [c::PROPERTY_UNSUPPORTED]
        );
        assert_eq!(codes(&t("    timeout: soon\n")), [c::VALUE_UNSUPPORTED]);
        for f in [
            "io.kestra.plugin.core.flow.Parallel",
            "io.kestra.plugin.core.flow.If",
            "io.kestra.plugin.core.flow.Subflow",
            "io.kestra.plugin.core.flow.ForEach",
            "io.kestra.plugin.core.flow.Pause",
        ] {
            let src = format!("tasks:\n  - id: p\n    type: {f}\n");
            assert_eq!(codes(&src), [c::FLOWABLE_UNSUPPORTED], "{f}");
        }
        for ty in [
            "io.kestra.plugin.core.log.Log",
            "io.kestra.plugin.scripts.python.Script",
            "egret.dataapi.call",
            "egret.report.send",
        ] {
            let src = format!("tasks:\n  - id: p\n    type: {ty}\n");
            assert_eq!(codes(&src), [c::TASK_TYPE_UNSUPPORTED], "{ty}");
        }
    }

    #[test]
    fn every_reason_is_listed() {
        let src = "inputs: []\nfoo: 1\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n  - id: b\n    type: io.kestra.plugin.core.flow.Parallel\n";
        assert_eq!(
            codes(src),
            [
                c::FLOW_PROPERTY_UNSUPPORTED,
                c::FLOW_PROPERTY_UNSUPPORTED,
                c::TASK_TYPE_UNSUPPORTED,
                c::FLOWABLE_UNSUPPORTED
            ]
        );
        let r = map_flow(src, "f", &conns()).unwrap_err();
        assert_eq!(r[2].task_id.as_deref(), Some("a"));
        assert_eq!(r[2].path, "tasks[0]");
    }

    #[test]
    fn bad_source() {
        assert_eq!(codes("a: [1"), [c::SOURCE_INVALID]);
        assert_eq!(codes("- a\n- b\n"), [c::SOURCE_INVALID]);
        assert_eq!(codes("tasks: []\n"), [c::VALUE_UNSUPPORTED]);
    }

    #[test]
    fn draft_round_trips_through_the_pipeline_file_format() {
        let m = ok(&format!(
            "{SQL}  - id: w\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT1S\n"
        ));
        let y = crate::pipeline_spec::to_yaml(&m.spec);
        let back = crate::pipeline_spec::parse_yaml(&y).expect("parses");
        assert_eq!(back.spec.steps.len(), 2);
        // The only finding on a fresh draft is the catalog the author must pick.
        let checked = crate::pipeline_spec::check(&m.spec, Some("my_flow"));
        assert!(
            checked.errors.iter().all(|e| e.path.contains("catalog")),
            "{:?}",
            checked.errors
        );
    }
}
