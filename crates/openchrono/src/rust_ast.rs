//! Syntax-tree analysis of Rust and Verus source files via `tree-sitter-verus`.

use crate::verified_selection::{
    decide_boundary_function, is_deciding_ast_node_kind, is_deciding_binary_op,
    is_deciding_combinator, is_deciding_macro_name, is_deciding_macro_token, is_hex64_digest,
};
use std::collections::BTreeSet;
use tree_sitter::{Node, Parser, Tree};

#[derive(Debug, Clone)]
pub struct ControlFlowHit {
    pub line: usize,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct BoundaryFunctionReport {
    pub fn_name: String,
    pub marker_line: usize,
    pub reason: String,
    pub returns_bool: bool,
    pub control_flow: Vec<ControlFlowHit>,
    pub uncalled_proven_fns: Vec<String>,
    pub mechanical_only: bool,
    pub accepted: bool,
}

// verus-boundary 67764748dc8225d5f545c0dcfa0fa1218e0926bae64f2c05d3c24bf99067e398 mechanical: parses Rust/Verus source text with tree-sitter-verus (or tree-sitter-rust 0.24.2 fallback) and scans for the first syntax-error line.
pub fn parse_verus_source(source: &str, label: &str) -> Result<Tree, String> {
    let mut parser = Parser::new();
    let verus_lang = tree_sitter_verus::LANGUAGE;
    parser
        .set_language(&verus_lang.into())
        .map_err(|e| format!("Failed to load tree-sitter-verus grammar: {e}"))?;
    let verus_tree = parser
        .parse(source, None)
        .ok_or_else(|| format!("Failed to parse Rust source: {label}"))?;
    if !verus_tree.root_node().has_error() {
        return Ok(verus_tree);
    }

    let rust_lang = tree_sitter_rust::LANGUAGE;
    parser
        .set_language(&rust_lang.into())
        .map_err(|e| format!("Failed to load tree-sitter-rust grammar: {e}"))?;
    let rust_tree = parser
        .parse(source, None)
        .ok_or_else(|| format!("Failed to parse Rust source: {label}"))?;
    if !rust_tree.root_node().has_error() {
        return Ok(rust_tree);
    }

    let mut err_line = 1usize;
    let mut stack = vec![rust_tree.root_node()];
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
    Err(format!("Syntax error in Rust source: {label}:{err_line}"))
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

// verus-boundary 9f1463d751672d7b9ffc72188c0eb6f1965fe50fd8b135e801db8124f5ba33b7 mechanical: walks syntax-tree nodes and `verus!` blocks to collect executable functions carrying Verus `ensures` clauses and detect `verus-boundary` comments.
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
        if node.kind() == "macro_invocation" {
            if let Some(mac_node) = node.child_by_field_name("macro") {
                if let Ok(mac_txt) = mac_node.utf8_text(source.as_bytes()) {
                    let short = mac_txt.rsplit("::").next().unwrap_or(mac_txt);
                    if short == "verus" {
                        if let Ok(snippet) = node.utf8_text(source.as_bytes()) {
                            let mut sub_parser = Parser::new();
                            let vlang = tree_sitter_verus::LANGUAGE;
                            if sub_parser.set_language(&vlang.into()).is_ok() {
                                if let Some(sub_tree) = sub_parser.parse(snippet, None) {
                                    if collect_proven_functions_and_boundary_presence(
                                        snippet,
                                        sub_tree.root_node(),
                                        proven_out,
                                    ) {
                                        has_boundary = true;
                                    }
                                }
                            }
                        }
                    }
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

// verus-boundary d5060a1157664bc992046cdb58870286f050e5dec170f4bfe2cfda154d203e20 mechanical: unwraps `generic_function` syntax-tree nodes to extract the terminal callee identifier, line number, and whether it is a method call.
fn extract_callee_identifier<'a>(
    source: &'a str,
    mut func: Node<'_>,
) -> Option<(&'a str, usize, bool)> {
    while func.kind() == "generic_function" {
        func = func.child_by_field_name("function")?;
    }
    match func.kind() {
        "field_expression" => {
            let field = func.child_by_field_name("field")?;
            let txt = field.utf8_text(source.as_bytes()).ok()?;
            Some((txt, field.start_position().row + 1, true))
        }
        "scoped_identifier" => {
            let name = func.child_by_field_name("name")?;
            let txt = name.utf8_text(source.as_bytes()).ok()?;
            Some((txt, name.start_position().row + 1, false))
        }
        "identifier" => {
            let txt = func.utf8_text(source.as_bytes()).ok()?;
            Some((txt, func.start_position().row + 1, false))
        }
        _ => None,
    }
}

// verus-boundary 97cc840540e1ff3edf9f294495eec497f698eebd85b9a871006ecc5dfe2e558e Walks non-literal `token_tree` leaves inside a macro invocation and classifies hidden branching or comparison tokens via verified_selection::is_deciding_macro_token.
fn scan_macro_token_tree(source: &str, token_tree: Node<'_>, hits: &mut Vec<ControlFlowHit>) {
    let mut stack = vec![token_tree];
    while let Some(node) = stack.pop() {
        let k = node.kind();
        if k == "string_literal"
            || k == "raw_string_literal"
            || k == "char_literal"
            || k == "byte_literal"
            || k == "byte_string_literal"
            || k == "raw_byte_string_literal"
            || k == "line_comment"
            || k == "block_comment"
        {
            continue;
        }
        if node.child_count() == 0 {
            if let Ok(tok) = node.utf8_text(source.as_bytes()) {
                if is_deciding_macro_token(tok) {
                    hits.push(ControlFlowHit {
                        line: node.start_position().row + 1,
                        label: format!("macro token '{tok}'"),
                    });
                }
            }
        } else {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }
    }
}

// verus-boundary e40c364cf6de40ebbb364d19a6c7c8f1e6228daef29c0383d09418f52d997b65 Walks a boundary function body syntax tree to collect called identifiers and classify branches, `let ... else`, loops, boolean/comparison operators, macros and combinator calls via verified_selection::is_deciding_ast_node_kind, verified_selection::is_deciding_binary_op, verified_selection::is_deciding_macro_name and verified_selection::is_deciding_combinator.
fn collect_control_flow_and_calls_in_body(
    source: &str,
    body: Node<'_>,
) -> (Vec<ControlFlowHit>, BTreeSet<String>) {
    let mut hits = Vec::new();
    let mut called = BTreeSet::new();
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        let line = node.start_position().row + 1;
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
                if let Some((callee_name, callee_line, is_method)) =
                    extract_callee_identifier(source, func)
                {
                    called.insert(callee_name.to_owned());
                    if is_deciding_combinator(callee_name) {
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
            if let Some(args_node) = node.child_by_field_name("arguments") {
                let mut ac = args_node.walk();
                for arg in args_node.children(&mut ac) {
                    if matches!(
                        arg.kind(),
                        "identifier" | "scoped_identifier" | "generic_function"
                    ) {
                        if let Some((arg_fn_name, _, _)) = extract_callee_identifier(source, arg) {
                            called.insert(arg_fn_name.to_owned());
                        }
                    }
                }
            }
        }

        if kind != "macro_definition" {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }
    }
    hits.sort_by_key(|h| h.line);
    (hits, called)
}

struct ReasonAnalysis {
    explains_flow: bool,
    names_called_proven: bool,
    uncalled_proven: Vec<String>,
    is_declared_mechanical: bool,
}

// verus-boundary ac4831226969961c66e0208c64a45d120f334dfac45291758e04c1116eda02fb mechanical: tokenizes `<reason>` prose to check mechanical flow explanation, `mechanical:` declaration, and whether every named Verus-proved function is actually called in the body.
fn evaluate_boundary_reason(
    reason: &str,
    known_proven_fns: &BTreeSet<String>,
    called_in_body: &BTreeSet<String>,
) -> ReasonAnalysis {
    let trimmed = reason.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_declared_mechanical = lower.starts_with("mechanical:");
    let mut names_called_proven = false;
    let mut uncalled_set = BTreeSet::new();
    for raw_token in trimmed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if !raw_token.is_empty() && known_proven_fns.contains(raw_token) {
            if called_in_body.contains(raw_token) {
                names_called_proven = true;
            } else {
                uncalled_set.insert(raw_token.to_owned());
            }
        }
    }
    if lower.contains("without branching") || lower.contains("branch-free") {
        return ReasonAnalysis {
            explains_flow: false,
            names_called_proven,
            uncalled_proven: uncalled_set.into_iter().collect(),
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
        "encod", "format", "extract", "validat", "verif", "summar", "filter", "normaliz",
    ];
    let explains_flow = words.len() >= 5 && flow_clues.iter().any(|clue| lower.contains(clue));
    ReasonAnalysis {
        explains_flow,
        names_called_proven,
        uncalled_proven: uncalled_set.into_iter().collect(),
        is_declared_mechanical,
    }
}

// verus-boundary 2cd5490fc2c8ef960556993d7017bb33e7c9c11547432e24b3fd405fcca9533a Scans syntax-tree sibling lists (including nested function bodies) for `// verus-boundary <sha256> <reason>` markers, validates digests via verified_selection::is_hex64_digest, inspects attached function bodies and call sets, and adjudicates each function via verified_selection::decide_boundary_function.
pub fn inspect_boundary_functions_in_file(
    rel_path: &str,
    source: &str,
    root: Node<'_>,
    known_proven_fns: &BTreeSet<String>,
) -> Result<Vec<BoundaryFunctionReport>, String> {
    let mut reports = Vec::new();
    let mut containers = vec![root];
    while let Some(container) = containers.pop() {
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
                        }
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
                    let returns_bool = fn_node
                        .child_by_field_name("return_type")
                        .and_then(|rt| rt.utf8_text(source.as_bytes()).ok())
                        .is_some_and(|txt| txt.trim_start_matches("->").trim() == "bool");

                    let (control_flow, called_in_body) =
                        collect_control_flow_and_calls_in_body(source, body_node);
                    let ra = evaluate_boundary_reason(reason, known_proven_fns, &called_in_body);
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
                        mechanical_only: ra.is_declared_mechanical && !ra.names_called_proven,
                        accepted,
                    });
                    containers.push(body_node);
                    if container.kind() == "function_item" {
                        break;
                    }
                    idx += 1;
                    continue;
                }
            }
            if child.kind() != "macro_definition" {
                containers.push(child);
            }
            idx += 1;
        }
    }
    reports.sort_by_key(|r| r.marker_line);
    Ok(reports)
}

