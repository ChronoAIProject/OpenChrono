//! Syntax-tree analysis of Rust and Verus source files via `tree-sitter-verus`.

use crate::verified_selection::{
    decide_boundary_function, is_callback_carrier_call, is_deciding_ast_node_kind,
    is_deciding_binary_op, is_deciding_combinator, is_deciding_macro_name, is_deciding_macro_token,
    is_hex64_digest,
};
use std::collections::{BTreeMap, BTreeSet};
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

// verus-boundary 5e937abb03d21af418103f8cf50663039170fe23640ce48782545cdd53570b2a mechanical: replaces a path-qualified `...::verus!` macro prefix with equal-width spaces so `tree-sitter-verus` parses `verus_macro_use` without recursion while preserving line and column positions.
fn rewrite_qualified_verus_macro(source: &str, node: Node<'_>) -> Option<String> {
    let mac_node = node.child_by_field_name("macro")?;
    let mac_txt = mac_node.utf8_text(source.as_bytes()).ok()?;
    let short = mac_txt.rsplit("::").next().unwrap_or(mac_txt).trim();
    if short != "verus" || mac_txt.trim() == "verus" {
        return None;
    }
    let snippet = node.utf8_text(source.as_bytes()).ok()?;
    let rel_end = mac_node.end_byte().checked_sub(node.start_byte())?;
    let verus_pos = snippet[..rel_end].rfind("verus")?;
    if verus_pos == 0 {
        return None;
    }
    let mut rewritten = String::with_capacity(snippet.len());
    for ch in snippet[..verus_pos].chars() {
        if ch == '\n' || ch == '\r' {
            rewritten.push(ch);
        } else {
            rewritten.push(' ');
        }
    }
    rewritten.push_str(&snippet[verus_pos..]);
    Some(rewritten)
}

