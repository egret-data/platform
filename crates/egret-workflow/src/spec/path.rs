//! The ONE spelling of a task's path -- the `path` a validation finding
//! carries and the `uid` a graph node carries (`graph`, W7c spec §3.1).
//!
//! A root task is `{list}.{id}` for the four root lists, a nested task is
//! `{parent}.{id}`, whichever of the parent's lists (`tasks`, `then`, a
//! `Switch` case, a `Dag` node, its own `errors:`) holds it. `spec::validate`,
//! `plugins::leaves`, `scripts::script_tasks` and `graph` all build paths
//! through these two functions, so a finding and a node name the same place.
//!
//! [`every_task`] is the one walk over the whole tree; `plugins::leaves`,
//! `scripts::script_tasks` and the namespace dependencies (W7d) filter it.

use crate::models::{Flow, Task};

/// The flow's four root lists, in Kestra's `Flow.allTasks()` order, each
/// with the name its paths start with.
pub(crate) fn root_lists(flow: &Flow) -> [(&'static str, &[Task]); 4] {
    [
        ("tasks", &flow.tasks),
        ("errors", &flow.errors),
        ("finally", &flow.finally_),
        ("afterExecution", &flow.after_execution),
    ]
}

/// The path of the task `id` under `prefix` -- a root list's name or the
/// parent task's own path.
pub(crate) fn task_path(prefix: &str, id: &str) -> String {
    format!("{prefix}.{id}")
}

/// The task `id`, from anywhere in `flow` -- the same tree [`every_task`]
/// walks (all four root lists, every depth, [`Task::children`] and
/// [`Task::error_children`]), without building paths.
///
/// **The one lookup the worker uses to turn a stored run's task id back into
/// its model task** (end hooks A4 fix round, 2026-10-27). There were five
/// private copies (`claim::leaf`, `spawn::find_task`, `subflow::subflow_of`,
/// `working_dir::block_of` and `parent_block_of`), and each walked a different
/// subset: `claim::leaf` missed the flow's `finally:`, `spawn::find_task`
/// missed every `errors:` list below the root, and both `working_dir` walks
/// saw `flow.tasks` alone. The plan reaches all of these lists, so the worker
/// was asked to run a task it could not find and failed it as corrupt or as
/// not a leaf.
///
/// Task ids are unique across a whole flow (`spec::validate`'s
/// `duplicate_task_id` walks this same tree), so the id is a key and the
/// first match is the only one.
pub(crate) fn find_task<'a>(flow: &'a Flow, id: &str) -> Option<&'a Task> {
    fn walk<'a>(task: &'a Task, id: &str) -> Option<&'a Task> {
        if task.id == id {
            return Some(task);
        }
        task.children()
            .into_iter()
            .chain(task.error_children())
            .find_map(|c| walk(c, id))
    }
    root_lists(flow)
        .into_iter()
        .flat_map(|(_, list)| list.iter())
        .find_map(|t| walk(t, id))
}

