//! Syntax-tree analysis of Rust and Verus source files via `tree-sitter-verus`.

use crate::verified_selection::{
    decide_boundary_function, is_callback_carrier_call, is_deciding_ast_node_kind,
    is_deciding_binary_op, is_deciding_combinator, is_deciding_macro_name, is_deciding_macro_token,
    is_deciding_without_arguments, is_hex64_digest,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use tree_sitter::{Node, Parser, Tree};

#[derive(Debug, Clone)]
pub struct ControlFlowHit {
    pub line: usize,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionSpan {
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
}

#[derive(Debug, Clone)]
pub struct BoundaryFunctionReport {
    pub fn_name: String,
    pub marker_line: usize,
    pub reason: String,
    pub returns_bool: bool,
    pub control_flow: Vec<ControlFlowHit>,
    pub uncalled_proven_fns: Vec<String>,
    pub reason_defect: Option<String>,
    pub mechanical_only: bool,
    pub accepted: bool,
}

// verus-boundary 57a2a051a01986398c12e30fc7276966cb2f038720b0ab3c79e3d005ed01a85a mechanical: parses Rust/Verus source text with tree-sitter-verus (refusing unparseable `verus!` blocks with file and line instead of dropping proved functions, or falling back to tree-sitter-rust 0.24.2 when no `verus!` block is present) and scans for the first syntax-error line.
pub fn parse_verus_source(source: &str, label: &str) -> Result<Tree, String> {
    let mut parser = Parser::new();
    let rust_lang = tree_sitter_rust::LANGUAGE;
    parser
        .set_language(&rust_lang.into())
        .map_err(|e| format!("Failed to load tree-sitter-rust grammar: {e}"))?;
    let rust_tree = parser
        .parse(source, None)
        .ok_or_else(|| format!("Failed to parse Rust source: {label}"))?;

    let verus_lang = tree_sitter_verus::LANGUAGE;
    parser
        .set_language(&verus_lang.into())
        .map_err(|e| format!("Failed to load tree-sitter-verus grammar: {e}"))?;
    let (verus_source, has_verus_macro) = blank_verus_macro_prefixes(source, rust_tree.root_node());
    let verus_tree = parser
        .parse(verus_source, None)
        .ok_or_else(|| format!("Failed to parse Rust source: {label}"))?;
    if !verus_tree.root_node().has_error() {
        return Ok(verus_tree);
    }
    // The Rust grammar does not look inside `verus!`, so its tree has no proved function.
    let (failed_tree, language) = if rust_tree.root_node().has_error() {
        (rust_tree, "Rust")
    } else if has_verus_macro {
        (verus_tree, "Verus")
    } else {
        return Ok(rust_tree);
    };

    let mut err_line = 1usize;
    let mut stack = vec![failed_tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            err_line = n.start_position().row + 1;
            break;
        }
        let mut c = n.walk();
        let kids: Vec<Node<'_>> = n.children(&mut c).collect();
        for k in kids.into_iter().rev() {
            if k.has_error() {
                stack.push(k);
            }
        }
    }
    Err(format!(
        "Syntax error in {language} source: {label}:{err_line}"
    ))
}

// verus-boundary ff0f8e64d75d4abcba4742a8747aaa3416b9afd6f2f309acabcfb54075da87d6 mechanical: scans children of a `declaration_with_attrs` syntax-tree node to extract its inner `function_item`.
fn unwrap_function_item(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() == "function_item" {
        return Some(node);
    }
    if node.kind() == "declaration_with_attrs" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "function_item" {
                return Some(child);
            }
        }
    }
    None
}

