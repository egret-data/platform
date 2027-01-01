//! The commits of a repository, as `git rev-list --parents` lists them.

use std::collections::{HashMap, HashSet};

pub type CommitId = [u8; 20];

/// Most commits one walk reads; a longer history has no set.
pub const MAX_COMMITS: usize = 200_000;

/// A commit and all its ancestors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum History {
    Known(HashSet<CommitId>),
    TooLong,
    Unreadable,
}

/// 40 hex digits only.
pub fn commit_id(hex_id: &str) -> Option<CommitId> {
    let mut id = [0; 20];
    hex::decode_to_slice(hex_id, &mut id).ok()?;
    Some(id)
}

pub struct Graph {
    index: HashMap<CommitId, u32>,
    ids: Vec<CommitId>,
    parents: Vec<Vec<u32>>,
}

impl Graph {
    /// One line per commit: its id and its parents'. A parent without its own line is a cut
    /// history, which would give a partial set, so it is refused.
    pub fn parse(rev_list_parents: &str) -> Result<Graph, String> {
        let mut index = HashMap::new();
        let mut ids = Vec::new();
        let read = |word: &str| commit_id(word).ok_or_else(|| "not a commit id".to_string());
        for line in rev_list_parents.lines() {
            let id = read(line.split(' ').next().unwrap_or(""))?;
            if index.insert(id, ids.len() as u32).is_some() {
                return Err("a commit is listed twice".into());
            }
            ids.push(id);
        }
        let mut parents = Vec::with_capacity(ids.len());
        for line in rev_list_parents.lines() {
            let of = line
                .split(' ')
                .skip(1)
                .map(|w| {
                    index
                        .get(&read(w)?)
                        .copied()
                        .ok_or_else(|| "a parent is not listed".to_string())
                })
                .collect::<Result<Vec<u32>, String>>()?;
            parents.push(of);
        }
        Ok(Graph {
            index,
            ids,
            parents,
        })
    }

    /// `of` and all its ancestors; `None` when the repository does not have it.
    pub fn history(&self, of: &str) -> Option<HashSet<CommitId>> {
        let seen = self.walk(of)?;
        Some(
            seen.iter()
                .zip(&self.ids)
                .filter_map(|(&seen, &id)| seen.then_some(id))
                .collect(),
        )
    }

    /// Whether each of `wanted` is `of` or an ancestor of it; `None` as [`Graph::history`]. For
    /// many releases of one repository: no set of the whole history is built.
    pub fn contained(&self, of: &str, wanted: &[CommitId]) -> Option<Vec<bool>> {
        let seen = self.walk(of)?;
        Some(
            wanted
                .iter()
                .map(|w| self.index.get(w).is_some_and(|&i| seen[i as usize]))
                .collect(),
        )
    }

    fn walk(&self, of: &str) -> Option<Vec<bool>> {
        let start = *self.index.get(&commit_id(of)?)?;
        let mut seen = vec![false; self.ids.len()];
        seen[start as usize] = true;
        let mut todo = vec![start];
        while let Some(at) = todo.pop() {
            for &p in &self.parents[at as usize] {
                if !std::mem::replace(&mut seen[p as usize], true) {
                    todo.push(p);
                }
            }
        }
        Some(seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up commit id: the number as 40 hex digits.
    fn h(n: u32) -> String {
        format!("{n:040x}")
    }

    /// Lines from `(commit, parents)`.
    fn graph(rows: &[(u32, &[u32])]) -> String {
        rows.iter()
            .map(|(c, ps)| {
                let mut line = h(*c);
                for p in *ps {
                    line = format!("{line} {}", h(*p));
                }
                line + "\n"
            })
            .collect()
    }

    fn set(ns: &[u32]) -> Option<HashSet<CommitId>> {
        Some(ns.iter().map(|&n| commit_id(&h(n)).unwrap()).collect())
    }

    #[test]
    fn walks_a_line_a_merge_and_two_roots() {
        let line = Graph::parse(&graph(&[(3, &[2]), (2, &[1]), (1, &[])])).unwrap();
        assert_eq!(line.history(&h(3)), set(&[1, 2, 3]));
        assert_eq!(line.history(&h(1)), set(&[1]), "the commit is part of it");
        assert_eq!(line.history(&h(9)), None);
        let merge = Graph::parse(&graph(&[(4, &[2, 3]), (3, &[1]), (2, &[1]), (1, &[])])).unwrap();
        assert_eq!(merge.history(&h(4)), set(&[1, 2, 3, 4]));
        assert_eq!(merge.history(&h(2)), set(&[1, 2]), "a sibling is not");
        let roots = Graph::parse(&graph(&[(3, &[1, 2]), (2, &[]), (1, &[])])).unwrap();
        assert_eq!(roots.history(&h(3)), set(&[1, 2, 3]));
    }

    #[test]
    fn refuses_cut_history_and_broken_lines() {
        assert!(Graph::parse(&graph(&[(2, &[1])])).is_err());
        for broken in [
            "abc\n".to_string(),
            format!("{} \n", h(1)),
            format!("{}  {}\n{}\n", h(2), h(1), h(1)),
            format!("{}z\n", h(1)),
            "\n".to_string(),
            format!("{}\n{}\n", h(1), h(1)),
        ] {
            assert!(Graph::parse(&broken).is_err(), "{broken:?}");
        }
        assert_eq!(Graph::parse("").unwrap().history(&h(1)), None);
        let upper = h(0xabc).to_uppercase();
        let g = Graph::parse(&format!("{upper}\n")).unwrap();
        assert_eq!(g.history(&h(0xabc)), set(&[0xabc]));
        assert_eq!(commit_id(""), None);
        assert_eq!(commit_id(&h(1)[..39]), None);
    }

    #[test]
    fn a_chain_of_200_000_is_walked_without_recursion() {
        let lines: String = (1..=MAX_COMMITS as u32)
            .rev()
            .map(|n| {
                if n == 1 {
                    format!("{}\n", h(1))
                } else {
                    format!("{} {}\n", h(n), h(n - 1))
                }
            })
            .collect();
        let g = Graph::parse(&lines).unwrap();
        assert_eq!(
            g.history(&h(MAX_COMMITS as u32)).unwrap().len(),
            MAX_COMMITS
        );
    }
}
