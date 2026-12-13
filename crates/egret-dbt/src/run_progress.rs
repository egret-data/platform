//! What a running step says about how far it got. dbt prints one line per node it finishes:
//! `12:00:01  3 of 12 OK created sql table model s.orders ..... [SELECT 1 in 0.2s]`. The runner
//! reads those lines from the step's own log; nothing here is trusted beyond a pair of numbers.

/// Words dbt puts after `k of n` when a node is finished (a started node says `START`).
const FINISHED: [&str; 8] = [
    "OK", "ERROR", "SKIP", "WARN", "PASS", "FAIL", "CANCEL", "PARTIAL",
];

/// A bound on what one step may claim, so a hostile log cannot make a huge number.
const MAX_NODES: i64 = 100_000;

/// `(k, n)` from a finished-node line; `None` for anything else (a START line, a banner).
pub fn finished_node(line: &str) -> Option<(i32, i32)> {
    let mut words = line.split_whitespace();
    while let Some(w) = words.next() {
        let Ok(k) = w.parse::<i64>() else { continue };
        let (Some("of"), Some(n), Some(status)) = (words.next(), words.next(), words.next()) else {
            return None;
        };
        let n: i64 = n.parse().ok()?;
        if !(1..=MAX_NODES).contains(&n) || !(1..=n).contains(&k) {
            return None;
        }
        return FINISHED.contains(&status).then_some((k as i32, n as i32));
    }
    None
}

/// Progress of a whole run, built from the lines of each of its steps in turn.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Tally {
    done_before: i32,
    total_before: i32,
    done_step: i32,
    total_step: i32,
    finished_in_step: i32,
}

impl Tally {
    /// Feed one log line of the current step; `true` when the numbers changed.
    pub fn line(&mut self, line: &str) -> bool {
        let Some((_, n)) = finished_node(line) else {
            return false;
        };
        // dbt numbers nodes itself, but a step that prints two summaries (a `build` after a
        // `seed`) restarts the count; counting lines is the number that never goes backwards.
        self.finished_in_step += 1;
        let before = (self.done(), self.total());
        self.total_step = self.total_step.max(n);
        self.done_step = self.finished_in_step;
        (self.done(), self.total()) != before
    }

    /// The step is over: what it counted is final and the next step starts from there.
    pub fn next_step(&mut self) {
        self.done_before += self.done_step;
        self.total_before += self.total_step.max(self.done_step);
        self.done_step = 0;
        self.total_step = 0;
        self.finished_in_step = 0;
    }

    pub fn done(&self) -> i32 {
        self.done_before + self.done_step
    }

    /// `None` until a line has said how many there are.
    pub fn total(&self) -> Option<i32> {
        let t = self.total_before + self.total_step.max(self.done_step);
        (t > 0).then_some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_finished_line_and_only_that() {
        let ok = "12:00:01  3 of 12 OK created sql table model s.orders .... [SELECT 1 in 0.2s]";
        assert_eq!(finished_node(ok), Some((3, 12)));
        assert_eq!(
            finished_node("1 of 12 ERROR creating sql view model s.v [ERROR in 0.1s]"),
            Some((1, 12))
        );
        assert_eq!(finished_node("4 of 4 SKIP relation s.x"), Some((4, 4)));
        assert_eq!(
            finished_node("3 of 12 START sql table model s.orders"),
            None
        );
        assert_eq!(finished_node("Found 12 models, 3 of them are views"), None);
        assert_eq!(finished_node("13 of 12 OK"), None);
        assert_eq!(finished_node("0 of 0 OK"), None);
        assert_eq!(finished_node("1 of 999999999999 OK"), None);
        assert_eq!(finished_node(""), None);
    }

    #[test]
    fn counts_across_steps_and_never_goes_back() {
        let mut t = Tally::default();
        assert_eq!((t.done(), t.total()), (0, None));
        assert!(t.line("1 of 3 OK a"));
        assert!(t.line("2 of 3 OK b"));
        assert!(!t.line("2 of 3 START c"));
        assert_eq!((t.done(), t.total()), (2, Some(3)));
        t.next_step();
        assert_eq!((t.done(), t.total()), (2, Some(3)));
        assert!(t.line("1 of 2 OK d"));
        assert_eq!((t.done(), t.total()), (3, Some(5)));
        t.next_step();
        assert_eq!((t.done(), t.total()), (3, Some(5)));
    }
}
