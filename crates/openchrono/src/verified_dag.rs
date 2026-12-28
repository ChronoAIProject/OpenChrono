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

pub open spec fn count_placed_spec(placed: Seq<bool>, n: int) -> int
    decreases if n > 0 { n } else { 0 },
{
    if n <= 0 {
        0
    } else {
        count_placed_spec(placed, n - 1) + (if placed[n - 1] { 1int } else { 0int })
    }
}

proof fn lemma_count_placed_props(placed: Seq<bool>, n: int)
    requires
        0 <= n <= placed.len(),
    ensures
        0 <= count_placed_spec(placed, n) <= n,
        count_placed_spec(placed, n) == n <==> (forall|i: int| 0 <= i < n ==> placed[i]),
        count_placed_spec(placed, n) < n ==> (exists|i: int| 0 <= i < n && !placed[i]),
    decreases n,
{
    if n > 0 {
        lemma_count_placed_props(placed, n - 1);
        if count_placed_spec(placed, n) == n {
            assert forall|i: int| 0 <= i < n implies placed[i] by {
                if i < n - 1 {
                    assert(count_placed_spec(placed, n - 1) == n - 1);
                }
            }
        }
        if count_placed_spec(placed, n) < n {
            if !placed[n - 1] {
                assert(0 <= n - 1 < n && !placed[n - 1]);
            } else {
                assert(count_placed_spec(placed, n - 1) < n - 1);
                let w = choose|i: int| 0 <= i < n - 1 && !placed[i];
                assert(0 <= w < n && !placed[w]);
            }
        }
    }
}

proof fn lemma_count_placed_set_true(placed: Seq<bool>, idx: int, n: int)
    requires
        0 <= idx < n,
        n <= placed.len(),
        !placed[idx],
    ensures
        count_placed_spec(placed.update(idx, true), n) == count_placed_spec(placed, n) + 1,
    decreases n,
{
    if idx == n - 1 {
        lemma_count_placed_unchanged_prefix(placed, placed.update(idx, true), n - 1);
    } else {
        lemma_count_placed_set_true(placed, idx, n - 1);
    }
}

proof fn lemma_count_placed_unchanged_prefix(a: Seq<bool>, b: Seq<bool>, n: int)
    requires
        0 <= n <= a.len(),
        n <= b.len(),
        forall|i: int| 0 <= i < n ==> a[i] == b[i],
    ensures
        count_placed_spec(a, n) == count_placed_spec(b, n),
    decreases n,
{
    if n > 0 {
        lemma_count_placed_unchanged_prefix(a, b, n - 1);
    }
}