// verus-boundary e398b3ac819190c63ba1190e4d98dee8d211f8806b3ba40a1671a324fb14be99 mechanical: writes text of the same width over everything outside `verus!` that the pinned grammar misreads (attributes without `verus_spec`, names that are Verus keywords, `unsafe` on foreign mod blocks, and the path in front of `verus!`), so that the grammar reads each `verus!` block at its original position.
fn blank_verus_macro_prefixes(source: &str, root: Node<'_>) -> (Vec<u8>, bool) {
    let mut bytes = source.as_bytes().to_vec();
    let mut has_verus_macro = false;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let text = &source[node.byte_range()];
        match node.kind() {
            // The grammar reads some lists of attributes wrongly. The walkers only need `verus_spec`.
            "attribute_item" => {
                if !text.contains("verus_spec") {
                    for b in &mut bytes[node.byte_range()] {
                        if *b != b'\n' {
                            *b = b' ';
                        }
                    }
                }
                continue;
            }
            // A name can be a word that the grammar reads as a keyword, such as `open`.
            // No keyword starts with `z`. The walkers read names from `source`.
            "identifier"
            | "type_identifier"
            | "field_identifier"
            | "shorthand_field_identifier"
                if text.len() > 1 && text.is_ascii() && !text.starts_with("r#") =>
            {
                bytes[node.start_byte()] = b'z';
            }
            "unsafe"
                if node
                    .parent()
                    .is_some_and(|p| p.kind() == "foreign_mod_item") =>
            {
                bytes[node.byte_range()].fill(b' ');
            }
            "macro_invocation" => {
                let name = node
                    .child_by_field_name("macro")
                    .filter(|m| source[m.byte_range()].rsplit("::").next() == Some("verus"));
                if let Some(name) = name {
                    has_verus_macro = true;
                    blank_new_verus_words(source, node, &mut bytes);
                    bytes[name.start_byte()..name.end_byte() - "verus".len()].fill(b' ');
                    continue;
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    (bytes, has_verus_macro)
}

// verus-boundary d512e773b8f87285dd0f90467d9c644c063c685ae459a36661f0302dbd009f8a mechanical: scans the tokens of a `verus!` block and writes text of the same width over words that the pinned grammar does not know.
fn blank_new_verus_words(source: &str, root: Node<'_>, bytes: &mut [u8]) {
    let text = |n: Node<'_>| &source[n.byte_range()];
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.child_count() == 0 {
            let known = match (text(node), node.next_sibling().map(text)) {
                ("uninterp", Some("spec")) => "        ",
                ("broadcast", Some("use")) => "         ",
                ("axiom", Some("fn")) => "proof",
                _ => continue,
            };
            bytes[node.byte_range()].copy_from_slice(known.as_bytes());
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
}

// verus-boundary 0259f158333ac354e8fd3ada1efb494f3e9d57309a36ce60ef468be2643d4d3f mechanical: walks syntax-tree nodes and `verus!` blocks to collect executable functions carrying Verus `ensures` clauses and detect `verus-boundary` comments.
pub fn collect_proven_functions_and_boundary_presence(
    source: &str,
    root: Node<'_>,
    proven_out: &mut BTreeSet<String>,
) -> bool {
    let mut has_boundary = false;
    let mut stack = vec![(root, Vec::<String>::new())];
    while let Some((node, pending_attrs)) = stack.pop() {
        if node.kind() == "line_comment" {
            if let Ok(text) = node.utf8_text(source.as_bytes()) {
                if text
                    .trim_start_matches('/')
                    .trim_start()
                    .starts_with("verus-boundary")
                {
                    has_boundary = true;
                }
            }
        }
        if node.kind() == "function_item" {
            let mut is_ghost_mode = false;
            let mut has_ensures = false;
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "function_modifiers" || child.kind() == "function_mode" {
                    if let Ok(m) = child.utf8_text(source.as_bytes()) {
                        if m.contains("spec") || m.contains("proof") {
                            is_ghost_mode = true;
                        }
                    }
                } else if child.kind() == "ensures_clause" {
                    has_ensures = true;
                } else if child.kind() == "fn_qualifier" {
                    let mut qcursor = child.walk();
                    for qchild in child.children(&mut qcursor) {
                        if qchild.kind() == "ensures_clause" {
                            has_ensures = true;
                        }
                    }
                }
            }
            let has_verus_spec_attr = pending_attrs.iter().any(|a| a.contains("verus_spec"));
            if !is_ghost_mode && (has_ensures || has_verus_spec_attr) {
                if let Some(name_node) = node.child_by_field_name("name") {
                    if let Ok(name) = name_node.utf8_text(source.as_bytes()) {
                        proven_out.insert(name.to_owned());
                    }
                }
            }
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        let mut acc_attrs: Vec<String> = Vec::new();
        let mut paired: Vec<(Node<'_>, Vec<String>)> = Vec::with_capacity(children.len());
        for child in children {
            let kind = child.kind();
            if kind == "attribute_item" {
                if let Ok(txt) = child.utf8_text(source.as_bytes()) {
                    acc_attrs.push(txt.to_owned());
                }
                paired.push((child, Vec::new()));
            } else if kind == "line_comment" || kind == "block_comment" || kind == "doc_comment" {
                paired.push((child, Vec::new()));
            } else {
                let attrs = std::mem::take(&mut acc_attrs);
                paired.push((child, attrs));
            }
        }
        for item in paired.into_iter().rev() {
            if item.0.kind() != "macro_definition" {
                stack.push(item);
            }
        }
    }
    has_boundary
}

// verus-boundary d11902fc4e95758ec1f0f125399b91118a09bee270bd1cd3587441fdd7515a91 mechanical: scans a `<Type>` or `<Type as Trait>` receiver slice and strips reference `&`, lifetime `'a`, and `mut`/`dyn` modifiers.
fn strip_angle_qualified_type_wrappers(raw_ty: &str) -> String {
    let mut cleaned = String::with_capacity(raw_ty.len());
    let chars: Vec<char> = raw_ty.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' {
            i += 1;
            continue;
        }
        if chars[i] == '\'' {
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            continue;
        }
        cleaned.push(chars[i]);
        i += 1;
    }
    let mut words_filtered = Vec::new();
    for tok in cleaned.split_whitespace() {
        if tok != "mut" && tok != "dyn" {
            words_filtered.push(tok);
        }
    }
    words_filtered.join(" ")
}

// verus-boundary 494551d7cad9d211cfceb12dc91d32da39da479a8416d36facae2e0a4631bea3 mechanical: normalizes a path expression into one or two candidate `::`-separated identifier paths, preserving both `Type::f` and `Trait::f` for leading `<Type as Trait>::f` calls while removing whitespace and generic turbofish `<...>` arguments.
fn normalize_callee_paths(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('<') {
        let mut depth = 0usize;
        let mut close_byte: Option<usize> = None;
        let mut top_as_range: Option<(usize, usize)> = None;
        for (b_idx, ch) in trimmed.char_indices() {
            if ch == '<' {
                depth += 1;
                continue;
            }
            if ch == '>' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close_byte = Some(b_idx);
                    break;
                }
                continue;
            }
            if depth == 1
                && top_as_range.is_none()
                && ch.is_whitespace()
                && let Some(after_ws) = trimmed.get(b_idx..)
            {
                let ws_len = after_ws.len() - after_ws.trim_start().len();
                let after_kw_pos = b_idx + ws_len;
                if trimmed[after_kw_pos..].starts_with("as")
                    && trimmed[after_kw_pos + 2..]
                        .chars()
                        .next()
                        .is_some_and(char::is_whitespace)
                {
                    top_as_range = Some((b_idx, after_kw_pos + 2));
                }
            }
        }
        if let Some(close_idx) = close_byte {
            let norm_tail = normalize_callee_path(&trimmed[close_idx + 1..]);
            let join_head_tail = |head: &str| -> String {
                let mut joined = if head.is_empty() {
                    norm_tail.clone()
                } else if norm_tail.is_empty() {
                    head.to_owned()
                } else if norm_tail.starts_with("::") {
                    format!("{head}{norm_tail}")
                } else {
                    format!("{head}::{norm_tail}")
                };
                while joined.contains("::::") {
                    joined = joined.replace("::::", "::");
                }
                joined.trim_end_matches("::").to_owned()
            };
            let ty_end = top_as_range.map_or(close_idx, |(s, _)| s);
            let raw_ty = strip_angle_qualified_type_wrappers(&trimmed[1..ty_end]);
            let mut out = Vec::new();
            for head in normalize_callee_paths(&raw_ty) {
                let cand = join_head_tail(&head);
                if !cand.is_empty() && !out.contains(&cand) {
                    out.push(cand);
                }
            }
            if let Some((_, trait_start)) = top_as_range {
                let raw_trait =
                    strip_angle_qualified_type_wrappers(&trimmed[trait_start..close_idx]);
                let norm_trait = normalize_callee_path(&raw_trait);
                if !norm_trait.is_empty() {
                    let trait_cand = join_head_tail(&norm_trait);
                    if !trait_cand.is_empty() && !out.contains(&trait_cand) {
                        out.push(trait_cand);
                    }
                }
            }
            if out.is_empty() {
                let fallback = join_head_tail("");
                if !fallback.is_empty() {
                    out.push(fallback);
                }
            }
            return out;
        }
    }
    let mut out = String::with_capacity(raw.len());
    let mut angle_depth = 0usize;
    for ch in raw.chars() {
        if ch == '<' {
            angle_depth += 1;
            continue;
        }
        if ch == '>' {
            angle_depth = angle_depth.saturating_sub(1);
            continue;
        }
        if angle_depth == 0 && !ch.is_whitespace() {
            out.push(ch);
        }
    }
    while out.contains("::::") {
        out = out.replace("::::", "::");
    }
    let single = out.trim_end_matches("::").to_owned();
    if single.is_empty() {
        Vec::new()
    } else {
        vec![single]
    }
}

// verus-boundary 133737325441e18b3dd322b83129f0bed8989248c95232913a16aa97218be5cb mechanical: normalizes a raw callee path and returns the primary `::`-separated path from `normalize_callee_paths`.
fn normalize_callee_path(raw: &str) -> String {
    normalize_callee_paths(raw)
        .into_iter()
        .next()
        .unwrap_or_default()
}

// verus-boundary a4269939a69440b288376cfe61698ae5026213dce2af0e5b08b3f7f9f88def13 mechanical: unwraps `generic_function` syntax-tree nodes to extract the terminal callee identifier, normalized candidate paths, line number, and method-call flag.
fn extract_callee_identifier<'a>(
    source: &'a str,
    mut func: Node<'_>,
) -> Option<(&'a str, Vec<String>, usize, bool)> {
    let full_raw = func.utf8_text(source.as_bytes()).ok();
    while func.kind() == "generic_function" {
        func = func.child_by_field_name("function")?;
    }
    match func.kind() {
        "field_expression" => {
            let field = func.child_by_field_name("field")?;
            let txt = field.utf8_text(source.as_bytes()).ok()?;
            Some((txt, Vec::new(), field.start_position().row + 1, true))
        }
        "scoped_identifier" => {
            let name = func.child_by_field_name("name")?;
            let txt = name.utf8_text(source.as_bytes()).ok()?;
            let paths = full_raw.map(normalize_callee_paths).unwrap_or_default();
            Some((txt, paths, name.start_position().row + 1, false))
        }
        "identifier" => {
            let txt = func.utf8_text(source.as_bytes()).ok()?;
            Some((
                txt,
                vec![txt.to_owned()],
                func.start_position().row + 1,
                false,
            ))
        }
        _ => None,
    }
}

