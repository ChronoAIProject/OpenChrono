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

/// `boundary-flow` passes iff it scanned at least one workspace Rust file,
/// checked at least one `// verus-boundary` function, found zero unlisted
/// files containing `// verus-boundary`, and recorded zero violations.
pub fn decide_boundary_flow_coverage(
    workspace_files_scanned: usize,
    items_checked: usize,
    unlisted_files_found: usize,
    violations_found: usize,
) -> (passed: bool)
    ensures
        passed
            == (workspace_files_scanned > 0
                && items_checked > 0
                && unlisted_files_found == 0
                && violations_found == 0),
        workspace_files_scanned == 0 ==> !passed,
        items_checked == 0 ==> !passed,
        unlisted_files_found > 0 ==> !passed,
{
    workspace_files_scanned > 0
        && items_checked > 0
        && unlisted_files_found == 0
        && violations_found == 0
}

/// A `// verus-boundary <sha256> <reason>` function is accepted iff:
/// 1. `<reason>` never names a known Verus-proved function that its body does not call
///    (`!names_uncalled_proven_fn`), and
/// 2. Either the body contains zero deciding constructs AND does not return `bool`
///    (`control_flow_count == 0 && !returns_bool`), or `<reason>` explains the step
///    (`reason_explains_flow`) and either names a Verus-proved decision function that
///    the body actually calls (`names_called_proven_fn`) or explicitly declares
///    `mechanical:` (`is_declared_mechanical`, surfacing the function in
///    `mechanical_only_functions` for review).
pub fn decide_boundary_function(
    control_flow_count: usize,
    returns_bool: bool,
    reason_explains_flow: bool,
    names_called_proven_fn: bool,
    names_uncalled_proven_fn: bool,
    is_declared_mechanical: bool,
) -> (accepted: bool)
    ensures
        accepted
            == (!names_uncalled_proven_fn
                && ((control_flow_count == 0 && !returns_bool)
                    || (reason_explains_flow
                        && (names_called_proven_fn || is_declared_mechanical)))),
        names_uncalled_proven_fn ==> !accepted,
        (returns_bool && !names_called_proven_fn && !is_declared_mechanical) ==> !accepted,
{
    !names_uncalled_proven_fn
        && ((control_flow_count == 0 && !returns_bool)
            || (reason_explains_flow && (names_called_proven_fn || is_declared_mechanical)))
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

/// Classifies whether a `tree-sitter` syntax node kind is a control-flow construct
/// inside a `// verus-boundary` function body.
pub fn is_deciding_ast_node_kind(kind: &str) -> (deciding: bool)
    ensures
        deciding
            == (kind@ == "if_expression"@
                || kind@ == "match_expression"@
                || kind@ == "loop_expression"@
                || kind@ == "while_expression"@
                || kind@ == "for_expression"@),
{
    kind == "if_expression"
        || kind == "match_expression"
        || kind == "loop_expression"
        || kind == "while_expression"
        || kind == "for_expression"
}

/// Classifies whether a binary or compound-assignment operator token inside a
/// `// verus-boundary` function body encodes a boolean combination or comparison decision.
pub fn is_deciding_binary_op(op: &str) -> (deciding: bool)
    ensures
        deciding
            == (op@ == "&&"@
                || op@ == "||"@
                || op@ == "&"@
                || op@ == "|"@
                || op@ == "^"@
                || op@ == "&="@
                || op@ == "|="@
                || op@ == "^="@
                || op@ == "=="@
                || op@ == "!="@
                || op@ == "<"@
                || op@ == "<="@
                || op@ == ">"@
                || op@ == ">="@),
{
    op == "&&"
        || op == "||"
        || op == "&"
        || op == "|"
        || op == "^"
        || op == "&="
        || op == "|="
        || op == "^="
        || op == "=="
        || op == "!="
        || op == "<"
        || op == "<="
        || op == ">"
        || op == ">="
}

/// Classifies whether a macro invocation name inside a `// verus-boundary`
/// function body encodes a pattern-match or branch-selection decision.
pub fn is_deciding_macro_name(name: &str) -> (deciding: bool)
    ensures
        deciding == (name@ == "matches"@ || name@ == "select"@),
{
    name == "matches" || name == "select"
}

/// Classifies whether a non-string, non-comment token inside a `macro_invocation`
/// `token_tree` (e.g. `vec![if b > a { ... }]`) hides control flow or comparisons.
pub fn is_deciding_macro_token(tok: &str) -> (deciding: bool)
    ensures
        deciding
            == (tok@ == "if"@
                || tok@ == "match"@
                || tok@ == "loop"@
                || tok@ == "while"@
                || tok@ == "for"@
                || tok@ == "&&"@
                || tok@ == "||"@
                || tok@ == "=="@
                || tok@ == "!="@
                || tok@ == "<="@
                || tok@ == ">="@),
{
    tok == "if"
        || tok == "match"
        || tok == "loop"
        || tok == "while"
        || tok == "for"
        || tok == "&&"
        || tok == "||"
        || tok == "=="
        || tok == "!="
        || tok == "<="
        || tok == ">="
}

/// Classifies whether a method or path-call callee name (`x.foo(...)`, `x.foo::<T>(...)`,
/// `Type::foo(...)`) inside a `// verus-boundary` function body encodes a filtering,
/// boolean-predicate, fallback or clamping decision.
pub fn is_deciding_combinator(method_name: &str) -> (deciding: bool)
    ensures
        deciding
            == (method_name@ == "filter"@
                || method_name@ == "filter_map"@
                || method_name@ == "find"@
                || method_name@ == "find_map"@
                || method_name@ == "any"@
                || method_name@ == "all"@
                || method_name@ == "position"@
                || method_name@ == "rposition"@
                || method_name@ == "take_while"@
                || method_name@ == "skip_while"@
                || method_name@ == "and"@
                || method_name@ == "or"@
                || method_name@ == "xor"@
                || method_name@ == "and_then"@
                || method_name@ == "or_else"@
                || method_name@ == "unwrap_or"@
                || method_name@ == "unwrap_or_else"@
                || method_name@ == "unwrap_or_default"@
                || method_name@ == "map_or"@
                || method_name@ == "map_or_else"@
                || method_name@ == "ok_or"@
                || method_name@ == "ok_or_else"@
                || method_name@ == "then"@
                || method_name@ == "then_some"@
                || method_name@ == "is_some_and"@
                || method_name@ == "is_none_or"@
                || method_name@ == "is_ok_and"@
                || method_name@ == "is_err_and"@
                || method_name@ == "clamp"@
                || method_name@ == "min"@
                || method_name@ == "max"@
                || method_name@ == "checked_sub"@
                || method_name@ == "saturating_sub"@
                || method_name@ == "retain"@
                || method_name@ == "retain_mut"@
                || method_name@ == "partition"@
                || method_name@ == "extract_if"@
                || method_name@ == "take_if"@
                || method_name@ == "pop_if"@
                || method_name@ == "pop_front_if"@
                || method_name@ == "pop_back_if"@
                || method_name@ == "next_if"@
                || method_name@ == "rfind"@
                || method_name@ == "partition_point"@
                || method_name@ == "map_while"@
                || method_name@ == "min_by"@
                || method_name@ == "min_by_key"@
                || method_name@ == "max_by"@
                || method_name@ == "max_by_key"@
                || method_name@ == "dedup_by"@
                || method_name@ == "dedup_by_key"@
                || method_name@ == "binary_search_by"@
                || method_name@ == "binary_search_by_key"@),
{
    method_name == "filter"
        || method_name == "filter_map"
        || method_name == "find"
        || method_name == "find_map"
        || method_name == "any"
        || method_name == "all"
        || method_name == "position"
        || method_name == "rposition"
        || method_name == "take_while"
        || method_name == "skip_while"
        || method_name == "and"
        || method_name == "or"
        || method_name == "xor"
        || method_name == "and_then"
        || method_name == "or_else"
        || method_name == "unwrap_or"
        || method_name == "unwrap_or_else"
        || method_name == "unwrap_or_default"
        || method_name == "map_or"
        || method_name == "map_or_else"
        || method_name == "ok_or"
        || method_name == "ok_or_else"
        || method_name == "then"
        || method_name == "then_some"
        || method_name == "is_some_and"
        || method_name == "is_none_or"
        || method_name == "is_ok_and"
        || method_name == "is_err_and"
        || method_name == "clamp"
        || method_name == "min"
        || method_name == "max"
        || method_name == "checked_sub"
        || method_name == "saturating_sub"
        || method_name == "retain"
        || method_name == "retain_mut"
        || method_name == "partition"
        || method_name == "extract_if"
        || method_name == "take_if"
        || method_name == "pop_if"
        || method_name == "pop_front_if"
        || method_name == "pop_back_if"
        || method_name == "next_if"
        || method_name == "rfind"
        || method_name == "partition_point"
        || method_name == "map_while"
        || method_name == "min_by"
        || method_name == "min_by_key"
        || method_name == "max_by"
        || method_name == "max_by_key"
        || method_name == "dedup_by"
        || method_name == "dedup_by_key"
        || method_name == "binary_search_by"
        || method_name == "binary_search_by_key"
}

/// Classifies whether a method call without arguments (`x.foo()`) can decide: only these three
/// select or fall back without a predicate; `msg.partition()` or `cursor.position()` is a getter.
pub fn is_deciding_without_arguments(method_name: &str) -> (deciding: bool)
    ensures
        deciding
            == (method_name@ == "min"@
                || method_name@ == "max"@
                || method_name@ == "unwrap_or_default"@),
{
    method_name == "min" || method_name == "max" || method_name == "unwrap_or_default"
}

/// Classifies whether a function or method call (`receiver.<method>(cb)` or lowercase
/// helper `helper(cb)`) can invoke a direct function-item callback argument, as opposed
/// to tuple-struct / enum-variant constructors (`Some(cb)`, `Ok(cb)`) or value wrappers
/// (`Box::new(cb)`, `From::from(cb)`, `drop(cb)`, `forget(cb)`).
pub fn is_callback_carrier_call(
    is_method: bool,
    starts_with_lower: bool,
    callee_name: &str,
) -> (invoking: bool)
    ensures
        invoking
            == (is_method
                || (starts_with_lower
                    && callee_name@ != "new"@
                    && callee_name@ != "from"@
                    && callee_name@ != "drop"@
                    && callee_name@ != "forget"@)),
{
    is_method
        || (starts_with_lower
            && callee_name != "new"
            && callee_name != "from"
            && callee_name != "drop"
            && callee_name != "forget")
}

} // verus!
