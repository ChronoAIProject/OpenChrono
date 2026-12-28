//! Formal verification of acyclic crate dependency graphs and internal/external allowlists.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

pub open spec fn is_strict_topological_rank(
    num_nodes: int,
    edges: Seq<(usize, usize)>,
    rank: Seq<usize>,
) -> bool {
    rank.len() == num_nodes
        && (forall|u: int| 0 <= u < num_nodes ==> (#[trigger] rank[u] as int) < num_nodes)
        && (forall|e: int|
            0 <= e < edges.len() ==> {
                let pair = #[trigger] edges[e];
                (pair.0 as int) < num_nodes
                    && (pair.1 as int) < num_nodes
                    && (rank[pair.0 as int] as int) < (rank[pair.1 as int] as int)
            })
}

/// Any path of length >= 1 edge in a graph with a strict topological ranking
/// strictly increases in rank and therefore can never form a cycle.
pub proof fn lemma_strict_rank_implies_no_cycle(
    num_nodes: int,
    edges: Seq<(usize, usize)>,
    rank: Seq<usize>,
    path: Seq<usize>,
)
    requires
        is_strict_topological_rank(num_nodes, edges, rank),
        path.len() >= 2,
        forall|i: int|
            0 <= i < path.len() - 1 ==> edges.contains((#[trigger] path[i], path[i + 1])),
    ensures
        (path[0] as int) < num_nodes,
        (path[path.len() - 1] as int) < num_nodes,
        (rank[path[0] as int] as int) < (rank[path[path.len() - 1] as int] as int),
        path[0] != path[path.len() - 1],
    decreases path.len(),
{
    let last_step = path.len() - 2;
    assert(edges.contains((path[last_step], path[last_step + 1])));
    let idx = choose|e: int| 0 <= e < edges.len() && edges[e] == (path[last_step], path[last_step + 1]);
    assert(edges[idx] == (path[last_step], path[last_step + 1]));
    if path.len() > 2 {
        let prefix = path.drop_last();
        assert forall|i: int| 0 <= i < prefix.len() - 1 implies edges.contains((#[trigger] prefix[i], prefix[i + 1])) by {
            assert(prefix[i] == path[i]);
            assert(prefix[i + 1] == path[i + 1]);
        }
        lemma_strict_rank_implies_no_cycle(num_nodes, edges, rank, prefix);
        assert(prefix[0] == path[0]);
        assert(prefix[prefix.len() - 1] == path[last_step]);
    }
}

pub fn check_topological_rank(
    num_nodes: usize,
    edges: &[(usize, usize)],
    rank: &[usize],
) -> (ok: bool)
    ensures
        ok == is_strict_topological_rank(num_nodes as int, edges@, rank@),
{
    if rank.len() != num_nodes {
        return false;
    }
    let mut u: usize = 0;
    while u < num_nodes
        invariant
            0 <= u <= num_nodes,
            rank.len() == num_nodes,
            forall|j: int| 0 <= j < u ==> (#[trigger] rank@[j] as int) < (num_nodes as int),
        decreases num_nodes - u,
    {
        if rank[u] >= num_nodes {
            return false;
        }
        u = u + 1;
    }
    let mut e: usize = 0;
    while e < edges.len()
        invariant
            0 <= e <= edges.len(),
            rank.len() == num_nodes,
            forall|j: int| 0 <= j < num_nodes ==> (#[trigger] rank@[j] as int) < (num_nodes as int),
            forall|k: int|
                0 <= k < e ==> {
                    let pair = #[trigger] edges@[k];
                    (pair.0 as int) < (num_nodes as int)
                        && (pair.1 as int) < (num_nodes as int)
                        && (rank@[pair.0 as int] as int) < (rank@[pair.1 as int] as int)
                },
        decreases edges.len() - e,
    {
        let pair = edges[e];
        if pair.0 >= num_nodes || pair.1 >= num_nodes {
            return false;
        }
        if rank[pair.0] >= rank[pair.1] {
            return false;
        }
        e = e + 1;
    }
    true
}

/// Compute a strict topological ranking where every edge `(u, v)` has `rank[u] < rank[v]`,
/// or return `None` when the graph contains a cycle or out-of-range node index.
pub fn compute_topological_rank(
    num_nodes: usize,
    edges: &[(usize, usize)],
) -> (result: Option<Vec<usize>>)
    ensures
        match result {
            Some(rank) => is_strict_topological_rank(num_nodes as int, edges@, rank@),
            None => true,
        },
{
    let mut e_idx: usize = 0;
    while e_idx < edges.len()
        invariant
            0 <= e_idx <= edges.len(),
        decreases edges.len() - e_idx,
    {
        let p = edges[e_idx];
        if p.0 >= num_nodes || p.1 >= num_nodes || p.0 == p.1 {
            return None;
        }
        e_idx = e_idx + 1;
    }

    let mut placed: Vec<bool> = Vec::new();
    let mut rank: Vec<usize> = Vec::new();
    let mut init_i: usize = 0;
    while init_i < num_nodes
        invariant
            0 <= init_i <= num_nodes,
            placed.len() == init_i,
            rank.len() == init_i,
        decreases num_nodes - init_i,
    {
        placed.push(false);
        rank.push(0);
        init_i = init_i + 1;
    }

    // Place sources first (nodes whose incoming edges `pred -> u` are all already placed?
    // Wait: for `u -> v` to have `rank[u] < rank[v]`, `u` must get a SMALLER rank than `v`,
    // so at step `0..num_nodes` we pick an unplaced node `u` that has NO unplaced predecessor `pred` with `pred -> u`!).
    let mut step: usize = 0;
    while step < num_nodes
        invariant
            0 <= step <= num_nodes,
            placed.len() == num_nodes,
            rank.len() == num_nodes,
        decreases num_nodes - step,
    {
        let mut found: Option<usize> = None;
        let mut cand: usize = 0;
        while cand < num_nodes && found.is_none()
            invariant
                0 <= cand <= num_nodes,
                placed.len() == num_nodes,
                match found {
                    Some(idx) => idx < num_nodes,
                    None => true,
                },
            decreases num_nodes - cand,
        {
            if !placed[cand] {
                let mut ready = true;
                let mut k: usize = 0;
                while k < edges.len()
                    invariant
                        0 <= k <= edges.len(),
                        placed.len() == num_nodes,
                    decreases edges.len() - k,
                {
                    let edge = edges[k];
                    if edge.1 == cand && (edge.0 >= num_nodes || !placed[edge.0]) {
                        ready = false;
                    }
                    k = k + 1;
                }
                if ready {
                    found = Some(cand);
                }
            }
            cand = cand + 1;
        }
        match found {
            Some(chosen) => {
                placed.set(chosen, true);
                rank.set(chosen, step);
            }
            None => {
                return None;
            }
        }
        step = step + 1;
    }

    if check_topological_rank(num_nodes, edges, rank.as_slice()) {
        Some(rank)
    } else {
        None
    }
}

pub open spec fn all_edges_allowed_spec(checks: Seq<bool>) -> bool {
    forall|i: int| 0 <= i < checks.len() ==> checks[i] == true
}

pub open spec fn external_edge_allowed_spec(pair: (bool, bool)) -> bool {
    pair.0 && !pair.1
}

pub open spec fn all_external_edges_allowed_spec(checks: Seq<(bool, bool)>) -> bool {
    forall|i: int| 0 <= i < checks.len() ==> external_edge_allowed_spec(#[trigger] checks[i])
}

/// Accept a workspace dependency graph iff it is non-empty, its configured internal
/// dependency graph has a strict topological ranking (therefore acyclic), every observed
/// internal dependency edge is allowed, and every observed external dependency edge is
/// permitted by its crate allowlist and not blocked by its crate denylist.
pub fn evaluate_dependency_graph(
    num_nodes: usize,
    allowed_prod_edges: &[(usize, usize)],
    rank: &[usize],
    internal_edge_checks: &[bool],
    external_edge_checks: &[(bool, bool)],
) -> (accepted: bool)
    ensures
        accepted
            == (num_nodes > 0
                && is_strict_topological_rank(num_nodes as int, allowed_prod_edges@, rank@)
                && all_edges_allowed_spec(internal_edge_checks@)
                && all_external_edges_allowed_spec(external_edge_checks@)),
{
    if num_nodes == 0 {
        return false;
    }
    if !check_topological_rank(num_nodes, allowed_prod_edges, rank) {
        return false;
    }
    let mut i: usize = 0;
    while i < internal_edge_checks.len()
        invariant
            0 <= i <= internal_edge_checks.len(),
            forall|j: int| 0 <= j < i ==> internal_edge_checks@[j] == true,
        decreases internal_edge_checks.len() - i,
    {
        if !internal_edge_checks[i] {
            return false;
        }
        i = i + 1;
    }
    let mut k: usize = 0;
    while k < external_edge_checks.len()
        invariant
            0 <= k <= external_edge_checks.len(),
            forall|j: int| 0 <= j < k ==> external_edge_allowed_spec(#[trigger] external_edge_checks@[j]),
        decreases external_edge_checks.len() - k,
    {
        let item = external_edge_checks[k];
        if !(item.0 && !item.1) {
            return false;
        }
        k = k + 1;
    }
    true
}

} // verus!