// verus-boundary 558cb33c5080181dc1bdb68d5411ac7194f13ebc44695304a0b42ba23b9c934d Walks non-literal `token_tree` nodes inside a macro invocation and classifies hidden branching tokens, `let ... else`, deciding macros (`matches!`, `select!`), and deciding combinator calls (excluding zero-argument getters via verified_selection::is_deciding_without_arguments) via verified_selection::is_deciding_macro_token, verified_selection::is_deciding_macro_name, and verified_selection::is_deciding_combinator.
fn scan_macro_token_tree(source: &str, token_tree: Node<'_>, hits: &mut Vec<ControlFlowHit>) {
    let mut stack = vec![token_tree];
    while let Some(tree_node) = stack.pop() {
        let mut cursor = tree_node.walk();
        let children: Vec<Node<'_>> = tree_node.children(&mut cursor).collect();
        let mut saw_let = false;
        let mut idx = 0usize;
        while idx < children.len() {
            let child = children[idx];
            let k = child.kind();
            if k == "string_literal"
                || k == "raw_string_literal"
                || k == "char_literal"
                || k == "byte_literal"
                || k == "byte_string_literal"
                || k == "raw_byte_string_literal"
                || k == "line_comment"
                || k == "block_comment"
            {
                idx += 1;
                continue;
            }
            if child.child_count() > 0 {
                stack.push(child);
                idx += 1;
                continue;
            }
            if let Ok(tok) = child.utf8_text(source.as_bytes()) {
                let line = child.start_position().row + 1;
                if tok == "let" {
                    saw_let = true;
                } else if tok == ";" {
                    saw_let = false;
                } else if tok == "else" && saw_let {
                    hits.push(ControlFlowHit {
                        line,
                        label: "macro token 'let-else'".to_owned(),
                    });
                    saw_let = false;
                }
                if is_deciding_macro_token(tok) {
                    hits.push(ControlFlowHit {
                        line,
                        label: format!("macro token '{tok}'"),
                    });
                } else if is_deciding_macro_name(tok) {
                    let next_is_bang = children
                        .get(idx + 1)
                        .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                        == Some("!");
                    if next_is_bang {
                        hits.push(ControlFlowHit {
                            line,
                            label: format!("{tok}!"),
                        });
                    }
                } else if is_deciding_combinator(tok) {
                    let next_is_call = match children.get(idx + 1) {
                        Some(next) if next.kind() == "token_tree" => next
                            .utf8_text(source.as_bytes())
                            .ok()
                            .is_some_and(|s| s.starts_with('(')),
                        Some(next) => {
                            next.utf8_text(source.as_bytes()).ok() == Some("::")
                                && children
                                    .get(idx + 2)
                                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                                    == Some("<")
                        }
                        None => false,
                    };
                    let prev_is_dot =
                        idx > 0 && children[idx - 1].utf8_text(source.as_bytes()).ok() == Some(".");
                    let is_getter_call = prev_is_dot
                        && !is_deciding_without_arguments(tok)
                        && children
                            .get(idx + 1)
                            .is_some_and(|n| n.kind() == "token_tree" && n.child_count() == 2);
                    if next_is_call && !is_getter_call {
                        let label = if prev_is_dot {
                            format!(".{tok}()")
                        } else {
                            format!("{tok}()")
                        };
                        hits.push(ControlFlowHit { line, label });
                    }
                }
            }
            idx += 1;
        }
    }
}

#[derive(Default)]
struct BodyCalls {
    short_names: BTreeSet<String>,
    method_names: BTreeSet<String>,
    unqualified_names: BTreeSet<String>,
    qualified_paths: BTreeSet<String>,
}

// verus-boundary 5e92e26cf1721cb8e4dfcfa978991ca918dd5c9455d1d8425de4a1b2609019c8 mechanical: walks a pattern syntax-tree node (skipping struct/enum type paths and non-shorthand field labels) to record bound local variable identifiers and their `[active_from, active_until)` byte scope.
fn collect_pattern_identifiers(
    source: &str,
    pat: Node<'_>,
    active_from: usize,
    active_until: usize,
    is_let_or_param: bool,
    out: &mut BTreeMap<String, Vec<(usize, usize)>>,
) {
    if active_from >= active_until {
        return;
    }
    let mut stack = vec![pat];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if kind == "scoped_identifier" || kind == "scoped_type_identifier" {
            continue;
        }
        if kind == "field_pattern" {
            if let Some(sub_pat) = node.child_by_field_name("pattern") {
                stack.push(sub_pat);
            } else {
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    stack.push(ch);
                }
            }
            continue;
        }
        if kind == "tuple_struct_pattern" || kind == "struct_pattern" {
            let ty_id = node.child_by_field_name("type").map(|n| n.id());
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if Some(ch.id()) != ty_id {
                    stack.push(ch);
                }
            }
            continue;
        }
        if kind == "identifier" || kind == "shorthand_field_identifier" {
            if let Ok(txt) = node.utf8_text(source.as_bytes()) {
                let trimmed = txt.trim();
                let looks_like_binding = is_let_or_param
                    || trimmed
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_lowercase() || c == '_');
                if !trimmed.is_empty()
                    && trimmed != "_"
                    && trimmed != "self"
                    && trimmed != "mut"
                    && trimmed != "ref"
                    && looks_like_binding
                {
                    out.entry(trimmed.to_owned())
                        .or_default()
                        .push((active_from, active_until));
                }
            }
            continue;
        }
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            stack.push(ch);
        }
    }
}

// verus-boundary 7b1ce92aa6caa82946da7ad4699e4fd96d7af0e8415a2b56e9c4f194473923fd mechanical: scans a function's parameter list and outer body (excluding nested `fn` items) to collect all `let`, `if let`/`while let`, `for`, `match`-arm, closure-parameter, and function-parameter value bindings with their `[active_from, active_until)` byte ranges.
fn collect_local_value_bindings(
    source: &str,
    params_opt: Option<Node<'_>>,
    body: Node<'_>,
) -> BTreeMap<String, Vec<(usize, usize)>> {
    let mut bindings = BTreeMap::new();
    let body_end = body.end_byte();
    if let Some(params) = params_opt {
        let mut pc = params.walk();
        for child in params.children(&mut pc) {
            if child.kind() == "parameter" {
                if let Some(pat) = child.child_by_field_name("pattern") {
                    collect_pattern_identifiers(source, pat, 0, body_end, true, &mut bindings);
                }
            }
        }
    }
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if node != body && (kind == "function_item" || kind == "macro_definition") {
            continue;
        }
        if kind == "let_declaration" {
            if let Some(pat) = node.child_by_field_name("pattern") {
                let is_simple_let = !matches!(pat.kind(), "tuple_struct_pattern" | "or_pattern");
                let mut enclosing_end = body_end;
                let mut anc_opt = node.parent();
                while let Some(anc) = anc_opt {
                    if anc.kind() == "block" {
                        enclosing_end = anc.end_byte();
                        break;
                    }
                    if anc.id() == body.id() {
                        break;
                    }
                    anc_opt = anc.parent();
                }
                collect_pattern_identifiers(
                    source,
                    pat,
                    node.end_byte(),
                    enclosing_end,
                    is_simple_let,
                    &mut bindings,
                );
            }
        } else if kind == "let_condition" {
            if let Some(pat) = node.child_by_field_name("pattern") {
                let active_from = node
                    .child_by_field_name("value")
                    .map_or(node.end_byte(), |v| v.end_byte());
                let mut active_until = body_end;
                let mut anc_opt = node.parent();
                while let Some(anc) = anc_opt {
                    match anc.kind() {
                        "if_expression" => {
                            active_until = anc
                                .child_by_field_name("consequence")
                                .map_or(anc.end_byte(), |b| b.end_byte());
                            break;
                        }
                        "while_expression" => {
                            active_until = anc
                                .child_by_field_name("body")
                                .map_or(anc.end_byte(), |b| b.end_byte());
                            break;
                        }
                        "match_arm" | "block" | "function_item" => {
                            active_until = anc.end_byte();
                            break;
                        }
                        _ => {
                            if anc.id() == body.id() {
                                break;
                            }
                            anc_opt = anc.parent();
                        }
                    }
                }
                collect_pattern_identifiers(
                    source,
                    pat,
                    active_from,
                    active_until,
                    false,
                    &mut bindings,
                );
            }
        } else if kind == "for_expression" {
            if let (Some(pat), Some(loop_body)) = (
                node.child_by_field_name("pattern"),
                node.child_by_field_name("body"),
            ) {
                collect_pattern_identifiers(
                    source,
                    pat,
                    loop_body.start_byte(),
                    loop_body.end_byte(),
                    false,
                    &mut bindings,
                );
            }
        } else if kind == "match_arm" {
            if let Some(pat) = node.child_by_field_name("pattern") {
                collect_pattern_identifiers(
                    source,
                    pat,
                    pat.end_byte(),
                    node.end_byte(),
                    false,
                    &mut bindings,
                );
            }
        } else if kind == "closure_expression" {
            if let Some(cparams) = node.child_by_field_name("parameters") {
                let active_from = node
                    .child_by_field_name("body")
                    .map_or(cparams.end_byte(), |b| b.start_byte());
                let active_until = node.end_byte();
                let mut cc = cparams.walk();
                for child in cparams.children(&mut cc) {
                    if child.kind() == "parameter" {
                        if let Some(pat) = child.child_by_field_name("pattern") {
                            collect_pattern_identifiers(
                                source,
                                pat,
                                active_from,
                                active_until,
                                true,
                                &mut bindings,
                            );
                        }
                    } else if child.is_named() {
                        collect_pattern_identifiers(
                            source,
                            child,
                            active_from,
                            active_until,
                            true,
                            &mut bindings,
                        );
                    }
                }
            }
        }
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            stack.push(ch);
        }
    }
    bindings
}

