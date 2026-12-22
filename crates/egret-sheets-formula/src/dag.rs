//! Dependency graph of calculated columns: cycles and layers.
//!
//! Everything here is iterative. A formula chain or cycle of thousands of columns must neither overflow the stack
//! nor loop: the graph is user input.

/// The outcome of [`analyze`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    /// `cycle[i]` is the id of the cycle column `i` sits in, `None` when it sits in none.
    pub cycle: Vec<Option<usize>>,
    /// Members of each cycle, in column order.
    pub cycles: Vec<Vec<usize>>,
    /// Layer of each column: 0 when it reads no other calculated column (and for cycle members), otherwise one
    /// more than the highest layer it reads. Layer `k` is computed on top of layers `< k`.
    pub layer: Vec<usize>,
}

/// `deps[i]` lists the columns `i` reads (indices into `deps`; duplicates and self-references allowed).
pub fn analyze(deps: &[Vec<usize>]) -> Analysis {
    let n = deps.len();
    let (cycle, cycles) = cycles(deps);
    let layer = layers(deps, &cycle);
    debug_assert_eq!(cycle.len(), n);
    Analysis {
        cycle,
        cycles,
        layer,
    }
}

/// Iterative Tarjan: strongly connected components with more than one member, or a self-loop.
fn cycles(deps: &[Vec<usize>]) -> (Vec<Option<usize>>, Vec<Vec<usize>>) {
    let n = deps.len();
    const UNSEEN: usize = usize::MAX;
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next_index = 0usize;
    let mut cycle: Vec<Option<usize>> = vec![None; n];
    let mut cycles: Vec<Vec<usize>> = Vec::new();

    for root in 0..n {
        if index[root] != UNSEEN {
            continue;
        }
        // (node, next edge to look at)
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        index[root] = next_index;
        low[root] = next_index;
        next_index += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&(v, edge)) = work.last() {
            if edge < deps[v].len() {
                work.last_mut().expect("non-empty").1 += 1;
                let w = deps[v][edge];
                if w >= n {
                    continue;
                }
                if index[w] == UNSEEN {
                    index[w] = next_index;
                    low[w] = next_index;
                    next_index += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                work.pop();
                if let Some(&(parent, _)) = work.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut members = Vec::new();
                    loop {
                        let w = stack.pop().expect("component on stack");
                        on_stack[w] = false;
                        members.push(w);
                        if w == v {
                            break;
                        }
                    }
                    let is_cycle = members.len() > 1 || deps[v].contains(&v);
                    if is_cycle {
                        members.sort_unstable();
                        let id = cycles.len();
                        for &m in &members {
                            cycle[m] = Some(id);
                        }
                        cycles.push(members);
                    }
                }
            }
        }
    }
    (cycle, cycles)
}

/// Longest-path layering over the columns outside cycles (Kahn). A read of a cycle member counts as a read of
/// layer 0, and what a cycle member itself reads is ignored.
fn layers(deps: &[Vec<usize>], cycle: &[Option<usize>]) -> Vec<usize> {
    let n = deps.len();
    let mut layer = vec![0usize; n];
    let mut waiting = vec![0usize; n];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        if cycle[i].is_some() {
            continue;
        }
        for &d in &deps[i] {
            if d >= n {
                continue;
            }
            if cycle[d].is_some() {
                layer[i] = layer[i].max(1);
            } else {
                waiting[i] += 1;
                readers[d].push(i);
            }
        }
    }
    let mut ready: Vec<usize> = (0..n)
        .filter(|&i| cycle[i].is_none() && waiting[i] == 0)
        .collect();
    while let Some(d) = ready.pop() {
        for &r in &readers[d] {
            layer[r] = layer[r].max(layer[d] + 1);
            waiting[r] -= 1;
            if waiting[r] == 0 {
                ready.push(r);
            }
        }
    }
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_reading_a_deep_and_a_shallow_one_sits_above_the_deep_one() {
        // c3 reads c2 (layer 2) and c0 (layer 0): the longest path wins whatever order they are released in.
        let a = analyze(&[vec![], vec![], vec![1], vec![2, 0]]);
        assert_eq!(a.layer, vec![0, 0, 1, 2]);
        let a = analyze(&[vec![], vec![], vec![1], vec![0, 2]]);
        assert_eq!(a.layer, vec![0, 0, 1, 2]);
    }

    #[test]
    fn chain_gets_increasing_layers() {
        let a = analyze(&[vec![], vec![0], vec![1], vec![0, 2]]);
        assert_eq!(a.layer, vec![0, 1, 2, 3]);
        assert!(a.cycles.is_empty());
    }

    #[test]
    fn two_cycle_and_self_loop() {
        let a = analyze(&[vec![1], vec![0], vec![2], vec![]]);
        assert_eq!(a.cycles, vec![vec![0, 1], vec![2]]);
        assert_eq!(a.cycle, vec![Some(0), Some(0), Some(1), None]);
    }

    #[test]
    fn a_reader_of_a_cycle_sits_above_it() {
        let a = analyze(&[vec![1], vec![0], vec![0]]);
        assert_eq!(a.layer[2], 1);
    }

    #[test]
    fn duplicate_edges_do_not_stall_layering() {
        let a = analyze(&[vec![], vec![0, 0, 0]]);
        assert_eq!(a.layer, vec![0, 1]);
    }

    #[test]
    fn out_of_range_edges_are_ignored() {
        let a = analyze(&[vec![7], vec![0]]);
        assert_eq!(a.layer, vec![0, 1]);
    }

    #[test]
    fn deep_chain_and_deep_cycle_do_not_overflow() {
        let n = 200_000;
        let chain: Vec<Vec<usize>> = (0..n)
            .map(|i| if i == 0 { vec![] } else { vec![i - 1] })
            .collect();
        assert_eq!(analyze(&chain).layer[n - 1], n - 1);
        let ring: Vec<Vec<usize>> = (0..n).map(|i| vec![(i + 1) % n]).collect();
        assert_eq!(analyze(&ring).cycles[0].len(), n);
    }
}