// verus-boundary 99193df8a99bbfe5acf66efb63ed29cc374721fddc7fdc99d42fdb2e8d2d4f8f mechanical: walks syntax-tree nodes and `verus!` blocks to locate the 1-based `(start_line, end_line)` span of a named target function.
pub fn find_function_line_span(source: &str, fn_name: &str) -> Option<(usize, usize)> {
    let tree = parse_verus_source(source, "<span-lookup>").ok()?;
    let mut stack = vec![tree.root_node()];
    while let Some(container) = stack.pop() {
        let mut cursor = container.walk();
        let children: Vec<Node<'_>> = container.children(&mut cursor).collect();
        let mut first_attr_line: Option<usize> = None;
        for child in children {
            let ck = child.kind();
            if ck == "attribute_item" {
                if first_attr_line.is_none() {
                    first_attr_line = Some(child.start_position().row + 1);
                }
            } else if ck == "line_comment" || ck == "block_comment" || ck == "doc_comment" {
                // Keep pending attribute start across comments.
            } else {
                let start = first_attr_line
                    .take()
                    .unwrap_or(child.start_position().row + 1);
                if ck == "macro_invocation" {
                    if let Some(mac_node) = child.child_by_field_name("macro") {
                        if let Ok(mac_txt) = mac_node.utf8_text(source.as_bytes()) {
                            if mac_txt.rsplit("::").next().unwrap_or(mac_txt) == "verus" {
                                if let Ok(snippet) = child.utf8_text(source.as_bytes()) {
                                    let row_offset = child.start_position().row;
                                    if let Some((sub_s, sub_e)) =
                                        find_function_line_span(snippet, fn_name)
                                    {
                                        return Some((row_offset + sub_s, row_offset + sub_e));
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(fn_node) = unwrap_function_item(child) {
                    if let Some(name_node) = fn_node.child_by_field_name("name") {
                        if let Ok(found) = name_node.utf8_text(source.as_bytes()) {
                            if found == fn_name {
                                let end = child.end_position().row + 1;
                                return Some((start, end));
                            }
                        }
                    }
                }
                if ck != "macro_definition" && ck != "declaration_with_attrs" {
                    stack.push(child);
                }
            }
        }
    }
    None
}