// verus-boundary ec7a51fab34cd1d550594599b28ccb2a02a591a7a526c163dd564c8a2c5eb5d0 mechanical: checks whether `name` at `byte_pos` falls within any active `[from_byte, until_byte)` local value binding span.
fn is_locally_bound_at(
    bindings: &BTreeMap<String, Vec<(usize, usize)>>,
    name: &str,
    byte_pos: usize,
) -> bool {
    bindings.get(name).is_some_and(|spans| {
        spans
            .iter()
            .any(|&(from_b, until_b)| byte_pos >= from_b && byte_pos < until_b)
    })
}

// verus-boundary 1b4bfa01880cf640126dfcb89b1d9a104eaf27f1167b74970174bccddd526791 Walks a boundary function body syntax tree to collect direct calls, method calls, and callback arguments (via verified_selection::is_callback_carrier_call, excluding `let`/parameter value bindings, calls inside nested `fn` items, and non-callback value wrappers) and classify branches, `let ... else`, loops, operators, macros and combinators (excluding zero-argument getters via verified_selection::is_deciding_without_arguments) via verified_selection::is_deciding_ast_node_kind, verified_selection::is_deciding_binary_op, verified_selection::is_deciding_macro_name, and verified_selection::is_deciding_combinator.
fn collect_control_flow_and_calls_in_body(
    source: &str,
    params_opt: Option<Node<'_>>,
    body: Node<'_>,
) -> (Vec<ControlFlowHit>, BodyCalls) {
    let local_bindings = collect_local_value_bindings(source, params_opt, body);
    let mut hits = Vec::new();
    let mut calls = BodyCalls::default();
    let mut stack = vec![(body, false)];
    while let Some((node, in_nested_fn)) = stack.pop() {
        let kind = node.kind();
        let line = node.start_position().row + 1;
        let now_in_nested_fn = in_nested_fn || kind == "function_item";

        if is_deciding_ast_node_kind(kind) {
            let label = match kind {
                "if_expression" => "if",
                "match_expression" => "match",
                "loop_expression" => "loop",
                "while_expression" => "while",
                "for_expression" => "for",
                _ => kind,
            };
            hits.push(ControlFlowHit {
                line,
                label: label.to_owned(),
            });
        } else if kind == "let_declaration" {
            let mut has_else = node.child_by_field_name("alternative").is_some();
            if !has_else {
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "else" || ch.kind() == "let_else_block" {
                        has_else = true;
                        break;
                    }
                }
            }
            if has_else {
                hits.push(ControlFlowHit {
                    line,
                    label: "let-else".to_owned(),
                });
            }
        } else if kind == "binary_expression" || kind == "compound_assignment_expr" {
            if let Some(op_node) = node.child_by_field_name("operator") {
                if let Ok(op_txt) = op_node.utf8_text(source.as_bytes()) {
                    if is_deciding_binary_op(op_txt) {
                        hits.push(ControlFlowHit {
                            line: op_node.start_position().row + 1,
                            label: op_txt.to_owned(),
                        });
                    }
                }
            }
        } else if kind == "macro_invocation" {
            if let Some(mac_node) = node.child_by_field_name("macro") {
                if let Ok(mac_txt) = mac_node.utf8_text(source.as_bytes()) {
                    let short = mac_txt.rsplit("::").next().unwrap_or(mac_txt);
                    if is_deciding_macro_name(short) {
                        hits.push(ControlFlowHit {
                            line: mac_node.start_position().row + 1,
                            label: format!("{short}!"),
                        });
                    }
                }
            }
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "token_tree" {
                    scan_macro_token_tree(source, ch, &mut hits);
                }
            }
        } else if kind == "call_expression" {
            if let Some(func) = node.child_by_field_name("function") {
                if let Some((callee_name, callee_paths, callee_line, is_method)) =
                    extract_callee_identifier(source, func)
                {
                    if !now_in_nested_fn {
                        let is_unqualified_direct =
                            !is_method && callee_paths.iter().all(|p| !p.contains("::"));
                        let shadowed_callee = is_unqualified_direct
                            && is_locally_bound_at(&local_bindings, callee_name, func.start_byte());
                        if !shadowed_callee {
                            calls.short_names.insert(callee_name.to_owned());
                            if is_method {
                                calls.method_names.insert(callee_name.to_owned());
                            } else {
                                for path_str in callee_paths {
                                    if path_str.contains("::") {
                                        calls.qualified_paths.insert(path_str);
                                    } else {
                                        calls.unqualified_names.insert(path_str);
                                    }
                                }
                            }
                        }
                        let starts_with_lower = callee_name
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_lowercase() || c == '_');
                        if is_callback_carrier_call(is_method, starts_with_lower, callee_name) {
                            if let Some(args_node) = node.child_by_field_name("arguments") {
                                let mut ac = args_node.walk();
                                for arg in args_node.children(&mut ac) {
                                    if !arg.is_named() {
                                        continue;
                                    }
                                    if let Some((arg_name, arg_paths, _, false)) =
                                        extract_callee_identifier(source, arg)
                                        && !arg_paths.is_empty()
                                    {
                                        if arg_paths.iter().any(|p| p.contains("::")) {
                                            calls.short_names.insert(arg_name.to_owned());
                                            for arg_path in arg_paths {
                                                if arg_path.contains("::") {
                                                    calls.qualified_paths.insert(arg_path);
                                                }
                                            }
                                        } else {
                                            let shadowed_arg = is_locally_bound_at(
                                                &local_bindings,
                                                arg_name,
                                                arg.start_byte(),
                                            );
                                            if !shadowed_arg {
                                                calls.short_names.insert(arg_name.to_owned());
                                                for arg_path in arg_paths {
                                                    calls.unqualified_names.insert(arg_path);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let is_getter_call = is_method
                        && !is_deciding_without_arguments(callee_name)
                        && node
                            .child_by_field_name("arguments")
                            .is_some_and(|a| a.named_child_count() == 0);
                    if is_deciding_combinator(callee_name) && !is_getter_call {
                        let label = if is_method {
                            format!(".{callee_name}()")
                        } else {
                            format!("{callee_name}()")
                        };
                        hits.push(ControlFlowHit {
                            line: callee_line,
                            label,
                        });
                    }
                }
            }
        }

        if kind != "macro_definition" {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                stack.push((child, now_in_nested_fn));
            }
        }
    }
    hits.sort_by_key(|h| h.line);
    (hits, calls)
}

#[derive(Clone, Default)]
struct FileImportContext {
    short_to_paths: BTreeMap<String, BTreeSet<String>>,
    glob_modules: BTreeSet<String>,
    top_level_fns: BTreeSet<String>,
    child_modules: BTreeSet<String>,
    file_module_stem: Option<String>,
    /// The modules around this place in the file, outermost first, without imports of functions.
    module_scopes: Vec<Rc<FileImportContext>>,
}

// verus-boundary 7757e33a5d3f23ce38943387f16a7c09249b61abaf91cfb848480558e836a91a mechanical: expands a `use` tree string (`crate::a::{self as b, c, d as e}`) into normalized `::`-joined import paths and `(local_name, full_path)` bindings.
fn expand_use_tree_str(prefix: &str, tree_txt: &str, ctx: &mut FileImportContext) {
    let trimmed = tree_txt.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(brace_pos) = trimmed.find('{') {
        if let Some(end_brace) = trimmed.rfind('}') {
            let head = trimmed[..brace_pos].trim().trim_end_matches("::");
            let combined_prefix = match (prefix.is_empty(), head.is_empty()) {
                (true, true) => String::new(),
                (true, false) => head.to_owned(),
                (false, true) => prefix.to_owned(),
                (false, false) => format!("{prefix}::{head}"),
            };
            let inner = &trimmed[brace_pos + 1..end_brace];
            let mut depth = 0usize;
            let mut start = 0usize;
            for (i, ch) in inner.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        expand_use_tree_str(&combined_prefix, &inner[start..i], ctx);
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            expand_use_tree_str(&combined_prefix, &inner[start..], ctx);
            return;
        }
    }

    if let Some((orig_part, alias_part)) = trimmed.split_once(" as ") {
        let orig_trimmed = orig_part.trim();
        let full_orig = if prefix.is_empty() {
            orig_trimmed.to_owned()
        } else if orig_trimmed == "self" {
            prefix.to_owned()
        } else {
            format!("{prefix}::{orig_trimmed}")
        };
        let clean_orig = full_orig.replace(' ', "");
        let clean_alias = alias_part.trim();
        if !clean_alias.is_empty() && clean_alias != "_" && !clean_orig.is_empty() {
            ctx.short_to_paths
                .entry(clean_alias.to_owned())
                .or_default()
                .insert(clean_orig);
        }
        return;
    }

    let full = if prefix.is_empty() {
        trimmed.to_owned()
    } else if trimmed == "self" {
        prefix.to_owned()
    } else {
        format!("{prefix}::{trimmed}")
    };
    if let Some(glob_mod) = full.strip_suffix("::*") {
        ctx.glob_modules
            .insert(glob_mod.replace(' ', "").trim_matches(':').to_owned());
        return;
    }
    let clean_full = full.replace(' ', "");
    if let Some(short) = clean_full.rsplit("::").next() {
        if !short.is_empty() {
            ctx.short_to_paths
                .entry(short.to_owned())
                .or_default()
                .insert(clean_full);
        }
    }
}

// verus-boundary df6b3c5fd0f20a2b81fdec9791740e4493ceee9f5a68ee6b0ae455eaf042b408 mechanical: extracts the enclosing file's default module stem from its relative path (`None` for `lib.rs` and `main.rs`).
fn derive_file_module_stem(rel_path: &str) -> Option<String> {
    let norm_rel = rel_path.replace('\\', "/");
    let file_name = norm_rel.rsplit('/').next().unwrap_or(&norm_rel);
    if file_name == "mod.rs" {
        let parts: Vec<&str> = norm_rel.split('/').collect();
        if parts.len() >= 2 {
            return Some(parts[parts.len() - 2].replace('-', "_"));
        }
    } else if let Some(stem) = file_name.strip_suffix(".rs") {
        if stem != "lib" && stem != "main" {
            return Some(stem.replace('-', "_"));
        }
    }
    None
}

// verus-boundary eb0194619d46dc836c57b551f864dccee1813d80ee7819c5935c377c813df0c9 mechanical: scans a Rust `use` declaration and strips `//` line comments and nested `/* ... */` block comments before import-tree splitting.
fn strip_rust_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut idx = 0usize;
    let mut block_depth = 0usize;
    while idx < bytes.len() {
        if block_depth > 0 {
            if idx + 1 < bytes.len() && bytes[idx] == b'/' && bytes[idx + 1] == b'*' {
                block_depth += 1;
                idx += 2;
            } else if idx + 1 < bytes.len() && bytes[idx] == b'*' && bytes[idx + 1] == b'/' {
                block_depth -= 1;
                if block_depth == 0 {
                    out.push(' ');
                }
                idx += 2;
            } else {
                let ch = raw[idx..].chars().next().unwrap_or('\0');
                idx += ch.len_utf8().max(1);
            }
            continue;
        }
        if idx + 1 < bytes.len() && bytes[idx] == b'/' && bytes[idx + 1] == b'/' {
            idx += 2;
            while idx < bytes.len() && bytes[idx] != b'\n' {
                idx += 1;
            }
            out.push(' ');
            continue;
        }
        if idx + 1 < bytes.len() && bytes[idx] == b'/' && bytes[idx + 1] == b'*' {
            block_depth = 1;
            idx += 2;
            continue;
        }
        let ch = raw[idx..].chars().next().unwrap_or('\0');
        out.push(ch);
        idx += ch.len_utf8().max(1);
    }
    out
}

// verus-boundary 52580b2548bcf0c66e40480d01d2468fc9e5304830644c38dad0582bb2f65bc9 mechanical: collects `use` declarations, direct `mod` names, and direct `fn` items belonging strictly to one lexical module scope without leaking imports across nested `mod` items or function bodies.
fn collect_module_import_context(
    module_stem: Option<String>,
    container: Node<'_>,
    source: &str,
) -> FileImportContext {
    let mut ctx = FileImportContext {
        file_module_stem: module_stem,
        ..FileImportContext::default()
    };
    let mut stack = vec![container];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if kind == "use_declaration" {
            if let Ok(raw) = node.utf8_text(source.as_bytes()) {
                let no_comments = strip_rust_comments(raw);
                let mut body = no_comments.trim();
                for (b_i, _) in body.match_indices("use") {
                    let prev_ok = b_i == 0
                        || !body[..b_i]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    let after = &body[b_i + 3..];
                    let next_ok = after
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_whitespace() || c == ':' || c == '{');
                    if prev_ok && next_ok {
                        body = after;
                        break;
                    }
                }
                body = body.trim_end_matches(';').trim();
                expand_use_tree_str("", body, &mut ctx);
            }
            continue;
        }
        if node != container && (kind == "mod_item" || kind == "function_item") {
            if let Some(name_node) = node.child_by_field_name("name")
                && let Ok(raw_name) = name_node.utf8_text(source.as_bytes())
            {
                let clean_name = raw_name.strip_prefix("r#").unwrap_or(raw_name);
                if kind == "function_item" {
                    ctx.top_level_fns.insert(clean_name.to_owned());
                } else {
                    ctx.child_modules.insert(clean_name.replace('-', "_"));
                }
            }
            continue;
        }
        if kind == "macro_invocation" {
            continue;
        }
        if kind != "macro_definition" {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }
    }
    ctx
}

// verus-boundary d85aa9cb4c5dcd6db7904d5415e15f1d06a577384f61a1bcb7ee385b321033e9 mechanical: collects the import context of a module and adds the module to the list of enclosing modules.
fn enter_module(
    outer: &[Rc<FileImportContext>],
    module_stem: Option<String>,
    container: Node<'_>,
    source: &str,
) -> FileImportContext {
    let mut ctx = collect_module_import_context(module_stem, container, source);
    let own = Rc::new(ctx.clone());
    ctx.module_scopes = outer.iter().cloned().chain([own]).collect();
    ctx
}

// verus-boundary 9c14015df9944b1f395f41cce0bafa56f843319890c4a1965da0c724f52f6f62 mechanical: scans and walks the leading `crate::`, `self::` and `super::` of a call path to the module that it names and returns the name with this module when the file shows what the name is there.
fn find_named_scope<'a>(
    path: &'a str,
    ctx: &'a FileImportContext,
) -> Option<(&'a str, &'a FileImportContext)> {
    let mut depth = ctx.module_scopes.len();
    let mut name = path;
    if let Some(rest) = name.strip_prefix("crate::") {
        // Only a crate root file shows what `crate::f` is.
        if ctx.module_scopes.first()?.file_module_stem.is_some() {
            return None;
        }
        depth = 1;
        name = rest;
    }
    loop {
        if let Some(rest) = name.strip_prefix("self::") {
            name = rest;
        } else if let Some(rest) = name.strip_prefix("super::") {
            depth = depth.checked_sub(1)?;
            name = rest;
        } else {
            break;
        }
    }
    let scope = ctx.module_scopes.get(depth.checked_sub(1)?)?;
    let shown = scope.top_level_fns.contains(name) || scope.short_to_paths.contains_key(name);
    (name.len() < path.len() && shown).then_some((name, scope.as_ref()))
}