/// Every task in `flow` with its path, in all four root lists and at every
/// depth -- through [`Task::children`] **and** [`Task::error_children`], so a
/// task inside a flowable's `errors:` is visited. Pre-order: a parent before
/// its children, `children()` before `error_children()`.
pub(crate) fn every_task(flow: &Flow) -> Vec<(String, &Task)> {
    fn walk<'a>(task: &'a Task, path: String, out: &mut Vec<(String, &'a Task)>) {
        let children: Vec<&Task> = task
            .children()
            .into_iter()
            .chain(task.error_children())
            .collect();
        out.push((path.clone(), task));
        for child in children {
            walk(child, task_path(&path, &child.id), out);
        }
    }
    let mut out = Vec::new();
    for (name, list) in root_lists(flow) {
        for task in list {
            walk(task, task_path(name, &task.id), &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse::parse;

    const LOG: &str = "io.kestra.plugin.core.log.Log";

    /// Every root list filled; `seq` holds a leaf, an `If` (then/else) and
    /// its own `errors:`, so both child lists and depth are walked.
    fn fixture() -> Flow {
        let src = format!(
            r#"
id: f
namespace: company.team
tasks:
  - id: seq
    type: io.kestra.plugin.core.flow.Sequential
    tasks:
      - id: a
        type: {LOG}
        message: a
      - id: cond
        type: io.kestra.plugin.core.flow.If
        condition: "{{{{ true }}}}"
        then:
          - id: deep
            type: {LOG}
            message: deep
        else:
          - id: other
            type: {LOG}
            message: other
    errors:
      - id: seq_err
        type: {LOG}
        message: seq_err
  - id: t2
    type: {LOG}
    message: t2
errors:
  - id: e1
    type: {LOG}
    message: e1
finally:
  - id: fin1
    type: {LOG}
    message: fin1
afterExecution:
  - id: ae1
    type: {LOG}
    message: ae1
"#
        );
        parse(&src).expect("fixture parses")
    }

    fn ids(tasks: &[Task]) -> Vec<&str> {
        tasks.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn root_lists_are_the_four_lists_in_kestra_order() {
        let flow = fixture();
        let lists = root_lists(&flow);
        let got: Vec<(&str, Vec<&str>)> = lists.iter().map(|(n, l)| (*n, ids(l))).collect();
        assert_eq!(
            got,
            vec![
                ("tasks", vec!["seq", "t2"]),
                ("errors", vec!["e1"]),
                ("finally", vec!["fin1"]),
                ("afterExecution", vec!["ae1"]),
            ]
        );
        // The slices are the flow's own, not copies.
        assert!(std::ptr::eq(lists[0].1, flow.tasks.as_slice()));
        assert!(std::ptr::eq(lists[3].1, flow.after_execution.as_slice()));
    }

    #[test]
    fn task_path_joins_prefix_and_id_with_a_dot() {
        assert_eq!(task_path("tasks", "a"), "tasks.a");
        assert_eq!(task_path("afterExecution", "ae1"), "afterExecution.ae1");
        assert_eq!(task_path("tasks.seq.cond", "deep"), "tasks.seq.cond.deep");
    }

    #[test]
    fn find_task_reaches_every_root_list() {
        let flow = fixture();
        for id in ["seq", "t2", "e1", "fin1", "ae1"] {
            assert_eq!(find_task(&flow, id).map(|t| t.id.as_str()), Some(id));
        }
    }

    #[test]
    fn find_task_reaches_depth_both_child_lists_and_nested_errors() {
        let flow = fixture();
        // `a` and `cond` are children; `deep`/`other` are the If's then/else
        // at depth 2; `seq_err` sits in a flowable's own `errors:`.
        for id in ["a", "cond", "deep", "other", "seq_err"] {
            assert_eq!(find_task(&flow, id).map(|t| t.id.as_str()), Some(id));
        }
    }

    #[test]
    fn find_task_of_a_missing_id_is_none() {
        assert!(find_task(&fixture(), "nope").is_none());
        // A path is not an id.
        assert!(find_task(&fixture(), "tasks.seq").is_none());
    }

    #[test]
    fn every_task_is_pre_order_children_before_error_children_once_each() {
        let flow = fixture();
        let got: Vec<(String, &str)> = every_task(&flow)
            .into_iter()
            .map(|(p, t)| (p, t.id.as_str()))
            .collect();
        let want: Vec<(String, &str)> = [
            ("tasks.seq", "seq"),
            ("tasks.seq.a", "a"),
            ("tasks.seq.cond", "cond"),
            ("tasks.seq.cond.deep", "deep"),
            ("tasks.seq.cond.other", "other"),
            ("tasks.seq.seq_err", "seq_err"),
            ("tasks.t2", "t2"),
            ("errors.e1", "e1"),
            ("finally.fin1", "fin1"),
            ("afterExecution.ae1", "ae1"),
        ]
        .into_iter()
        .map(|(p, id)| (p.to_string(), id))
        .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn every_task_of_an_empty_flow_is_empty() {
        let flow = parse("id: f\nnamespace: company.team\ntasks: []\n").expect("parses");
        assert!(every_task(&flow).is_empty());
        assert!(find_task(&flow, "a").is_none());
    }
}
