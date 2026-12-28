//! Formal verification of non-empty gate selection, unlisted-file rejection,
//! syntax-tree decision classification, and `verus-boundary` reason admission.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

/// A gate passes iff it checked at least one item, found zero unlisted files,
/// and recorded zero violations.
pub fn decide_gate_coverage(
    items_checked: usize,
    unlisted_files_found: usize,
    violations_found: usize,
) -> (passed: bool)
    ensures
        passed == (items_checked > 0 && unlisted_files_found == 0 && violations_found == 0),
        items_checked == 0 ==> !passed,
        unlisted_files_found > 0 ==> !passed,
{
    items_checked > 0 && unlisted_files_found == 0 && violations_found == 0
}

/// A `// verus-boundary <sha256> <reason>` function may contain branches, loops,
/// `&&`, `||` or deciding combinators only when its reason explains what the
/// mechanical step does and names the proven function that makes the decision.
pub fn decide_boundary_function(
    control_flow_count: usize,
    reason_explains_flow: bool,
    reason_names_proven_fn: bool,
) -> (accepted: bool)
    ensures
        accepted
            == (control_flow_count == 0
                || (reason_explains_flow && reason_names_proven_fn)),
{
    control_flow_count == 0 || (reason_explains_flow && reason_names_proven_fn)
}

pub open spec fn is_lower_hex_byte_spec(b: u8) -> bool {
    (48u8 <= b && b <= 57u8) || (97u8 <= b && b <= 102u8)
}

pub open spec fn valid_hex64_bytes_spec(s: Seq<u8>) -> bool {
    s.len() == 64 && (forall|i: int| 0 <= i < s.len() ==> is_lower_hex_byte_spec(#[trigger] s[i]))
}

pub fn is_hex64_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_hex64_bytes_spec(bytes@),
{
    if bytes.len() != 64 {
        return false;
    }
    let mut i: usize = 0;
    while i < 64
        invariant
            0 <= i <= 64,
            bytes.len() == 64,
            forall|j: int| 0 <= j < i ==> is_lower_hex_byte_spec(#[trigger] bytes@[j]),
        decreases 64 - i,
    {
        let b = bytes[i];
        let ok_b = (48u8 <= b && b <= 57u8) || (97u8 <= b && b <= 102u8);
        if !ok_b {
            proof {
                assert(!is_lower_hex_byte_spec(bytes@[i as int]));
            }
            return false;
        }
        i = i + 1;
    }
    true
}

pub fn is_hex64_digest(digest: &str) -> (ok: bool)
    ensures
        ok == valid_hex64_bytes_spec(vstd::utf8::encode_utf8(digest@)),
{
    is_hex64_bytes(digest.as_bytes())
}

pub open spec fn deciding_ast_kind_spec(kind: Seq<char>) -> bool {
    kind == "if_expression"@
        || kind == "match_expression"@
        || kind == "loop_expression"@
        || kind == "while_expression"@
        || kind == "for_expression"@
}

pub fn is_deciding_ast_node_kind(kind: &str) -> (deciding: bool)
    ensures
        deciding == deciding_ast_kind_spec(kind@),
{
    kind == "if_expression"
        || kind == "match_expression"
        || kind == "loop_expression"
        || kind == "while_expression"
        || kind == "for_expression"
}

pub open spec fn deciding_binary_op_spec(op: Seq<char>) -> bool {
    op == "&&"@ || op == "||"@
}

pub fn is_deciding_binary_op(op: &str) -> (deciding: bool)
    ensures
        deciding == deciding_binary_op_spec(op@),
{
    op == "&&" || op == "||"
}

pub open spec fn deciding_macro_spec(name: Seq<char>) -> bool {
    name == "matches"@ || name == "select"@
}

pub fn is_deciding_macro_name(name: &str) -> (deciding: bool)
    ensures
        deciding == deciding_macro_spec(name@),
{
    name == "matches" || name == "select"
}

pub open spec fn deciding_combinator_spec(name: Seq<char>) -> bool {
    name == "then"@
        || name == "then_some"@
        || name == "filter"@
        || name == "filter_map"@
        || name == "and"@
        || name == "and_then"@
        || name == "or"@
        || name == "or_else"@
        || name == "unwrap_or"@
        || name == "unwrap_or_else"@
        || name == "unwrap_or_default"@
        || name == "map_or"@
        || name == "map_or_else"@
        || name == "ok_or_else"@
        || name == "fold"@
        || name == "try_fold"@
        || name == "find"@
        || name == "find_map"@
        || name == "any"@
        || name == "all"@
        || name == "partition"@
        || name == "take_while"@
        || name == "skip_while"@
}

pub fn is_deciding_combinator(name: &str) -> (deciding: bool)
    ensures
        deciding == deciding_combinator_spec(name@),
{
    name == "then"
        || name == "then_some"
        || name == "filter"
        || name == "filter_map"
        || name == "and"
        || name == "and_then"
        || name == "or"
        || name == "or_else"
        || name == "unwrap_or"
        || name == "unwrap_or_else"
        || name == "unwrap_or_default"
        || name == "map_or"
        || name == "map_or_else"
        || name == "ok_or_else"
        || name == "fold"
        || name == "try_fold"
        || name == "find"
        || name == "find_map"
        || name == "any"
        || name == "all"
        || name == "partition"
        || name == "take_while"
        || name == "skip_while"
}

} // verus!