// verus-boundary 51d4e01147a672b228bc77d5b4e2eaf2618d68d112041e3278141dbcb2246c3c mechanical: collects and maps function-body `use` declarations onto the enclosing module import context without leaking them to sibling items.
fn with_function_body_imports(
    module_ctx: &FileImportContext,
    body_node: Node<'_>,
    source: &str,
) -> FileImportContext {
    let local_ctx = collect_module_import_context(None, body_node, source);
    if local_ctx.short_to_paths.is_empty() && local_ctx.glob_modules.is_empty() {
        return module_ctx.clone();
    }
    let mut merged = module_ctx.clone();
    for (k, v) in local_ctx.short_to_paths {
        merged.short_to_paths.insert(k, v);
    }
    merged.glob_modules.extend(local_ctx.glob_modules);
    merged
}

// verus-boundary 3afcf3c34a0fb2bbc22b6ce8caa8a1884dd27a2a4ab764878dc86760c44fe5b2 mechanical: checks whether a normalized Rust path begins with a crate- or module-anchored prefix (`crate::`, `self::`, `super::`, or `::`).
fn has_rel_crate_prefix(path: &str) -> bool {
    path.starts_with("crate::")
        || path.starts_with("self::")
        || path.starts_with("super::")
        || path.starts_with("::")
}

// verus-boundary 63542326527e21f3c1c9b114e500a324c5b5b36d960aaecbc6b344b6ad70551c mechanical: strips leading `crate::`, `self::`, `super::`, and `::` prefixes from a normalized Rust path.
fn strip_rel_crate_prefixes(mut path: &str) -> &str {
    loop {
        if let Some(rest) = path.strip_prefix("crate::") {
            path = rest;
        } else if let Some(rest) = path.strip_prefix("self::") {
            path = rest;
        } else if let Some(rest) = path.strip_prefix("super::") {
            path = rest;
        } else if let Some(rest) = path.strip_prefix("::") {
            path = rest;
        } else {
            return path;
        }
    }
}

