//! Directed, per-port lineage traversal shared by native and browser clients.
//! Inputs are dense port numbers local to a single graph snapshot.
use std::collections::VecDeque;

/// One byte per input edge in the original rendering order. Upstream and
/// downstream walks have independent visited sets so joins do not pull in
/// siblings. A port is visited at its shortest distance from the anchor.
pub(crate) fn trace_mask(
    edges: &[[usize; 2]],
    ports: usize,
    anchor: usize,
    hops: usize,
) -> Vec<u8> {
    let mut mask = vec![0; edges.len()];
    for direction in [0, 1] {
        // One linked list per port, indexed by edge. Keep parallel edges
        // distinct without allocating a collection for each endpoint.
        let mut first = vec![None; ports];
        let next: Vec<_> = edges
            .iter()
            .enumerate()
            .map(|(index, edge)| first[edge[direction]].replace(index))
            .collect();
        let mut seen = vec![false; ports];
        seen[anchor] = true;
        let mut queue = VecDeque::from([(anchor, 0)]);
        while let Some((from, depth)) = queue.pop_front() {
            if depth >= hops {
                break;
            }
            let mut current = first[from];
            while let Some(index) = current {
                mask[index] = 1;
                let to = edges[index][1 - direction];
                if !seen[to] {
                    seen[to] = true;
                    queue.push_back((to, depth + 1));
                }
                current = next[index];
            }
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_edges_cycles_and_independent_walks() {
        let edges = [[0, 1], [0, 1], [1, 2], [2, 1], [3, 2], [0, 4], [4, 5]];
        assert_eq!(trace_mask(&edges, 6, 0, 0), [0; 7]);
        assert_eq!(trace_mask(&edges, 6, 0, 1), [1, 1, 0, 0, 0, 1, 0]);
        assert_eq!(trace_mask(&edges, 6, 0, 2), [1, 1, 1, 0, 0, 1, 1]);
        assert_eq!(trace_mask(&edges, 6, 0, usize::MAX), [1, 1, 1, 1, 0, 1, 1]);
        assert_eq!(trace_mask(&edges, 6, 2, usize::MAX), [1, 1, 1, 1, 1, 0, 0]);
    }
}