// verus-boundary 2b1c641adb8e86e2ea5e94eb8e6c97602f1f4bd1e0fba09d0372540dc96324de mechanical: walks syntax-tree nodes and `verus!` blocks to collect executable functions carrying Verus `ensures` clauses and detect `verus-boundary` comments.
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
            if let Some(rewritten) = rewrite_qualified_verus_macro(source, node) {
                let mut sub_parser = Parser::new();
                let vlang = tree_sitter_verus::LANGUAGE;
                if sub_parser.set_language(&vlang.into()).is_ok() {
                    if let Some(sub_tree) = sub_parser.parse(&rewritten, None) {
                        if collect_proven_functions_and_boundary_presence(
                            &rewritten,
                            sub_tree.root_node(),
                            proven_out,
                        ) {
                            has_boundary = true;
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

// verus-boundary 9bdc8688076633a91bc4d8d4843cbd7e89ef3d9e219c13aa0e3cbf1954851187 mechanical: normalizes a path expression by removing whitespace and generic turbofish `<...>` arguments while keeping `::`-separated identifiers.
fn normalize_callee_path(raw: &str) -> String {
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
    out.trim_end_matches("::").to_owned()
}

// verus-boundary fd7e49b953d85faee33164f77ef40c4047de6194c2ca3a2eaf10b2f5758f8830 mechanical: unwraps `generic_function` syntax-tree nodes to extract the terminal callee identifier, optional normalized path, line number, and method-call flag.
fn extract_callee_identifier<'a>(
    source: &'a str,
    mut func: Node<'_>,
) -> Option<(&'a str, Option<String>, usize, bool)> {
    let full_raw = func.utf8_text(source.as_bytes()).ok();
    while func.kind() == "generic_function" {
        func = func.child_by_field_name("function")?;
    }
    match func.kind() {
        "field_expression" => {
            let field = func.child_by_field_name("field")?;
            let txt = field.utf8_text(source.as_bytes()).ok()?;
            Some((txt, None, field.start_position().row + 1, true))
        }
        "scoped_identifier" => {
            let name = func.child_by_field_name("name")?;
            let txt = name.utf8_text(source.as_bytes()).ok()?;
            let norm = full_raw
                .map(normalize_callee_path)
                .filter(|s| !s.is_empty());
            Some((txt, norm, name.start_position().row + 1, false))
        }
        "identifier" => {
            let txt = func.utf8_text(source.as_bytes()).ok()?;
            Some((
                txt,
                Some(txt.to_owned()),
                func.start_position().row + 1,
                false,
            ))
        }
        _ => None,
    }
}

// verus-boundary 77aff4bf5b0241c3d7d209d412fce586e6c3cf9e6015178af0b2a34fee6e18a8 Walks non-literal `token_tree` nodes inside a macro invocation and classifies hidden branching tokens, `let ... else`, deciding macros (`matches!`, `select!`), and deciding combinator calls via verified_selection::is_deciding_macro_token, verified_selection::is_deciding_macro_name, and verified_selection::is_deciding_combinator.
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
                    if next_is_call {
                        let prev_is_dot = idx > 0
                            && children[idx - 1].utf8_text(source.as_bytes()).ok() == Some(".");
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

// verus-boundary 7266cbd0173b9b1e5dd1abf235cf6df7d6a46bb0bfe62b46576060c324a3ebb2 Walks a boundary function body syntax tree to collect direct calls, method calls, and callback arguments (via verified_selection::is_callback_carrier_call, excluding calls inside nested `fn` items or non-callback value wrappers) and classify branches, `let ... else`, loops, operators, macros and combinators via verified_selection::is_deciding_ast_node_kind, verified_selection::is_deciding_binary_op, verified_selection::is_deciding_macro_name, and verified_selection::is_deciding_combinator.
fn collect_control_flow_and_calls_in_body(
    source: &str,
    body: Node<'_>,
) -> (Vec<ControlFlowHit>, BodyCalls) {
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
                if let Some((callee_name, callee_path_opt, callee_line, is_method)) =
                    extract_callee_identifier(source, func)
                {
                    if !now_in_nested_fn {
                        calls.short_names.insert(callee_name.to_owned());
                        if is_method {
                            calls.method_names.insert(callee_name.to_owned());
                        } else if let Some(path_str) = callee_path_opt {
                            if path_str.contains("::") {
                                calls.qualified_paths.insert(path_str);
                            } else {
                                calls.unqualified_names.insert(path_str);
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
                                    if arg.kind() == "identifier" {
                                        if let Ok(id_txt) = arg.utf8_text(source.as_bytes()) {
                                            calls.short_names.insert(id_txt.to_owned());
                                            calls.unqualified_names.insert(id_txt.to_owned());
                                        }
                                    } else if arg.kind() == "scoped_identifier" {
                                        if let Ok(sc_txt) = arg.utf8_text(source.as_bytes()) {
                                            let norm: String = sc_txt
                                                .chars()
                                                .filter(|c| !c.is_whitespace())
                                                .collect();
                                            let short = norm.rsplit("::").next().unwrap_or(&norm);
                                            calls.short_names.insert(short.to_owned());
                                            calls.qualified_paths.insert(norm);
                                        }
                                    }
                                }
                            }
                        }
                    }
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
    file_module_stem: Option<String>,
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

// verus-boundary b13087adb44dcd02adfccbf6af2eb3d65ac6589c79981922da205e20903c61ad mechanical: collects `use` declarations and direct `fn` items belonging strictly to one lexical module scope without leaking imports across nested `mod` items or function bodies.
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
                let mut body = raw.trim();
                if let Some(idx_use) = body.find("use ") {
                    body = &body[idx_use + 4..];
                }
                body = body.trim_end_matches(';').trim();
                expand_use_tree_str("", body, &mut ctx);
            }
            continue;
        }
        if node != container && (kind == "mod_item" || kind == "function_item") {
            if kind == "function_item" {
                if let Some(name_node) = node.child_by_field_name("name") {
                    if let Ok(fn_name) = name_node.utf8_text(source.as_bytes()) {
                        ctx.top_level_fns.insert(fn_name.to_owned());
                    }
                }
            }
            continue;
        }
        if kind == "macro_invocation" {
            if let Some(rewritten) = rewrite_qualified_verus_macro(source, node) {
                let mut sub_parser = Parser::new();
                let vlang = tree_sitter_verus::LANGUAGE;
                if sub_parser.set_language(&vlang.into()).is_ok() {
                    if let Some(sub_tree) = sub_parser.parse(&rewritten, None) {
                        let sub_ctx =
                            collect_module_import_context(None, sub_tree.root_node(), &rewritten);
                        for (k, v) in sub_ctx.short_to_paths {
                            ctx.short_to_paths.entry(k).or_default().extend(v);
                        }
                        ctx.glob_modules.extend(sub_ctx.glob_modules);
                        ctx.top_level_fns.extend(sub_ctx.top_level_fns);
                    }
                }
            }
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

// verus-boundary 81cdcdddc40f38ca111c0b27582675ccbad8ce14aa732ef5a9587e26575c1889 mechanical: strips leading `crate::`, `self::`, and `super::` relative module prefixes from a normalized Rust path.
fn strip_rel_crate_prefixes(mut path: &str) -> &str {
    loop {
        if let Some(rest) = path.strip_prefix("crate::") {
            path = rest;
        } else if let Some(rest) = path.strip_prefix("self::") {
            path = rest;
        } else if let Some(rest) = path.strip_prefix("super::") {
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

// verus-boundary 275e746caf2cf5148901d8e852ef6cfbac7f88033210e1e1f3aafd633487749c mechanical: verifies whether a qualified (`module::fn`) or unqualified (`fn`) Verus-proved function reference in `<reason>` matches a direct call, method call, alias, or compatible import in the function body while rejecting calls to clearly different module paths.
fn body_calls_named_proven_ref(
    token_ref: &str,
    fn_name: &str,
    calls: &BodyCalls,
    import_ctx: &FileImportContext,
) -> bool {
    if !token_ref.contains("::") {
        return calls.short_names.contains(fn_name);
    }
    let norm_reason = strip_rel_crate_prefixes(token_ref);
    if !norm_reason.contains("::") {
        return calls.short_names.contains(fn_name);
    }
    if calls.method_names.contains(fn_name) {
        return true;
    }

    for called_path in &calls.qualified_paths {
        let mut expanded: Vec<String> = Vec::new();
        if let Some((first_seg, rest)) = called_path.split_once("::") {
            if let Some(targets) = import_ctx.short_to_paths.get(first_seg) {
                for target_prefix in targets {
                    expanded.push(format!("{target_prefix}::{rest}"));
                }
            }
        }
        if expanded.is_empty() {
            expanded.push(called_path.clone());
        }
        for exp in &expanded {
            if exp.rsplit("::").next().unwrap_or(exp.as_str()) != fn_name {
                continue;
            }
            let norm_called = strip_rel_crate_prefixes(exp);
            if !norm_called.contains("::")
                || path_ends_with_segments(norm_called, norm_reason)
                || path_ends_with_segments(norm_reason, norm_called)
            {
                return true;
            }
        }
    }

    for uq_name in &calls.unqualified_names {
        if let Some(imported_paths) = import_ctx.short_to_paths.get(uq_name) {
            for imp in imported_paths {
                if imp.rsplit("::").next().unwrap_or(imp.as_str()) != fn_name {
                    continue;
                }
                let norm_imp = strip_rel_crate_prefixes(imp);
                if !norm_imp.contains("::")
                    || path_ends_with_segments(norm_imp, norm_reason)
                    || path_ends_with_segments(norm_reason, norm_imp)
                {
                    return true;
                }
            }
        } else if uq_name == fn_name {
            let reason_parent = norm_reason
                .rsplit_once("::")
                .map(|(prefix, _)| prefix.rsplit("::").next().unwrap_or(prefix));
            let local_conflict = import_ctx.top_level_fns.contains(fn_name)
                && import_ctx
                    .file_module_stem
                    .as_deref()
                    .is_some_and(|stem| Some(stem) != reason_parent);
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
    is_declared_mechanical: bool,
}

// verus-boundary 6700d1ecadcfae7d9e75546e003b769f8ad5e8b24e2c094367c6cf0973083b2c mechanical: tokenizes `<reason>` prose (preserving `::` module paths) to check mechanical flow explanation, `mechanical:` declaration, and whether every named Verus-proved function is actually called in the body.
fn evaluate_boundary_reason(
    reason: &str,
    known_proven_fns: &BTreeSet<String>,
    calls: &BodyCalls,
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
            if body_calls_named_proven_ref(piece, short_fn, calls, import_ctx) {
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

// verus-boundary 97760c59af6467abc8c306f85968ced287dd863cb8d4d8375a3a73e3184a4ce1 Scans syntax-tree sibling lists (including nested module and function bodies with lexical module-scoped `use` bindings) for `// verus-boundary <sha256> <reason>` markers, validates digests via verified_selection::is_hex64_digest, inspects attached function bodies and module-qualified call sets, and adjudicates each function via verified_selection::decide_boundary_function.
pub fn inspect_boundary_functions_in_file(
    rel_path: &str,
    source: &str,
    root: Node<'_>,
    known_proven_fns: &BTreeSet<String>,
) -> Result<Vec<BoundaryFunctionReport>, String> {
    let root_import_ctx =
        collect_module_import_context(derive_file_module_stem(rel_path), root, source);
    let mut reports = Vec::new();
    let mut containers = vec![(root, root_import_ctx)];
    while let Some((container, import_ctx)) = containers.pop() {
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

                    let fn_import_ctx = with_function_body_imports(&import_ctx, body_node, source);
                    let (control_flow, body_calls) =
                        collect_control_flow_and_calls_in_body(source, body_node);
                    let ra = evaluate_boundary_reason(
                        reason,
                        known_proven_fns,
                        &body_calls,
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
                        mechanical_only: ra.is_declared_mechanical && !ra.names_called_proven,
                        accepted,
                    });
                    containers.push((body_node, fn_import_ctx));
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
                    let child_ctx = collect_module_import_context(mod_stem, mod_body, source);
                    containers.push((mod_body, child_ctx));
                }
            } else if child.kind() == "macro_invocation" {
                if let Some(rewritten) = rewrite_qualified_verus_macro(source, child) {
                    let sub_tree = parse_verus_source(&rewritten, rel_path)?;
                    let mut sub_reports = inspect_boundary_functions_in_file(
                        rel_path,
                        &rewritten,
                        sub_tree.root_node(),
                        known_proven_fns,
                    )?;
                    reports.append(&mut sub_reports);
                } else {
                    containers.push((child, import_ctx.clone()));
                }
            } else if child.kind() != "macro_definition" {
                containers.push((child, import_ctx.clone()));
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

// verus-boundary f81ce88452968a05d453606f2f2659842ba663e5b66532f7e438e6b942273c7b mechanical: walks syntax-tree nodes and `verus!` blocks to locate the 1-based `(start_line, start_col, end_line, end_col)` character span of a named target function.
pub fn find_function_span(source: &str, fn_name: &str) -> Option<FunctionSpan> {
    let tree = parse_verus_source(source, "<span-lookup>").ok()?;
    let lines: Vec<&str> = source.split('\n').collect();
    let mut stack = vec![tree.root_node()];
    while let Some(container) = stack.pop() {
        let mut cursor = container.walk();
        let children: Vec<Node<'_>> = container.children(&mut cursor).collect();
        let mut first_attr_pos: Option<(usize, usize)> = None;
        for child in children {
            let ck = child.kind();
            if ck == "attribute_item" {
                if first_attr_pos.is_none() {
                    let sp = child.start_position();
                    first_attr_pos = Some(byte_point_to_char_pos(&lines, sp.row, sp.column));
                }
            } else if ck == "line_comment" || ck == "block_comment" || ck == "doc_comment" {
                // Keep pending attribute start across comments.
            } else {
                let sp = child.start_position();
                let (start_line, start_col) = first_attr_pos
                    .take()
                    .unwrap_or_else(|| byte_point_to_char_pos(&lines, sp.row, sp.column));
                if ck == "macro_invocation" {
                    if let Some(rewritten) = rewrite_qualified_verus_macro(source, child) {
                        if let Some(sub_span) = find_function_span(&rewritten, fn_name) {
                            let start_col_adj = if sub_span.start_line == 1 {
                                let base_col = byte_point_to_char_pos(&lines, sp.row, sp.column).1;
                                base_col + sub_span.start_col - 1
                            } else {
                                sub_span.start_col
                            };
                            let end_col_adj = if sub_span.end_line == 1 {
                                let base_col = byte_point_to_char_pos(&lines, sp.row, sp.column).1;
                                base_col + sub_span.end_col - 1
                            } else {
                                sub_span.end_col
                            };
                            return Some(FunctionSpan {
                                start_line: sp.row + sub_span.start_line,
                                start_col: start_col_adj,
                                end_line: sp.row + sub_span.end_line,
                                end_col: end_col_adj,
                            });
                        }
                    }
                }
                let unwrapped_fn = unwrap_function_item(child);
                if let Some(fn_node) = unwrapped_fn {
                    if let Some(name_node) = fn_node.child_by_field_name("name") {
                        if let Ok(found) = name_node.utf8_text(source.as_bytes()) {
                            if found == fn_name {
                                let ep = child.end_position();
                                let (end_line, end_col) =
                                    byte_point_to_char_pos(&lines, ep.row, ep.column);
                                return Some(FunctionSpan {
                                    start_line,
                                    start_col,
                                    end_line,
                                    end_col,
                                });
                            }
                        }
                    }
                    if let Some(body) = fn_node.child_by_field_name("body") {
                        stack.push(body);
                    }
                } else if ck != "macro_definition" {
                    stack.push(child);
                }
            }
        }
    }
    None
}

// verus-boundary b94ccc56be48358435e8d8fd95c4f2166d42f8ee6208a001fc33e7b9240c2305 mechanical: delegates to `find_function_span` and projects the 1-based `(start_line, end_line)` pair.
pub fn find_function_line_span(source: &str, fn_name: &str) -> Option<(usize, usize)> {
    find_function_span(source, fn_name).map(|s| (s.start_line, s.end_line))
}