// verus-boundary 753774ee4e747a807935b2ff8ad17b3d11ab5bd41c6bd2059225a02df05a4606 mechanical: checks whether a `::`-joined path ends with `suffix` on a `::` segment boundary.
fn path_ends_with_segments(full_path: &str, suffix: &str) -> bool {
    full_path == suffix
        || (full_path.len() > suffix.len()
            && full_path.ends_with(suffix)
            && full_path[..full_path.len() - suffix.len()].ends_with("::"))
}

// verus-boundary 4572f0484c868c9ba3aea48e411084c809bfdab2b22405281c8be6cece1daab8 mechanical: normalizes and resolves a raw reason or callee path in the current lexical scope by stripping generic turbofish arguments, substituting `Self` inside `impl` blocks, keeping `crate::`/`self::`/`super::` paths and import targets unexpanded across local aliases, and iterating over unanchored `use` aliases/imports.
fn resolve_path_in_scope(
    raw_path: &str,
    self_type: Option<&str>,
    import_ctx: &FileImportContext,
) -> BTreeSet<String> {
    let mut current: BTreeSet<(String, bool)> = BTreeSet::new();
    for mut norm in normalize_callee_paths(raw_path) {
        if let Some(st) = self_type {
            if norm == "Self" {
                norm = st.to_owned();
            } else if let Some(rest) = norm.strip_prefix("Self::") {
                norm = format!("{st}::{rest}");
            }
        }
        let initial_anchored = has_rel_crate_prefix(&norm);
        current.insert((strip_rel_crate_prefixes(&norm).to_owned(), initial_anchored));
    }
    for _ in 0..4 {
        let mut next: BTreeSet<(String, bool)> = BTreeSet::new();
        let mut changed = false;
        for (item, anchored) in &current {
            if *anchored {
                next.insert((item.clone(), true));
                continue;
            }
            if let Some((first_seg, rest)) = item.split_once("::") {
                if let Some(targets) = import_ctx.short_to_paths.get(first_seg) {
                    let self_prefix = format!("{first_seg}::");
                    for target_prefix in targets {
                        let norm_target = normalize_callee_path(target_prefix);
                        let target_anchored = has_rel_crate_prefix(&norm_target);
                        let clean_target = strip_rel_crate_prefixes(&norm_target);
                        if !target_anchored
                            && (clean_target == first_seg || clean_target.starts_with(&self_prefix))
                        {
                            next.insert((item.clone(), true));
                        } else {
                            let joined = normalize_callee_path(&format!("{clean_target}::{rest}"));
                            let stripped = strip_rel_crate_prefixes(&joined).to_owned();
                            let next_pair = (stripped, target_anchored);
                            if next_pair.0 != *item || next_pair.1 != *anchored {
                                changed = true;
                            }
                            next.insert(next_pair);
                        }
                    }
                } else {
                    next.insert((item.clone(), true));
                }
            } else if let Some(targets) = import_ctx.short_to_paths.get(item) {
                for imp in targets {
                    let cleaned = normalize_callee_path(imp);
                    let target_anchored = has_rel_crate_prefix(&cleaned);
                    let stripped = strip_rel_crate_prefixes(&cleaned).to_owned();
                    if !target_anchored && stripped == *item {
                        next.insert((item.clone(), true));
                    } else {
                        let next_pair = (stripped, target_anchored);
                        if next_pair.0 != *item || next_pair.1 != *anchored {
                            changed = true;
                        }
                        next.insert(next_pair);
                    }
                }
            } else {
                next.insert((item.clone(), true));
            }
        }
        current = next;
        if !changed {
            break;
        }
    }
    current.into_iter().map(|(p, _)| p).collect()
}

// verus-boundary 22402285618d20af4a1a47d1ed336fb15e360a6391f241d6665c28b7bd19f764 mechanical: extracts and normalizes the implementing type path from an `impl_item` node (stripping references, `mut`/`dyn` keywords, lifetimes, and generic `<...>` parameters).
fn extract_impl_self_type(source: &str, impl_node: Node<'_>) -> Option<String> {
    let ty_node = impl_node.child_by_field_name("type")?;
    let raw = ty_node.utf8_text(source.as_bytes()).ok()?;
    let mut cleaned = String::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' {
            i += 1;
            continue;
        }
        if chars[i] == '\'' {
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            continue;
        }
        cleaned.push(chars[i]);
        i += 1;
    }
    let mut words_filtered = Vec::new();
    for tok in cleaned.split_whitespace() {
        if tok != "mut" && tok != "dyn" {
            words_filtered.push(tok);
        }
    }
    let norm = normalize_callee_path(&words_filtered.join(""));
    if norm.is_empty() { None } else { Some(norm) }
}

// verus-boundary ee1f8b6812b50c262aabc3cd0b5319ab3eda15ab8a99d824a095a6e16dcdca3a mechanical: verifies whether a qualified (`module::fn`) or unqualified (`fn`) Verus-proved function reference in `<reason>` matches a direct call, method call, `Self::` associated call, alias, or compatible import in the function body while rejecting calls to clearly different module paths or crate-root shadows (including `crate::f` and `self::f` against nested child modules).
fn body_calls_named_proven_ref(
    token_ref: &str,
    fn_name: &str,
    calls: &BodyCalls,
    self_type: Option<&str>,
    import_ctx: &FileImportContext,
) -> bool {
    let norm_token = normalize_callee_path(token_ref);
    if !norm_token.contains("::") {
        return calls.short_names.contains(fn_name);
    }
    let reason_resolved = resolve_path_in_scope(&norm_token, self_type, import_ctx);
    if reason_resolved.iter().all(|r| !r.contains("::")) {
        return calls.short_names.contains(fn_name);
    }
    if calls.method_names.contains(fn_name) {
        return true;
    }

    for called_path in &calls.qualified_paths {
        if let Some((name, scope)) = find_named_scope(called_path, import_ctx) {
            // The reason may also name the module through which the call reaches the function.
            let named_through_scope = name == fn_name
                && scope.file_module_stem.as_deref().is_some_and(|stem| {
                    let through = format!("{stem}::{fn_name}");
                    reason_resolved
                        .iter()
                        .any(|r| path_ends_with_segments(r, &through))
                });
            if named_through_scope
                || bare_call_matches_reason(
                    name,
                    fn_name,
                    &norm_token,
                    &reason_resolved,
                    self_type,
                    scope,
                )
            {
                return true;
            }
            continue;
        }
        let called_resolved = resolve_path_in_scope(called_path, self_type, import_ctx);
        for exp in &called_resolved {
            if exp.rsplit("::").next().unwrap_or(exp.as_str()) != fn_name {
                continue;
            }
            for norm_reason in &reason_resolved {
                if !exp.contains("::")
                    || !norm_reason.contains("::")
                    || path_ends_with_segments(exp, norm_reason)
                    || path_ends_with_segments(norm_reason, exp)
                {
                    return true;
                }
            }
        }
    }

    calls.unqualified_names.iter().any(|name| {
        bare_call_matches_reason(
            name,
            fn_name,
            &norm_token,
            &reason_resolved,
            self_type,
            import_ctx,
        )
    })
}

// verus-boundary 0e55463ccb51413816aa8e9cac7abfc5271f9450a6d1f00486ffd031c42f6480 mechanical: checks whether a call by its bare name, read in the given module or function scope, reaches the function that the reason names.
fn bare_call_matches_reason(
    uq_name: &str,
    fn_name: &str,
    norm_token: &str,
    reason_resolved: &BTreeSet<String>,
    self_type: Option<&str>,
    import_ctx: &FileImportContext,
) -> bool {
    if import_ctx.short_to_paths.contains_key(uq_name) {
        let uq_resolved = resolve_path_in_scope(uq_name, self_type, import_ctx);
        for norm_imp in &uq_resolved {
            if norm_imp.rsplit("::").next().unwrap_or(norm_imp.as_str()) != fn_name {
                continue;
            }
            for norm_reason in reason_resolved {
                if !norm_imp.contains("::")
                    || !norm_reason.contains("::")
                    || path_ends_with_segments(norm_imp, norm_reason)
                    || path_ends_with_segments(norm_reason, norm_imp)
                {
                    return true;
                }
            }
        }
    } else if uq_name == fn_name {
        for norm_reason in reason_resolved {
            let reason_parent = norm_reason
                .rsplit_once("::")
                .map(|(prefix, _)| prefix.rsplit("::").next().unwrap_or(prefix));
            let local_conflict = if import_ctx.top_level_fns.contains(fn_name) {
                if let Some(stem) = import_ctx.file_module_stem.as_deref() {
                    Some(stem) != reason_parent
                } else if let Some((prefix, _)) = norm_reason.rsplit_once("::") {
                    norm_token.starts_with("crate::")
                        || norm_token.starts_with("self::")
                        || prefix.contains("::")
                        || import_ctx.child_modules.contains(prefix)
                } else {
                    false
                }
            } else {
                false
            };
            if !local_conflict {
                return true;
            }
        }
    }
    false
}