proof fn lemma_unplaced_rank_lower_bound(
    num_nodes: int,
    edges: Seq<(usize, usize)>,
    placed: Seq<bool>,
    r: Seq<usize>,
    bound: nat,
)
    requires
        placed.len() == num_nodes,
        is_strict_topological_rank(num_nodes, edges, r),
        forall|v: int|
            0 <= v < num_nodes && !placed[v] ==> (exists|k: int|
                0 <= k < edges.len()
                    && ((#[trigger] edges[k]).1 as int) == v
                    && !placed[edges[k].0 as int]),
    ensures
        forall|v: int| 0 <= v < num_nodes && !(#[trigger] placed[v]) ==> (r[v] as int) >= (bound as int),
    decreases bound,
{
    if bound > 0 {
        lemma_unplaced_rank_lower_bound(num_nodes, edges, placed, r, (bound - 1) as nat);
        assert forall|v: int| 0 <= v < num_nodes && !(#[trigger] placed[v]) implies (r[v] as int) >= (bound as int) by {
            let k = choose|k: int|
                0 <= k < edges.len()
                    && ((#[trigger] edges[k]).1 as int) == v
                    && !placed[edges[k].0 as int];
            let pair = edges[k];
            let u = pair.0 as int;
            assert(0 <= u < num_nodes);
            assert(!placed[u]);
            assert((r[u] as int) >= (bound as int) - 1);
            assert((r[u] as int) < (r[v] as int));
        }
    }
}

/// Compute a strict topological ranking where every edge `(u, v)` has `rank[u] < rank[v]`,
/// returning `None` if and only if no strict topological ranking exists (the graph has a cycle
/// or an out-of-range / self-loop node index).
pub fn compute_topological_rank(
    num_nodes: usize,
    edges: &[(usize, usize)],
) -> (result: Option<Vec<usize>>)
    ensures
        match result {
            Some(rank) => is_strict_topological_rank(num_nodes as int, edges@, rank@),
            None => !exists|r: Seq<usize>|
                #[trigger] is_strict_topological_rank(num_nodes as int, edges@, r),
        },
{
    let mut e_idx: usize = 0;
    while e_idx < edges.len()
        invariant
            0 <= e_idx <= edges.len(),
            forall|k: int|
                0 <= k < e_idx ==> {
                    let pair = #[trigger] edges@[k];
                    (pair.0 as int) < (num_nodes as int)
                        && (pair.1 as int) < (num_nodes as int)
                        && pair.0 != pair.1
                },
        decreases edges.len() - e_idx,
    {
        let p = edges[e_idx];
        if p.0 >= num_nodes || p.1 >= num_nodes || p.0 == p.1 {
            proof {
                assert forall|r: Seq<usize>|
                    !(#[trigger] is_strict_topological_rank(num_nodes as int, edges@, r)) by
                {
                    if is_strict_topological_rank(num_nodes as int, edges@, r) {
                        let pair = edges@[e_idx as int];
                        assert((pair.0 as int) < (num_nodes as int));
                        assert((pair.1 as int) < (num_nodes as int));
                        assert((r[pair.0 as int] as int) < (r[pair.1 as int] as int));
                    }
                }
            }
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
            forall|j: int| 0 <= j < init_i ==> !placed@[j],
        decreases num_nodes - init_i,
    {
        placed.push(false);
        rank.push(0);
        init_i = init_i + 1;
    }
    proof {
        lemma_count_placed_init_false(placed@, num_nodes as int);
    }

    // Place nodes whose predecessors are already placed in ascending rank order 0..num_nodes.
    let mut step: usize = 0;
    while step < num_nodes
        invariant
            0 <= step <= num_nodes,
            placed.len() == num_nodes,
            rank.len() == num_nodes,
            count_placed_spec(placed@, num_nodes as int) == (step as int),
            forall|k: int|
                0 <= k < edges@.len() ==> {
                    let pair = #[trigger] edges@[k];
                    (pair.0 as int) < (num_nodes as int)
                        && (pair.1 as int) < (num_nodes as int)
                        && pair.0 != pair.1
                },
            forall|u: int|
                0 <= u < (num_nodes as int) && placed@[u] ==> (#[trigger] rank@[u] as int) < (step as int),
            forall|k: int|
                0 <= k < edges@.len() && placed@[(#[trigger] edges@[k]).1 as int] ==> {
                    let pair = edges@[k];
                    placed@[pair.0 as int]
                        && (rank@[pair.0 as int] as int) < (rank@[pair.1 as int] as int)
                },
        decreases num_nodes - step,
    {
        let mut found: Option<usize> = None;
        let mut cand: usize = 0;
        while cand < num_nodes && found.is_none()
            invariant
                0 <= cand <= num_nodes,
                placed.len() == num_nodes,
                forall|k: int|
                    0 <= k < edges@.len() ==> {
                        let pair = #[trigger] edges@[k];
                        (pair.0 as int) < (num_nodes as int)
                            && (pair.1 as int) < (num_nodes as int)
                            && pair.0 != pair.1
                    },
                match found {
                    Some(idx) => {
                        (idx as int) < (num_nodes as int)
                            && !placed@[idx as int]
                            && (forall|k: int|
                                0 <= k < edges@.len() && ((#[trigger] edges@[k]).1 as int) == (idx as int)
                                    ==> placed@[edges@[k].0 as int])
                    }
                    None => {
                        forall|v: int|
                            0 <= v < (cand as int) && !placed@[v] ==> (exists|k: int|
                                0 <= k < edges@.len()
                                    && ((#[trigger] edges@[k]).1 as int) == v
                                    && !placed@[edges@[k].0 as int])
                    }
                },
            decreases num_nodes - cand,
        {
            if !placed[cand] {
                let mut ready = true;
                let mut k: usize = 0;
                while k < edges.len()
                    invariant
                        0 <= k <= edges.len(),
                        cand < num_nodes,
                        placed.len() == num_nodes,
                        forall|m: int|
                            0 <= m < edges@.len() ==> {
                                let pair = #[trigger] edges@[m];
                                (pair.0 as int) < (num_nodes as int)
                                    && (pair.1 as int) < (num_nodes as int)
                            },
                        ready
                            == (forall|m: int|
                                0 <= m < k && ((#[trigger] edges@[m]).1 as int) == (cand as int)
                                    ==> placed@[edges@[m].0 as int]),
                    decreases edges.len() - k,
                {
                    let edge = edges[k];
                    if edge.1 == cand && !placed[edge.0] {
                        ready = false;
                    }
                    k = k + 1;
                }
                if ready {
                    found = Some(cand);
                } else {
                    proof {
                        assert(!(forall|m: int|
                            0 <= m < edges@.len() && ((#[trigger] edges@[m]).1 as int) == (cand as int)
                                ==> placed@[edges@[m].0 as int]));
                        let w = choose|m: int|
                            0 <= m < edges@.len()
                                && ((#[trigger] edges@[m]).1 as int) == (cand as int)
                                && !placed@[edges@[m].0 as int];
                        assert(0 <= w < edges@.len() && (edges@[w].1 as int) == (cand as int) && !placed@[edges@[w].0 as int]);
                    }
                }
            }
            cand = cand + 1;
        }
        match found {
            Some(chosen) => {
                let ghost old_placed = placed@;
                let ghost old_rank = rank@;
                placed.set(chosen, true);
                rank.set(chosen, step);
                proof {
                    lemma_count_placed_set_true(old_placed, chosen as int, num_nodes as int);
                    assert forall|k: int|
                        0 <= k < edges@.len() && placed@[(#[trigger] edges@[k]).1 as int] implies {
                            let pair = edges@[k];
                            placed@[pair.0 as int]
                                && (rank@[pair.0 as int] as int) < (rank@[pair.1 as int] as int)
                        } by
                    {
                        let pair = edges@[k];
                        if (pair.1 as int) == (chosen as int) {
                            assert(old_placed[pair.0 as int]);
                            assert((pair.0 as int) != (chosen as int));
                            assert((old_rank[pair.0 as int] as int) < (step as int));
                            assert(rank@[pair.0 as int] == old_rank[pair.0 as int]);
                            assert(rank@[pair.1 as int] == step);
                        } else {
                            assert(old_placed[pair.1 as int]);
                            assert(old_placed[pair.0 as int]);
                            assert((pair.0 as int) != (chosen as int));
                        }
                    }
                }
            }
            None => {
                proof {
                    assert(cand == num_nodes);
                    lemma_count_placed_props(placed@, num_nodes as int);
                    let u0 = choose|i: int| 0 <= i < (num_nodes as int) && !placed@[i];
                    assert forall|r: Seq<usize>|
                        !(#[trigger] is_strict_topological_rank(num_nodes as int, edges@, r)) by
                    {
                        if is_strict_topological_rank(num_nodes as int, edges@, r) {
                            lemma_unplaced_rank_lower_bound(
                                num_nodes as int,
                                edges@,
                                placed@,
                                r,
                                num_nodes as nat,
                            );
                            assert((r[u0] as int) >= (num_nodes as int));
                            assert((r[u0] as int) < (num_nodes as int));
                        }
                    }
                }
                return None;
            }
        }
        step = step + 1;
    }

    proof {
        lemma_count_placed_props(placed@, num_nodes as int);
        assert forall|u: int| 0 <= u < (num_nodes as int) implies (#[trigger] rank@[u] as int) < (num_nodes as int) by {
            assert(placed@[u]);
        }
        assert forall|e: int| 0 <= e < edges@.len() implies {
            let pair = #[trigger] edges@[e];
            (pair.0 as int) < (num_nodes as int)
                && (pair.1 as int) < (num_nodes as int)
                && (rank@[pair.0 as int] as int) < (rank@[pair.1 as int] as int)
        } by {
            let pair = edges@[e];
            assert(placed@[pair.1 as int]);
        }
    }
    Some(rank)
}

proof fn lemma_count_placed_init_false(placed: Seq<bool>, n: int)
    requires
        0 <= n <= placed.len(),
        forall|i: int| 0 <= i < n ==> !placed[i],
    ensures
        count_placed_spec(placed, n) == 0,
    decreases n,
{
    if n > 0 {
        lemma_count_placed_init_false(placed, n - 1);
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