struct ReasonAnalysis {
    explains_flow: bool,
    names_called_proven: bool,
    uncalled_proven: Vec<String>,
    reason_defect: Option<String>,
    is_declared_mechanical: bool,
}

// verus-boundary 2d4ec419e47ca981660ffb663af962cec8d774d9d770fa10004a503aa77e4b8c mechanical: tokenizes `<reason>` prose (preserving `::` module paths) to check mechanical flow explanation, `mechanical:` declaration, diagnostic defect explanation, and whether every named Verus-proved function is actually called in the body.
fn evaluate_boundary_reason(
    reason: &str,
    known_proven_fns: &BTreeSet<String>,
    calls: &BodyCalls,
    self_type: Option<&str>,
    import_ctx: &FileImportContext,
) -> ReasonAnalysis {
    let trimmed = reason.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_declared_mechanical = lower.starts_with("mechanical:");
    let mut names_called_proven = false;
    let mut uncalled_set = BTreeSet::new();
    for raw_piece in trimmed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':')) {
        let piece = raw_piece.trim_matches(':');
        if piece.is_empty() || piece.contains(':') && !piece.contains("::") {
            continue;
        }
        let valid_segments = piece.split("::").all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        });
        if !valid_segments {
            continue;
        }
        let short_fn = piece.rsplit("::").next().unwrap_or(piece);
        if known_proven_fns.contains(short_fn) {
            if body_calls_named_proven_ref(piece, short_fn, calls, self_type, import_ctx) {
                names_called_proven = true;
            } else {
                uncalled_set.insert(short_fn.to_owned());
            }
        }
    }
    if lower.contains("without branching") || lower.contains("branch-free") {
        return ReasonAnalysis {
            explains_flow: false,
            names_called_proven,
            uncalled_proven: uncalled_set.into_iter().collect(),
            reason_defect: Some(
                "reason claims 'without branching' or 'branch-free' instead of explaining the mechanical step"
                    .to_owned(),
            ),
            is_declared_mechanical,
        };
    }

    let prose_after_prefix = if is_declared_mechanical {
        trimmed["mechanical:".len()..].trim()
    } else {
        trimmed
    };
    let words: Vec<&str> = prose_after_prefix.split_whitespace().collect();
    let flow_clues = [
        "walk", "iterat", "loop", "scan", "pars", "dispatch", "rout", "check", "collect", "read",
        "stream", "cursor", "map", "propagat", "poll", "wait", "token", "classif", "delegat",
        "encod", "decod", "format", "extract", "validat", "verif", "summar", "filter", "normaliz",
        "writ", "wrote", "conver", "spawn", "drain",
    ];
    let has_clue = flow_clues.iter().any(|clue| lower.contains(clue));
    let too_short = words.len() < 5;
    let explains_flow = !too_short && has_clue;
    let reason_defect = if too_short && !has_clue {
        Some(format!(
            "reason has only {} word(s) (at least 5 words required) and is missing a mechanical step verb (such as read, parse, convert, format, spawn, drain, write, iterate, scan, check, extract, or delegate)",
            words.len()
        ))
    } else if too_short {
        Some(format!(
            "reason has only {} word(s); at least 5 words are required to explain the mechanical step",
            words.len()
        ))
    } else if !has_clue {
        Some(
            "reason is missing a mechanical step verb (such as read, parse, convert, format, spawn, drain, write, iterate, scan, check, extract, or delegate)"
                .to_owned(),
        )
    } else if !names_called_proven && !is_declared_mechanical {
        Some(
            "reason neither names a called Verus-proved decision function nor starts with 'mechanical:'"
                .to_owned(),
        )
    } else {
        None
    };
    ReasonAnalysis {
        explains_flow,
        names_called_proven,
        uncalled_proven: uncalled_set.into_iter().collect(),
        reason_defect,
        is_declared_mechanical,
    }
}

// verus-boundary 7da8443d309f592c8c7ffac3e0b5f6a5413665f49eab615427cbe8c675b86f82 Scans syntax-tree sibling lists (including nested module and function bodies with lexical module-scoped `use` bindings) for `// verus-boundary <sha256> <reason>` markers, validates digests via verified_selection::is_hex64_digest, inspects attached function bodies (including Verus named `bool` return types) and module-qualified call sets, and adjudicates each function via verified_selection::decide_boundary_function.
pub fn inspect_boundary_functions_in_file(
    rel_path: &str,
    source: &str,
    root: Node<'_>,
    known_proven_fns: &BTreeSet<String>,
) -> Result<Vec<BoundaryFunctionReport>, String> {
    let root_import_ctx = enter_module(&[], derive_file_module_stem(rel_path), root, source);
    let mut reports = Vec::new();
    let mut containers: Vec<(Node<'_>, FileImportContext, Option<String>)> =
        vec![(root, root_import_ctx, None)];
    while let Some((container, import_ctx, self_type)) = containers.pop() {
        let mut cursor = container.walk();
        let children: Vec<Node<'_>> = container.children(&mut cursor).collect();
        let mut idx = 0usize;
        while idx < children.len() {
            let child = children[idx];
            let raw_comment_opt = if child.kind() == "line_comment" {
                child.utf8_text(source.as_bytes()).ok()
            } else {
                None
            };
            if let Some(raw_comment) = raw_comment_opt {
                let trimmed = raw_comment.trim_start_matches('/').trim();
                if trimmed.starts_with("verus-boundary") {
                    let line = child.start_position().row + 1;
                    let body_after_slash = raw_comment.strip_prefix("//").unwrap_or("").trim();
                    let mut parts = body_after_slash.splitn(3, char::is_whitespace);
                    let tag = parts.next().unwrap_or("");
                    let rest = body_after_slash
                        .strip_prefix(tag)
                        .unwrap_or("")
                        .trim_start();
                    let mut rest_parts = rest.splitn(2, char::is_whitespace);
                    let digest = rest_parts.next().unwrap_or("");
                    let reason = rest_parts.next().unwrap_or("").trim();
                    if tag != "verus-boundary" || !is_hex64_digest(digest) || reason.is_empty() {
                        return Err(format!(
                            "{rel_path}:{line}: expected '// verus-boundary <64-hex-sha256> <reason>'"
                        ));
                    }

                    let fn_node = if container.kind() == "function_item" {
                        let Some(name_node) = container.child_by_field_name("name") else {
                            return Err(format!("{rel_path}:{line}: missing function identifier."));
                        };
                        if child.end_byte() > name_node.start_byte() {
                            return Err(format!(
                                "{rel_path}:{line}: // verus-boundary must immediately precede a production fn declaration."
                            ));
                        };
                        container
                    } else {
                        let mut look = idx + 1;
                        while look < children.len() {
                            let cand = children[look];
                            let ck = cand.kind();
                            if !cand.is_named() || ck == "attribute_item" || ck == "doc_comment" {
                                look += 1;
                                continue;
                            }
                            if ck == "line_comment" {
                                if let Ok(ct) = cand.utf8_text(source.as_bytes()) {
                                    if ct.starts_with("///") {
                                        look += 1;
                                        continue;
                                    }
                                }
                            }
                            break;
                        }
                        let found = children.get(look).map_or("eof", |n| n.kind());
                        let Some(resolved_fn) =
                            children.get(look).copied().and_then(unwrap_function_item)
                        else {
                            return Err(format!(
                                "{rel_path}:{line}: // verus-boundary must immediately precede a production fn declaration (found {found})."
                            ));
                        };
                        idx = look;
                        resolved_fn
                    };
                    let fn_name = fn_node
                        .child_by_field_name("name")
                        .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                        .ok_or_else(|| format!("{rel_path}:{line}: missing function identifier."))?
                        .to_owned();
                    let body_node = fn_node.child_by_field_name("body").ok_or_else(|| {
                        format!("{rel_path}:{line}: missing body for fn {fn_name}.")
                    })?;
                    let params_node = fn_node.child_by_field_name("parameters");
                    let returns_bool = fn_node
                        .child_by_field_name("return_type")
                        .and_then(|rt| rt.utf8_text(source.as_bytes()).ok())
                        .is_some_and(|txt| {
                            // Verus also allows a named result: `-> (allowed: bool)`.
                            let ty = txt.trim_start_matches("->").trim();
                            let ty = ty
                                .strip_prefix('(')
                                .and_then(|t| t.strip_suffix(')'))
                                .and_then(|t| t.split_once(':'))
                                .map_or(ty, |(_, t)| t.trim());
                            ty == "bool"
                        });

                    let fn_import_ctx = with_function_body_imports(&import_ctx, body_node, source);
                    let (control_flow, body_calls) =
                        collect_control_flow_and_calls_in_body(source, params_node, body_node);
                    let ra = evaluate_boundary_reason(
                        reason,
                        known_proven_fns,
                        &body_calls,
                        self_type.as_deref(),
                        &fn_import_ctx,
                    );
                    let has_uncalled = !ra.uncalled_proven.is_empty();
                    let accepted = decide_boundary_function(
                        control_flow.len(),
                        returns_bool,
                        ra.explains_flow,
                        ra.names_called_proven,
                        has_uncalled,
                        ra.is_declared_mechanical,
                    );
                    reports.push(BoundaryFunctionReport {
                        fn_name,
                        marker_line: line,
                        reason: reason.to_owned(),
                        returns_bool,
                        control_flow,
                        uncalled_proven_fns: ra.uncalled_proven,
                        reason_defect: ra.reason_defect,
                        mechanical_only: ra.is_declared_mechanical,
                        accepted,
                    });
                    containers.push((body_node, fn_import_ctx, self_type.clone()));
                    if container.kind() == "function_item" {
                        break;
                    }
                    idx += 1;
                    continue;
                }
            }
            if child.kind() == "mod_item" {
                if let Some(mod_body) = child.child_by_field_name("body") {
                    let mod_stem = child
                        .child_by_field_name("name")
                        .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                        .map(|s| s.replace('-', "_"));
                    let child_ctx =
                        enter_module(&import_ctx.module_scopes, mod_stem, mod_body, source);
                    containers.push((mod_body, child_ctx, None));
                }
            } else if child.kind() == "impl_item" {
                let next_self = extract_impl_self_type(source, child).or_else(|| self_type.clone());
                containers.push((child, import_ctx.clone(), next_self));
            } else if child.kind() != "macro_definition" {
                containers.push((child, import_ctx.clone(), self_type.clone()));
            }
            idx += 1;
        }
    }
    reports.sort_by_key(|r| r.marker_line);
    Ok(reports)
}

// verus-boundary 883b43313d253158151314bfc599c88f7c632e0222cf1aae8748fc76922daefd mechanical: maps and normalizes a 0-based tree-sitter `(row, byte_column)` position into a 1-based `(line, char_column)` diagnostic coordinate.
fn byte_point_to_char_pos(lines: &[&str], row: usize, byte_col: usize) -> (usize, usize) {
    let char_col = match lines.get(row) {
        Some(line) => {
            let capped = byte_col.min(line.len());
            let mut valid = capped;
            while valid > 0 && !line.is_char_boundary(valid) {
                valid -= 1;
            }
            line[..valid].chars().count() + 1
        }
        None => byte_col + 1,
    };
    (row + 1, char_col)
}

// verus-boundary b8d6dfa0d57b9efd41f30a6093277c1c2b4a78dd92d470c15699b52c87e07b91 mechanical: walks syntax-tree nodes and `verus!` blocks in source order to collect `(start_byte, end_byte, FunctionSpan)` for every function or method matching `fn_name`.
fn collect_all_function_spans_with_bytes(
    source: &str,
    fn_name: &str,
) -> Vec<(usize, usize, FunctionSpan)> {
    let Ok(tree) = parse_verus_source(source, "<span-lookup>") else {
        return Vec::new();
    };
    let lines: Vec<&str> = source.split('\n').collect();
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(container) = stack.pop() {
        let mut cursor = container.walk();
        let children: Vec<Node<'_>> = container.children(&mut cursor).collect();
        let mut first_attr_pos: Option<(usize, (usize, usize))> = None;
        let mut next_containers: Vec<Node<'_>> = Vec::new();
        for child in children {
            let ck = child.kind();
            if ck == "attribute_item" {
                if first_attr_pos.is_none() {
                    let sp = child.start_position();
                    first_attr_pos = Some((
                        child.start_byte(),
                        byte_point_to_char_pos(&lines, sp.row, sp.column),
                    ));
                }
            } else if ck == "line_comment" || ck == "block_comment" || ck == "doc_comment" {
                // Keep pending attribute start across comments.
            } else {
                let sp = child.start_position();
                let (start_byte, (start_line, start_col)) =
                    first_attr_pos.take().unwrap_or_else(|| {
                        (
                            child.start_byte(),
                            byte_point_to_char_pos(&lines, sp.row, sp.column),
                        )
                    });
                let unwrapped_fn = unwrap_function_item(child);
                if let Some(fn_node) = unwrapped_fn {
                    if let Some(name_node) = fn_node.child_by_field_name("name") {
                        if let Ok(found) = name_node.utf8_text(source.as_bytes()) {
                            if found == fn_name {
                                let ep = child.end_position();
                                let (end_line, end_col) =
                                    byte_point_to_char_pos(&lines, ep.row, ep.column);
                                out.push((
                                    start_byte,
                                    child.end_byte(),
                                    FunctionSpan {
                                        start_line,
                                        start_col,
                                        end_line,
                                        end_col,
                                    },
                                ));
                            }
                        }
                    }
                    if let Some(body) = fn_node.child_by_field_name("body") {
                        next_containers.push(body);
                    }
                } else if ck != "macro_definition" {
                    next_containers.push(child);
                }
            }
        }
        for c in next_containers.into_iter().rev() {
            stack.push(c);
        }
    }
    out
}

// verus-boundary ea59341c01c4b809e54562bce7ef7760002c03e0ef8a93e91ba105e77780665e mechanical: scans all matching function spans and selects the innermost function or method of `fn_name` containing `edit_byte_range` when multiple items share the same name.
pub fn find_function_span_for_edit(
    source: &str,
    fn_name: &str,
    edit_byte_range: Option<(usize, usize)>,
) -> Option<FunctionSpan> {
    let all = collect_all_function_spans_with_bytes(source, fn_name);
    if all.is_empty() {
        return None;
    }
    if let Some((edit_start, edit_end)) = edit_byte_range {
        let mut best: Option<(usize, FunctionSpan)> = None;
        for &(sb, eb, span) in &all {
            if sb <= edit_start && edit_end <= eb {
                let len = eb - sb;
                if best.is_none_or(|(best_len, _)| len < best_len) {
                    best = Some((len, span));
                }
            }
        }
        if let Some((_, span)) = best {
            return Some(span);
        }
        for &(sb, eb, span) in &all {
            if sb <= edit_end && edit_start <= eb {
                let len = eb - sb;
                if best.is_none_or(|(best_len, _)| len < best_len) {
                    best = Some((len, span));
                }
            }
        }
        if let Some((_, span)) = best {
            return Some(span);
        }
    }
    Some(all[0].2)
}

// verus-boundary 45f7fb70330e9d48158f4c085d61180de911efceefdc26a336bf92af6d21fcd9 mechanical: walks syntax-tree nodes and `verus!` blocks to locate the first 1-based `(start_line, start_col, end_line, end_col)` character span of a named target function.
pub fn find_function_span(source: &str, fn_name: &str) -> Option<FunctionSpan> {
    find_function_span_for_edit(source, fn_name, None)
}

// verus-boundary b94ccc56be48358435e8d8fd95c4f2166d42f8ee6208a001fc33e7b9240c2305 mechanical: delegates to `find_function_span` and projects the 1-based `(start_line, end_line)` pair.
pub fn find_function_line_span(source: &str, fn_name: &str) -> Option<(usize, usize)> {
    find_function_span(source, fn_name).map(|s| (s.start_line, s.end_line))
}
