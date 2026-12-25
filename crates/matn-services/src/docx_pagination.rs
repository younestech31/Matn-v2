//! Dynamic Arabic feminine ordinal pagination — port of
//! `ce/docx_pagination.py` (real OOXML complex fields `PAGE` /
//! `NUMPAGES` / `IF` in footers, max nesting depth 2, plus the
//! `<w:updateFields>` settings flag), including the `ensure_part`
//! OPC wiring it relies on from `ce/docx_package.py`.
//!
//! The reference uses regexes for a handful of tiny matchers; this
//! port implements them by hand (no external crates in the
//! workspace), with char-span semantics matching Python's `re`.

use crate::docx_engine::{
    crc32, deflate_stored, parse_xml, serialize_xml, set_tnode_text, subtree_text, zip_entry_data,
    zip_read_entries, zip_write_entries, Element, Node, ParsedDoc, ZipEntry, W_NS,
};
use matn_storage::error::{Result, StorageError};
use std::collections::HashSet;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

pub const DEFAULT_MAX_ORDINAL_PAGES: usize = 60;

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CT_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const WML_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";

// ---------------------------------------------------------------------------
// element helpers (ET semantics: element children only)
// ---------------------------------------------------------------------------

fn get_w_attr<'a>(el: &'a Element, local: &str) -> Option<&'a str> {
    el.get_attr(W_NS, local)
}
fn set_w_attr(el: &mut Element, local: &str, value: &str) {
    el.set_attr(W_NS, local, "w", value);
}

fn elem_children<'a>(el: &'a Element) -> Vec<&'a Element> {
    el.children
        .iter()
        .filter_map(|c| match c {
            Node::Element(e) => Some(&**e),
            Node::Text(_) => None,
        })
        .collect()
}

fn find_child<'a>(el: &'a Element, local: &str) -> Option<&'a Element> {
    elem_children(el).into_iter().find(|c| c.is_w(local))
}

fn find_child_mut<'a>(el: &'a mut Element, local: &str) -> Option<&'a mut Element> {
    el.children.iter_mut().find_map(|c| match c {
        Node::Element(e) if e.is_w(local) => Some(&mut **e),
        _ => None,
    })
}

fn find_path<'a>(el: &'a Element, path: &[&str]) -> Option<&'a Element> {
    let mut cur = el;
    for p in path {
        cur = find_child(cur, p)?;
    }
    Some(cur)
}

fn iter_descendants<'a>(el: &'a Element, local: &str, out: &mut Vec<&'a Element>) {
    if el.is_w(local) {
        out.push(el);
    }
    for c in &el.children {
        if let Node::Element(e) = c {
            iter_descendants(e, local, out);
        }
    }
}

fn count_descendants(el: &Element, local: &str) -> usize {
    let mut n = if el.is_w(local) { 1 } else { 0 };
    for c in &el.children {
        if let Node::Element(e) = c {
            n += count_descendants(e, local);
        }
    }
    n
}

fn itertext(el: &Element) -> String {
    let mut out = String::new();
    fn walk(e: &Element, out: &mut String) {
        for c in &e.children {
            match c {
                Node::Text(t) => out.push_str(t),
                Node::Element(x) => walk(x, out),
            }
        }
    }
    walk(el, &mut out);
    out
}

fn insert_element_at(el: &mut Element, elem_idx: usize, child: Element) {
    let mut seen = 0usize;
    let mut node_idx = el.children.len();
    for (i, c) in el.children.iter().enumerate() {
        if matches!(c, Node::Element(_)) {
            if seen == elem_idx {
                node_idx = i;
                break;
            }
            seen += 1;
        }
    }
    el.children.insert(node_idx, Node::Element(Box::new(child)));
}

fn remove_element_by_ptr(el: &mut Element, ptr: *const Element) -> bool {
    for i in 0..el.children.len() {
        if let Node::Element(e) = &el.children[i] {
            if &**e as *const Element == ptr {
                el.children.remove(i);
                return true;
            }
        }
    }
    false
}

fn first_descendant_rpr(el: &Element) -> Option<Element> {
    for c in &el.children {
        if let Node::Element(e) = c {
            if e.is_w("rPr") {
                return Some((**e).clone());
            }
            if let Some(r) = first_descendant_rpr(e) {
                return Some(r);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// pPr ordering + RTL helpers
// ---------------------------------------------------------------------------

const PPR_ORDER: [&str; 36] = [
    "pStyle",
    "keepNext",
    "keepLines",
    "pageBreakBefore",
    "framePr",
    "widowControl",
    "numPr",
    "suppressLineNumbers",
    "pBdr",
    "shd",
    "tabs",
    "suppressAutoHyphens",
    "kinsoku",
    "wordWrap",
    "overflowPunct",
    "topLinePunct",
    "autoSpaceDE",
    "autoSpaceDN",
    "bidi",
    "adjustRightInd",
    "snapToGrid",
    "spacing",
    "ind",
    "contextualSpacing",
    "mirrorIndents",
    "suppressOverlap",
    "jc",
    "textDirection",
    "textAlignment",
    "textboxTightWrap",
    "outlineLvl",
    "divId",
    "cnfStyle",
    "rPr",
    "sectPr",
    "pPrChange",
];

fn ppr_rank2(local: &str) -> i64 {
    // known: idx*2 ; unknown: rPr_rank - 1  (rPr idx = 33 -> 65)
    match PPR_ORDER.iter().position(|&t| t == local) {
        Some(i) => (i as i64) * 2,
        None => 65,
    }
}

fn order_ppr_children(ppr: &mut Element) {
    let old = std::mem::take(&mut ppr.children);
    let mut elems: Vec<Element> = Vec::new();
    let mut template: Vec<Option<Node>> = Vec::with_capacity(old.len());
    for node in old {
        match node {
            Node::Element(e) => {
                template.push(None);
                elems.push(*e);
            }
            t @ Node::Text(_) => template.push(Some(t)),
        }
    }
    let mut indexed: Vec<(i64, usize, Element)> = elems
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            (
                if e.name.uri == W_NS {
                    ppr_rank2(&e.name.local)
                } else {
                    65
                },
                i,
                e,
            )
        })
        .collect();
    indexed.sort_by_key(|(r, i, _)| (*r, *i));
    let mut sorted = indexed.into_iter().map(|(_, _, e)| e).peekable();
    let mut out: Vec<Node> = Vec::with_capacity(template.len());
    for slot in template {
        match slot {
            Some(t) => out.push(t),
            None => {
                if let Some(e) = sorted.next() {
                    out.push(Node::Element(Box::new(e)));
                }
            }
        }
    }
    ppr.children = out;
}

fn is_on(flag: &Element) -> bool {
    !matches!(
        get_w_attr(flag, "val").unwrap_or("1"),
        "0" | "false" | "off"
    )
}

fn style_is_rtl(styles: Option<&Element>, style_id: Option<&str>) -> bool {
    let Some(styles) = styles else { return false };
    let para_styles: Vec<&Element> = elem_children(styles)
        .into_iter()
        .filter(|s| s.is_w("style") && get_w_attr(s, "type") == Some("paragraph"))
        .collect();
    let lookup = |id: Option<&str>| -> Option<&Element> {
        para_styles
            .iter()
            .copied()
            .find(|s| get_w_attr(s, "styleId") == id)
    };
    let mut style = lookup(style_id);
    if style.is_none() {
        style = para_styles
            .iter()
            .copied()
            .find(|s| matches!(get_w_attr(s, "default"), Some("1" | "true" | "on")));
    }
    let mut seen: HashSet<*const Element> = HashSet::new();
    while let Some(st) = style {
        if !seen.insert(st as *const Element) {
            break;
        }
        if let Some(flag) = find_path(st, &["pPr", "bidi"]) {
            return is_on(flag);
        }
        let parent_val = find_child(st, "basedOn").and_then(|b| get_w_attr(b, "val"));
        style = match parent_val {
            Some(v) => lookup(Some(v)),
            None => None,
        };
    }
    match find_path(styles, &["docDefaults", "pPrDefault", "pPr", "bidi"]) {
        Some(flag) => is_on(flag),
        None => false,
    }
}

fn make_ppr_rtl(ppr: &mut Element, styles: Option<&Element>) {
    let bidi_on = find_child(ppr, "bidi").map_or(false, is_on);
    if bidi_on {
        return;
    }
    let pstyle_val =
        find_child(ppr, "pStyle").and_then(|p| get_w_attr(p, "val").map(|s| s.to_string()));
    let bidi_exists = find_child(ppr, "bidi").is_some();
    let already_rtl = !bidi_exists && style_is_rtl(styles, pstyle_val.as_deref());
    if !bidi_exists {
        ppr.children
            .push(Node::Element(Box::new(Element::w("bidi"))));
    } else if let Some(bidi) = find_child_mut(ppr, "bidi") {
        bidi.remove_attr(W_NS, "val");
    }
    if let Some(jc) = find_child_mut(ppr, "jc") {
        if !already_rtl {
            let side = get_w_attr(jc, "val").unwrap_or("").to_string();
            let mirrored = match side.as_str() {
                "left" => "right",
                "start" => "end",
                "right" => "left",
                "end" => "start",
                other => other,
            }
            .to_string();
            set_w_attr(jc, "val", &mirrored);
        }
    }
}

fn make_rpr(base_rpr: Option<&Element>, rtl: bool) -> Element {
    let mut rpr = base_rpr.cloned().unwrap_or_else(|| Element::w("rPr"));
    if rtl && find_child(&rpr, "rtl").is_none() {
        let after = ["cs", "em", "lang", "eastAsianLayout", "specVanish", "oMath"];
        let at = elem_children(&rpr)
            .iter()
            .position(|e| e.name.uri == W_NS && after.contains(&e.name.local.as_str()))
            .unwrap_or_else(|| elem_children(&rpr).len());
        insert_element_at(&mut rpr, at, Element::w("rtl"));
    }
    if rtl && find_child(&rpr, "lang").is_none() {
        let mut lang = Element::w("lang");
        set_w_attr(&mut lang, "bidi", "ar-DZ");
        rpr.children.push(Node::Element(Box::new(lang)));
    }
    rpr
}

fn make_field_control_rpr(base_rpr: Option<&Element>) -> Element {
    let mut rpr = base_rpr.cloned().unwrap_or_else(|| Element::w("rPr"));
    for tag in ["rtl", "cs"] {
        if let Some(pos) = rpr
            .children
            .iter()
            .position(|c| matches!(c, Node::Element(e) if e.is_w(tag)))
        {
            rpr.children.remove(pos);
        }
    }
    rpr
}

fn text_run_with_rpr(text: &str, rpr: Option<Element>) -> Element {
    let mut r = Element::w("r");
    if let Some(rpr) = rpr {
        r.children.push(Node::Element(Box::new(rpr)));
    }
    let mut t = Element::w("t");
    set_tnode_text(&mut t, text);
    r.children.push(Node::Element(Box::new(t)));
    r
}

fn make_text_run(text: &str, base_rpr: Option<&Element>) -> Element {
    text_run_with_rpr(text, Some(make_rpr(base_rpr, true)))
}

fn make_ltr_text_run(text: &str, base_rpr: Option<&Element>) -> Element {
    let rpr = match base_rpr {
        Some(base) => {
            let r = make_field_control_rpr(Some(base));
            if elem_children(&r).is_empty() {
                None
            } else {
                Some(r)
            }
        }
        None => None,
    };
    text_run_with_rpr(text, rpr)
}

fn make_fldchar_run(kind: &str, dirty: bool) -> Element {
    let mut r = Element::w("r");
    let mut fc = Element::w("fldChar");
    set_w_attr(&mut fc, "fldCharType", kind);
    if kind == "begin" && dirty {
        set_w_attr(&mut fc, "dirty", "true");
    }
    r.children.push(Node::Element(Box::new(fc)));
    r
}

fn make_instr_run(instr: &str, base_rpr: Option<&Element>) -> Element {
    let mut r = Element::w("r");
    if let Some(base) = base_rpr {
        let rpr = make_field_control_rpr(Some(base));
        if !elem_children(&rpr).is_empty() {
            r.children.push(Node::Element(Box::new(rpr)));
        }
    }
    let mut it = Element::w("instrText");
    it.set_attr(XML_NS, "space", "xml", "preserve");
    it.children = vec![Node::Text(instr.to_string())];
    r.children.push(Node::Element(Box::new(it)));
    r
}

fn simple_field_runs(
    field_name: &str,
    cached_value: &str,
    base_rpr: Option<&Element>,
    dirty: bool,
) -> Vec<Element> {
    let mut runs = vec![
        make_fldchar_run("begin", dirty),
        make_instr_run(&format!(" {field_name} "), None),
        make_fldchar_run("separate", false),
    ];
    if !cached_value.is_empty() {
        runs.push(make_ltr_text_run(cached_value, base_rpr));
    }
    runs.push(make_fldchar_run("end", false));
    runs
}

#[allow(clippy::too_many_arguments)]
fn if_field_runs(
    left_field: &str,
    op: &str,
    right_spec: &str,
    true_text: &str,
    false_text: &str,
    cached_value: &str,
    base_rpr: Option<&Element>,
    true_is_page_field: bool,
) -> Vec<Element> {
    let mut runs = vec![
        make_fldchar_run("begin", true),
        make_instr_run(" IF ", None),
    ];
    runs.extend(simple_field_runs(left_field, "1", base_rpr, false));
    runs.push(make_instr_run(&format!(" {op} "), None));
    if right_spec == "NUMPAGES" {
        runs.extend(simple_field_runs("NUMPAGES", "1", base_rpr, false));
        runs.push(make_instr_run(
            &format!(" \"{true_text}\" \"{false_text}\" "),
            base_rpr,
        ));
    } else if true_is_page_field {
        runs.push(make_instr_run(&format!("{right_spec} \""), None));
        runs.extend(simple_field_runs("PAGE", "1", base_rpr, false));
        runs.push(make_instr_run(&format!("\" \"{false_text}\" "), None));
    } else {
        runs.push(make_instr_run(
            &format!("{right_spec} \"{true_text}\" \"{false_text}\" "),
            base_rpr,
        ));
    }
    runs.push(make_fldchar_run("separate", false));
    if !cached_value.is_empty() {
        runs.push(make_text_run(cached_value, base_rpr));
    }
    runs.push(make_fldchar_run("end", false));
    runs
}

/// Build real OOXML runs for dynamic Arabic feminine ordinal pagination.
pub fn build_pagination_runs(max_pages: usize, base_rpr: Option<&Element>) -> Result<Vec<Element>> {
    if max_pages < 1 {
        return Err(msg("max_pages يجب أن يكون عددًا صحيحًا موجبًا"));
    }
    let max_supported = 999i64.max(max_pages as i64);
    let mut runs: Vec<Element> = vec![make_text_run("الصفحة ", base_rpr)];
    for page_num in 1..=max_pages {
        let ordinal = matn_arabic::page_ordinal_feminine_with_max(page_num as i64, max_supported)
            .map_err(|e| msg(e.0))?;
        let cached = if page_num == 1 { ordinal.as_str() } else { "" };
        runs.extend(if_field_runs(
            "PAGE",
            "=",
            &page_num.to_string(),
            &ordinal,
            "",
            cached,
            base_rpr,
            false,
        ));
    }
    runs.extend(if_field_runs(
        "PAGE",
        ">",
        &max_pages.to_string(),
        "",
        "",
        "",
        base_rpr,
        true,
    ));
    runs.push(make_text_run(" ", base_rpr));
    runs.extend(if_field_runs(
        "PAGE",
        "<",
        "NUMPAGES",
        "../..",
        "والأخيرة",
        "والأخيرة",
        base_rpr,
        false,
    ));
    Ok(runs)
}

/// Create a schema-ordered RTL paragraph with the dynamic pagination fields.
pub fn build_pagination_paragraph(
    max_pages: usize,
    base_ppr: Option<&Element>,
    base_rpr: Option<&Element>,
) -> Result<Element> {
    let mut p = Element::w("p");
    let mut ppr = base_ppr.cloned().unwrap_or_else(|| Element::w("pPr"));
    make_ppr_rtl(&mut ppr, None);
    if base_ppr.is_none() {
        let mut jc = Element::w("jc");
        set_w_attr(&mut jc, "val", "center");
        ppr.children.push(Node::Element(Box::new(jc)));
    }
    order_ppr_children(&mut ppr);
    p.children.push(Node::Element(Box::new(ppr)));
    for run in build_pagination_runs(max_pages, base_rpr)? {
        p.children.push(Node::Element(Box::new(run)));
    }
    Ok(p)
}

// ---------------------------------------------------------------------------
// OOXML field AST parser & deterministic evaluator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum FieldItem {
    Text(String),
    Field(Vec<FieldItem>),
}

struct Frame {
    instr: Vec<FieldItem>,
    result: Vec<FieldItem>,
    phase_result: bool,
}

fn parse_field_tokens(nodes: &[(String, String)]) -> (Vec<FieldItem>, usize) {
    let mut root_items: Vec<FieldItem> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut max_depth = 0usize;
    for (kind, value) in nodes {
        match kind.as_str() {
            "begin" => {
                stack.push(Frame {
                    instr: Vec::new(),
                    result: Vec::new(),
                    phase_result: false,
                });
                max_depth = max_depth.max(stack.len());
            }
            "separate" => {
                if let Some(top) = stack.last_mut() {
                    top.phase_result = true;
                }
            }
            "end" => {
                if let Some(done) = stack.pop() {
                    let node = FieldItem::Field(done.instr);
                    if let Some(top) = stack.last_mut() {
                        if top.phase_result {
                            top.result.push(node);
                        } else {
                            top.instr.push(node);
                        }
                    } else {
                        root_items.push(node);
                    }
                }
            }
            "instr" => {
                if let Some(top) = stack.last_mut() {
                    if !top.phase_result {
                        top.instr.push(FieldItem::Text(value.clone()));
                    }
                }
            }
            "text" => {
                if let Some(top) = stack.last_mut() {
                    if top.phase_result {
                        top.result.push(FieldItem::Text(value.clone()));
                    }
                } else {
                    root_items.push(FieldItem::Text(value.clone()));
                }
            }
            _ => {}
        }
    }
    (root_items, max_depth)
}

fn is_simple_field(upper: &str, name: &str) -> bool {
    if upper == name {
        return true;
    }
    let Some(rest) = upper.strip_prefix(name) else {
        return false;
    };
    // (?:\s+\\.*)? : at least one whitespace, then a backslash, then anything but newline
    let mut saw_ws = false;
    let mut backslash_after: Option<&str> = None;
    for (idx, c) in rest.char_indices() {
        if c.is_whitespace() {
            saw_ws = true;
        } else {
            backslash_after = Some(&rest[idx..]);
            break;
        }
    }
    match backslash_after {
        Some(tail) if saw_ws && tail.starts_with('\\') => !tail[1..].contains('\n'),
        _ => false,
    }
}

fn digit_value(c: char) -> Option<i64> {
    match c {
        '0'..='9' => Some(c as i64 - '0' as i64),
        '\u{0660}'..='\u{0669}' => Some(c as i64 - 0x0660),
        '\u{06F0}'..='\u{06F9}' => Some(c as i64 - 0x06F0),
        _ => None,
    }
}

/// Parse `^IF\s+(-?\d+)\s*(op)\s*(-?\d+)\s+"([^"]*)"\s+"([^"]*)"$` (case-insensitive IF).
fn parse_if_expr(expr: &str) -> Option<(i64, String, i64, String, String)> {
    let ch: Vec<char> = expr.chars().collect();
    let n = ch.len();
    let mut i = 0usize;
    let eat_ci = |i: &mut usize, word: &str| -> bool {
        for w in word.chars() {
            if *i >= n || !ch[*i].eq_ignore_ascii_case(&w) {
                return false;
            }
            *i += 1;
        }
        true
    };
    let skip_ws = |i: &mut usize| {
        while *i < n && ch[*i].is_whitespace() {
            *i += 1;
        }
    };
    let skip_ws1 = |i: &mut usize| -> bool {
        let start = *i;
        skip_ws(i);
        *i > start
    };
    let parse_int = |i: &mut usize| -> Option<i64> {
        let mut neg = false;
        if *i < n && ch[*i] == '-' {
            neg = true;
            *i += 1;
        }
        let start = *i;
        let mut val: i64 = 0;
        while *i < n {
            match digit_value(ch[*i]) {
                Some(d) => {
                    val = val * 10 + d;
                    *i += 1;
                }
                None => break,
            }
        }
        if *i == start {
            return None;
        }
        Some(if neg { -val } else { val })
    };
    let parse_quoted = |i: &mut usize| -> Option<String> {
        if *i >= n || ch[*i] != '"' {
            return None;
        }
        *i += 1;
        let start = *i;
        while *i < n && ch[*i] != '"' {
            *i += 1;
        }
        if *i >= n {
            return None;
        }
        let s: String = ch[start..*i].iter().collect();
        *i += 1;
        Some(s)
    };

    if !eat_ci(&mut i, "IF") {
        return None;
    }
    if !skip_ws1(&mut i) {
        return None;
    }
    let left = parse_int(&mut i)?;
    skip_ws(&mut i);
    let op: String = if ch[i..].starts_with(&['<', '=']) {
        i += 2;
        "<=".into()
    } else if ch[i..].starts_with(&['>', '=']) {
        i += 2;
        ">=".into()
    } else if ch[i..].starts_with(&['<', '>']) {
        i += 2;
        "<>".into()
    } else if ch[i..].starts_with(&['!', '=']) {
        i += 2;
        "!=".into()
    } else if i < n && ch[i] == '=' {
        i += 1;
        "=".into()
    } else if i < n && ch[i] == '<' {
        i += 1;
        "<".into()
    } else if i < n && ch[i] == '>' {
        i += 1;
        ">".into()
    } else {
        return None;
    };
    skip_ws(&mut i);
    let right = parse_int(&mut i)?;
    if !skip_ws1(&mut i) {
        return None;
    }
    let t_val = parse_quoted(&mut i)?;
    if !skip_ws1(&mut i) {
        return None;
    }
    let f_val = parse_quoted(&mut i)?;
    if i != n {
        return None;
    }
    Some((left, op, right, t_val, f_val))
}

fn eval_instr_items(items: &[FieldItem], page: i64, numpages: i64) -> String {
    let mut parts: Vec<String> = Vec::new();
    for item in items {
        match item {
            FieldItem::Text(s) => parts.push(s.clone()),
            FieldItem::Field(inner) => parts.push(eval_instr_items(inner, page, numpages)),
        }
    }
    let expr = parts.concat();
    let expr = expr.trim().to_string();
    let upper = expr.to_uppercase();
    if is_simple_field(&upper, "PAGE") {
        return page.to_string();
    }
    if is_simple_field(&upper, "NUMPAGES") {
        return numpages.to_string();
    }
    if let Some((left, op, right, t_val, f_val)) = parse_if_expr(&expr) {
        let matched = match op.as_str() {
            "=" => left == right,
            "<>" | "!=" => left != right,
            "<" => left < right,
            "<=" => left <= right,
            ">" => left > right,
            ">=" => left >= right,
            _ => false,
        };
        return if matched { t_val } else { f_val };
    }
    String::new()
}

fn paragraph_field_stream(p: &Element) -> Vec<(String, String)> {
    let mut stream: Vec<(String, String)> = Vec::new();
    for r in elem_children(p).into_iter().filter(|c| c.is_w("r")) {
        for child in elem_children(r) {
            if child.is_w("fldChar") {
                let ftype = get_w_attr(child, "fldCharType").unwrap_or("");
                if ["begin", "separate", "end"].contains(&ftype) {
                    stream.push((ftype.to_string(), String::new()));
                }
            } else if child.is_w("instrText") {
                stream.push(("instr".to_string(), child.text_content()));
            } else if child.is_w("t") {
                stream.push(("text".to_string(), child.text_content()));
            }
        }
    }
    stream
}

/// Evaluate all real OOXML Word fields inside `paragraph` for `(page, numpages)`.
pub fn evaluate_word_fields(paragraph: &Element, page: i64, numpages: i64) -> String {
    let (parsed, _depth) = parse_field_tokens(&paragraph_field_stream(paragraph));
    let mut out: Vec<String> = Vec::new();
    for item in &parsed {
        match item {
            FieldItem::Text(s) => out.push(s.clone()),
            FieldItem::Field(inner) => out.push(eval_instr_items(inner, page, numpages)),
        }
    }
    out.concat()
}

/// Maximum nested Word field depth in `paragraph`.
pub fn field_nesting_depth(paragraph: &Element) -> usize {
    let (_parsed, depth) = parse_field_tokens(&paragraph_field_stream(paragraph));
    depth
}

// ---------------------------------------------------------------------------
// OPC helpers (docx_package.ensure_part) over an ordered file list
// ---------------------------------------------------------------------------

type FileList = Vec<(String, Vec<u8>)>;

fn files_get<'a>(files: &'a FileList, name: &str) -> Option<&'a [u8]> {
    files
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, d)| d.as_slice())
}

fn files_set(files: &mut FileList, name: &str, data: Vec<u8>) {
    if let Some(slot) = files.iter_mut().find(|(n, _)| n == name) {
        slot.1 = data;
    } else {
        files.push((name.to_string(), data));
    }
}

fn quoteattr(value: &str) -> String {
    let escaped = value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    if escaped.contains('"') && !escaped.contains('\'') {
        format!("'{escaped}'")
    } else {
        format!("\"{}\"", escaped.replace('"', "&quot;"))
    }
}

fn append_child(xml: &[u8], root: &str, child: &str) -> Result<Vec<u8>> {
    let text_full = String::from_utf8_lossy(xml).into_owned();
    let text = text_full.strip_prefix('\u{feff}').unwrap_or(&text_full);
    let closing = format!("</{root}>");
    if let Some(at) = text.rfind(&closing) {
        let mut out = String::with_capacity(text.len() + child.len());
        out.push_str(&text[..at]);
        out.push_str(child);
        out.push_str(&text[at..]);
        return Ok(out.into_bytes());
    }
    // self-closing root at end: <root attrs/> with optional trailing ws
    let trimmed = text.trim_end();
    if trimmed.ends_with("/>") {
        let inner_tag = &trimmed[..trimmed.len() - 2];
        let needle = format!("<{root}");
        let mut search_from = 0usize;
        while let Some(rel) = inner_tag[search_from..].find(&needle) {
            let at = search_from + rel;
            let after = at + needle.len();
            let boundary_ok = inner_tag[after..]
                .chars()
                .next()
                .map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
            if boundary_ok {
                let attrs = inner_tag[after..].trim_end();
                let mut out = String::new();
                out.push_str(&inner_tag[..at]);
                out.push('<');
                out.push_str(root);
                out.push_str(attrs);
                out.push('>');
                out.push_str(child);
                out.push_str(&closing);
                return Ok(out.into_bytes());
            }
            search_from = at + needle.len();
        }
    }
    Err(msg(format!("unexpected {root} part layout")))
}

fn ensure_part(files: &mut FileList, name: &str, payload: Vec<u8>, kind: &str) -> Result<String> {
    files_set(files, &format!("word/{name}"), payload);
    let part_name = format!("/word/{name}");

    let ct_name = "[Content_Types].xml";
    let types_bytes = files_get(files, ct_name)
        .map(|b| b.to_vec())
        .ok_or_else(|| msg(format!("missing part: {ct_name}")))?;
    let types_doc = parse_xml(&types_bytes)?;
    let has_override = elem_children(&types_doc.root).iter().any(|el| {
        el.name.uri == CT_NS
            && el.name.local == "Override"
            && el.get_attr("", "PartName") == Some(part_name.as_str())
    });
    if !has_override {
        let child = format!(
            "<Override PartName={} ContentType=\"{WML_CONTENT_TYPE}.{kind}+xml\"/>",
            quoteattr(&part_name)
        );
        let new_ct = append_child(&types_bytes, "Types", &child)?;
        files_set(files, ct_name, new_ct);
    }

    let rels_name = "word/_rels/document.xml.rels";
    if files_get(files, rels_name).is_none() {
        let stub = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"{REL_NS}\"></Relationships>"
        )
        .into_bytes();
        files_set(files, rels_name, stub);
    }
    let rels_bytes = files_get(files, rels_name).unwrap().to_vec();
    let rels_doc = parse_xml(&rels_bytes)?;
    let rels: Vec<(String, String)> = elem_children(&rels_doc.root)
        .iter()
        .filter(|el| el.name.uri == REL_NS && el.name.local == "Relationship")
        .map(|el| {
            (
                el.get_attr("", "Id").unwrap_or("").to_string(),
                el.get_attr("", "Target").unwrap_or("").to_string(),
            )
        })
        .collect();
    for (id, target) in &rels {
        if target == name || target == &part_name {
            return Ok(id.clone());
        }
    }
    let taken: HashSet<&str> = rels.iter().map(|(id, _)| id.as_str()).collect();
    let mut number = 1usize;
    while taken.contains(format!("rIdMatn{number}").as_str()) {
        number += 1;
    }
    let rel_id = format!("rIdMatn{number}");
    let child = format!(
        "<Relationship Id=\"{rel_id}\" Type=\"{R_NS}/{kind}\" Target={}/>",
        quoteattr(name)
    );
    let new_rels = append_child(&rels_bytes, "Relationships", &child)?;
    files_set(files, rels_name, new_rels);
    Ok(rel_id)
}

// ---------------------------------------------------------------------------
// layout inspector
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefInfo {
    pub ref_type: String,
    pub rid: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionInfo {
    pub index: usize,
    pub different_first_page: bool,
    pub pg_num_start: Option<String>,
    pub continuous_numbering: bool,
    pub headers: Vec<RefInfo>,
    pub footers: Vec<RefInfo>,
    pub inherits_previous_footer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FooterInfo {
    pub part: String,
    pub text: String,
    pub has_page_field: bool,
    pub has_numpages_field: bool,
    pub has_arabic_ordinal_if: bool,
    pub tabs: usize,
    pub tab_stops: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutInfo {
    pub section_count: usize,
    pub sections: Vec<SectionInfo>,
    pub has_footer: bool,
    pub footers: Vec<FooterInfo>,
    pub update_fields_on_open: bool,
    pub document_tabs: usize,
    pub document_tab_stops: usize,
    pub document_line_breaks: usize,
    pub document_fields: usize,
}

fn is_footer_part(name: &str) -> bool {
    // ^word/footer\d*\.xml$
    let Some(core) = name
        .strip_prefix("word/footer")
        .and_then(|r| r.strip_suffix(".xml"))
    else {
        return false;
    };
    core.bytes().all(|b| b.is_ascii_digit())
}

fn read_rels_map(data: Option<&[u8]>) -> Result<Vec<(String, String, String)>> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    let Some(data) = data else { return Ok(out) };
    let doc = parse_xml(data)?;
    for el in elem_children(&doc.root) {
        if el.name.uri == REL_NS && el.name.local == "Relationship" {
            let id = el.get_attr("", "Id").unwrap_or("");
            if !id.is_empty() {
                out.push((
                    id.to_string(),
                    el.get_attr("", "Type").unwrap_or("").to_string(),
                    el.get_attr("", "Target").unwrap_or("").to_string(),
                ));
            }
        }
    }
    Ok(out)
}

fn part_data<'a>(entries: &'a [ZipEntry], name: &str) -> Result<Option<Vec<u8>>> {
    match entries.iter().find(|e| e.name == name) {
        Some(e) => Ok(Some(zip_entry_data(e)?)),
        None => Ok(None),
    }
}

/// Audit sections, headers/footers, Different First Page, tabs, and fields.
pub fn inspect_template_layout(docx_bytes: &[u8]) -> Result<LayoutInfo> {
    let entries = zip_read_entries(docx_bytes)?;
    let doc_data = part_data(&entries, "word/document.xml")?
        .ok_or_else(|| msg("missing part: word/document.xml"))?;
    let doc_root = parse_xml(&doc_data)?.root;
    let rels = read_rels_map(part_data(&entries, "word/_rels/document.xml.rels")?.as_deref())?;
    let rel_target = |rid: &str| -> String {
        rels.iter()
            .find(|(id, _, _)| id == rid)
            .map(|(_, _, t)| t.clone())
            .unwrap_or_default()
    };

    let mut sects: Vec<&Element> = Vec::new();
    iter_descendants(&doc_root, "sectPr", &mut sects);
    let mut sections: Vec<SectionInfo> = Vec::new();
    for (i, sp) in sects.iter().enumerate() {
        let pg_num_start = find_child(sp, "pgNumType")
            .and_then(|e| get_w_attr(e, "start"))
            .map(|s| s.to_string());
        let make_refs = |refs: Vec<&Element>| -> Vec<RefInfo> {
            refs.iter()
                .map(|fr| {
                    let rid = fr.get_attr(R_NS, "id").unwrap_or("").to_string();
                    RefInfo {
                        ref_type: get_w_attr(fr, "type").unwrap_or("default").to_string(),
                        target: rel_target(&rid),
                        rid,
                    }
                })
                .collect()
        };
        let footer_refs = make_refs(
            elem_children(sp)
                .into_iter()
                .filter(|c| c.is_w("footerReference"))
                .collect(),
        );
        let header_refs = make_refs(
            elem_children(sp)
                .into_iter()
                .filter(|c| c.is_w("headerReference"))
                .collect(),
        );
        sections.push(SectionInfo {
            index: i + 1,
            different_first_page: find_child(sp, "titlePg").is_some(),
            continuous_numbering: pg_num_start.is_none(),
            inherits_previous_footer: i + 1 > 1 && footer_refs.is_empty(),
            footers: footer_refs,
            headers: header_refs,
            pg_num_start,
        });
    }

    let mut footer_names: Vec<&str> = entries
        .iter()
        .map(|e| e.name.as_str())
        .filter(|n| is_footer_part(n))
        .collect();
    footer_names.sort();
    let mut footers: Vec<FooterInfo> = Vec::new();
    for fname in footer_names {
        let data = part_data(&entries, fname)?.unwrap_or_default();
        let froot = parse_xml(&data)?.root;
        let mut instr_els: Vec<&Element> = Vec::new();
        iter_descendants(&froot, "instrText", &mut instr_els);
        let instrs: Vec<String> = instr_els
            .iter()
            .map(|el| itertext(el).trim().to_string())
            .collect();
        let joined_instr = instrs.concat();
        footers.push(FooterInfo {
            part: fname.to_string(),
            text: subtree_text(&froot),
            has_page_field: instrs.iter().any(|i| i.to_uppercase().contains("PAGE")),
            has_numpages_field: instrs.iter().any(|i| i.to_uppercase().contains("NUMPAGES")),
            has_arabic_ordinal_if: joined_instr.contains("الأولى")
                && joined_instr.contains("والأخيرة"),
            tabs: count_descendants(&froot, "tab"),
            tab_stops: count_descendants(&froot, "tabs"),
        });
    }

    let mut update_fields = false;
    if let Some(sdata) = part_data(&entries, "word/settings.xml")? {
        let sroot = parse_xml(&sdata)?.root;
        if let Some(uf) = find_child(&sroot, "updateFields") {
            let val = get_w_attr(uf, "val").unwrap_or("true").to_lowercase();
            update_fields = ["true", "1", "on"].contains(&val.as_str());
        }
    }

    Ok(LayoutInfo {
        section_count: sections.len(),
        has_footer: !footers.is_empty(),
        document_tabs: count_descendants(&doc_root, "tab"),
        document_tab_stops: count_descendants(&doc_root, "tabs"),
        document_line_breaks: count_descendants(&doc_root, "br"),
        document_fields: count_descendants(&doc_root, "fldChar")
            + count_descendants(&doc_root, "fldSimple"),
        sections,
        footers,
        update_fields_on_open: update_fields,
    })
}

// ---------------------------------------------------------------------------
// settings updateFields
// ---------------------------------------------------------------------------

const AFTER_UPDATE_FIELDS: [&str; 20] = [
    "hdrShapeDefaults",
    "footnotePr",
    "endnotePr",
    "compat",
    "docVars",
    "rsids",
    "attachedSchema",
    "themeFontLang",
    "clrSchemeMapping",
    "doNotIncludeSubdocsInStats",
    "doNotAutoCompressPictures",
    "forceUpgrade",
    "captions",
    "readModeInkLockDown",
    "smartTagType",
    "schemaLibrary",
    "shapeDefaults",
    "doNotEmbedSmartTags",
    "decimalSymbol",
    "listSeparator",
];

fn ensure_update_fields_setting(settings_bytes: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut doc = match settings_bytes {
        Some(b) => parse_xml(b)?,
        None => ParsedDoc {
            root: Element::w("settings"),
            root_decls: Vec::new(),
        },
    };
    if find_child(&doc.root, "updateFields").is_none() {
        let elems = elem_children(&doc.root);
        let at = elems
            .iter()
            .position(|el| {
                (el.name.uri == W_NS && AFTER_UPDATE_FIELDS.contains(&el.name.local.as_str()))
                    || el.name.uri != W_NS
            })
            .unwrap_or(elems.len());
        insert_element_at(&mut doc.root, at, Element::w("updateFields"));
    }
    if let Some(uf) = find_child_mut(&mut doc.root, "updateFields") {
        set_w_attr(uf, "val", "true");
    }
    Ok(serialize_xml(&doc))
}

// ---------------------------------------------------------------------------
// tiny matchers (hand ports of the reference regexes)
// ---------------------------------------------------------------------------

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn chars_of(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn starts_with_at(hay: &[char], at: usize, word: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    at + w.len() <= hay.len() && hay[at..at + w.len()] == w[..]
}

fn starts_with_ci_at(hay: &[char], at: usize, word: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    if at + w.len() > hay.len() {
        return false;
    }
    hay[at..at + w.len()]
        .iter()
        .zip(w.iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn skip_ws_fwd(ch: &[char], mut i: usize) -> usize {
    while i < ch.len() && ch[i].is_whitespace() {
        i += 1;
    }
    i
}

fn skip_ws_bwd(ch: &[char], mut i: usize) -> usize {
    while i > 0 && ch[i - 1].is_whitespace() {
        i -= 1;
    }
    i
}

/// `^\s*(PAGE|NUMPAGES)(?![A-Z])` case-insensitive -> name upper.
fn page_instr_name(instr: &str) -> Option<&'static str> {
    let ch = chars_of(instr);
    let i = skip_ws_fwd(&ch, 0);
    for (word, name) in [("NUMPAGES", "NUMPAGES"), ("PAGE", "PAGE")] {
        if starts_with_ci_at(&ch, i, word) {
            let after = i + word.len();
            if after >= ch.len() || !ch[after].is_ascii_alphabetic() {
                return Some(name);
            }
            return None;
        }
    }
    None
}

fn between_trailing_ok(ch: &[char], from: usize) -> bool {
    ch[from..]
        .iter()
        .all(|&c| c.is_whitespace() || matches!(c, '.' | '/' | '\\' | '|' | '-'))
}

/// `\s*(?:من(?:\s+أصل)?|of|sur|de)?[\s./\\|-]*` fullmatch.
fn between_fullmatch(s: &str) -> bool {
    let ch = chars_of(s);
    let i = skip_ws_fwd(&ch, 0);
    let group_end: Option<usize> = if starts_with_at(&ch, i, "من") {
        let j = i + 2;
        let k = skip_ws_fwd(&ch, j);
        if k > j && starts_with_at(&ch, k, "أصل") {
            Some(k + 3)
        } else {
            Some(j)
        }
    } else if starts_with_ci_at(&ch, i, "of") {
        Some(i + 2)
    } else if starts_with_ci_at(&ch, i, "sur") {
        Some(i + 3)
    } else if starts_with_ci_at(&ch, i, "de") {
        Some(i + 2)
    } else {
        None
    };
    if let Some(ge) = group_end {
        if between_trailing_ok(&ch, ge) {
            return true;
        }
    }
    between_trailing_ok(&ch, i)
}

/// `\s*(?:صفحات|صفحة|pages?)(?!\w)` search -> char span.
fn after_search(s: &str) -> Option<(usize, usize)> {
    let ch = chars_of(s);
    for start in 0..=ch.len() {
        let i = skip_ws_fwd(&ch, start);
        for word in ["صفحات", "صفحة"] {
            if starts_with_at(&ch, i, word) {
                let end = i + word.chars().count();
                if end >= ch.len() || !is_word_char(ch[end]) {
                    return Some((start, end));
                }
            }
        }
        for word in ["pages", "page"] {
            if starts_with_ci_at(&ch, i, word) {
                let end = i + word.len();
                if end >= ch.len() || !is_word_char(ch[end]) {
                    return Some((start, end));
                }
            }
        }
        if i >= ch.len() {
            break;
        }
    }
    None
}

fn word_ending_at(ch: &[char], pos: usize) -> Option<usize> {
    // (?:ال)?صفحة | page(ci) ending exactly at pos; returns start index.
    for word in ["الصفحة", "صفحة"] {
        let wl = word.chars().count();
        if pos >= wl && starts_with_at(ch, pos - wl, word) {
            return Some(pos - wl);
        }
    }
    if pos >= 4 && starts_with_ci_at(ch, pos - 4, "page") {
        return Some(pos - 4);
    }
    None
}

/// `(?<!\w)(?:(?:ال)?صفحة(?:\s+رقم)?|page)\s*:?\s*$` search -> char span.
fn before_search(s: &str) -> Option<(usize, usize)> {
    let ch = chars_of(s);
    let len = ch.len();
    let mut i = skip_ws_bwd(&ch, len);
    if i > 0 && ch[i - 1] == ':' {
        i -= 1;
        i = skip_ws_bwd(&ch, i);
    }
    let try_word = |endpos: usize, arabic_only: bool| -> Option<(usize, usize)> {
        let start = if arabic_only {
            // the (?:\s+رقم)? suffix belongs to the صفحة branch only, not `page`
            let mut found = None;
            for word in ["الصفحة", "صفحة"] {
                let wl = word.chars().count();
                if endpos >= wl && starts_with_at(&ch, endpos - wl, word) {
                    found = Some(endpos - wl);
                    break;
                }
            }
            found?
        } else {
            word_ending_at(&ch, endpos)?
        };
        if start == 0 || !is_word_char(ch[start - 1]) {
            Some((start, len))
        } else {
            None
        }
    };
    // optional (?:\s+رقم) after صفحة
    if i >= 3 && starts_with_at(&ch, i - 3, "رقم") {
        let j = i - 3;
        let k = skip_ws_bwd(&ch, j);
        if k < j {
            if let Some(m) = try_word(k, true) {
                return Some(m);
            }
        }
    }
    try_word(i, false)
}

// ---------------------------------------------------------------------------
// footer field replacement
// ---------------------------------------------------------------------------

fn split_field_runs(container: &mut Element) {
    let old = std::mem::take(&mut container.children);
    let mut out: Vec<Node> = Vec::with_capacity(old.len());
    for node in old {
        let Node::Element(run) = node else {
            out.push(node);
            continue;
        };
        if !run.is_w("r") {
            out.push(Node::Element(run));
            continue;
        }
        let run_attrs = run.attrs.clone();
        let run_decls = run.decls.clone();
        let mut rpr: Option<Element> = None;
        let mut nodes: Vec<Element> = Vec::new();
        for c in run.children {
            if let Node::Element(e) = c {
                if e.is_w("rPr") {
                    if rpr.is_none() {
                        rpr = Some(*e);
                    }
                } else {
                    nodes.push(*e);
                }
            }
            // text nodes inside a run are dropped, as in the reference
        }
        if nodes.len() < 2 || !nodes.iter().any(|e| e.is_w("fldChar")) {
            let mut restored = Element::w("r");
            restored.attrs = run_attrs;
            restored.decls = run_decls;
            if let Some(r) = rpr {
                restored.children.push(Node::Element(Box::new(r)));
            }
            for n in nodes {
                restored.children.push(Node::Element(Box::new(n)));
            }
            out.push(Node::Element(Box::new(restored)));
            continue;
        }
        for n in nodes {
            let mut piece = Element::w("r");
            piece.attrs = run_attrs.clone();
            piece.decls = run_decls.clone();
            if let Some(r) = &rpr {
                piece.children.push(Node::Element(Box::new(r.clone())));
            }
            piece.children.push(Node::Element(Box::new(n)));
            out.push(Node::Element(Box::new(piece)));
        }
    }
    container.children = out;
}

/// Outermost fields as (own instruction, element indices); None if unbalanced.
fn top_level_fields(container: &Element) -> Option<Vec<(String, Vec<usize>)>> {
    let elems = elem_children(container);
    let mut fields: Vec<(String, Vec<usize>)> = Vec::new();
    let mut depth = 0usize;
    let mut in_instr = false;
    let mut instr = String::new();
    let mut members: Vec<usize> = Vec::new();
    for (idx, child) in elems.iter().enumerate() {
        if child.is_w("fldSimple") && depth == 0 {
            fields.push((
                get_w_attr(child, "instr").unwrap_or("").to_string(),
                vec![idx],
            ));
            continue;
        }
        let kind = if child.is_w("r") {
            find_child(child, "fldChar")
                .and_then(|fc| get_w_attr(fc, "fldCharType"))
                .unwrap_or("")
        } else {
            ""
        };
        if kind == "begin" {
            depth += 1;
            if depth == 1 {
                instr = String::new();
                members = Vec::new();
                in_instr = true;
            }
        }
        if depth > 0 {
            members.push(idx);
            if depth == 1 && in_instr {
                let mut found: Vec<&Element> = Vec::new();
                iter_descendants(child, "instrText", &mut found);
                for el in found {
                    instr.push_str(&itertext(el));
                }
            }
        }
        if kind == "separate" && depth == 1 {
            in_instr = false;
        } else if kind == "end" {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            if depth == 0 {
                fields.push((std::mem::take(&mut instr), std::mem::take(&mut members)));
            }
        }
    }
    if depth == 0 {
        Some(fields)
    } else {
        None
    }
}

fn text_runs_from(elems: &[&Element], start: i64, step: i64, limit: usize) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let mut index = start;
    let upper = limit.min(elems.len()) as i64;
    while index >= 0 && index < upper {
        let child = elems[index as usize];
        if child.is_w("r") {
            let ok = elem_children(child).iter().all(|e| {
                e.name.uri == W_NS
                    && ["rPr", "t", "lastRenderedPageBreak"].contains(&e.name.local.as_str())
            });
            if !ok {
                break;
            }
            out.push(index as usize);
        } else if !(child.is_w("proofErr")
            || child.is_w("bookmarkStart")
            || child.is_w("bookmarkEnd"))
        {
            break;
        }
        index += step;
    }
    if step > 0 {
        out
    } else {
        out.reverse();
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StripKind {
    WholeBetween,
    SearchAfter,
    SearchBefore,
}

fn strip_text(container: &mut Element, run_elem_indices: &[usize], kind: StripKind) {
    // resolve (run node idx, t node idx) paths
    let mut paths: Vec<(usize, usize)> = Vec::new();
    let mut seen_elem = 0usize;
    let wanted: HashSet<usize> = run_elem_indices.iter().copied().collect();
    for (node_idx, child) in container.children.iter().enumerate() {
        if let Node::Element(run) = child {
            if wanted.contains(&seen_elem) && run.is_w("r") {
                for (t_node_idx, tn) in run.children.iter().enumerate() {
                    if let Node::Element(t) = tn {
                        if t.is_w("t") {
                            paths.push((node_idx, t_node_idx));
                        }
                    }
                }
            }
            seen_elem += 1;
        }
    }
    if paths.is_empty() {
        return;
    }
    let texts: Vec<String> = paths
        .iter()
        .map(|&(ri, ti)| match &container.children[ri] {
            Node::Element(run) => match &run.children[ti] {
                Node::Element(t) => t.text_content(),
                Node::Text(_) => unreachable!(),
            },
            Node::Text(_) => unreachable!(),
        })
        .collect();
    let joined: String = texts.concat();
    let span = match kind {
        StripKind::WholeBetween => {
            if between_fullmatch(&joined) {
                Some((0usize, joined.chars().count()))
            } else {
                None
            }
        }
        StripKind::SearchAfter => after_search(&joined),
        StripKind::SearchBefore => before_search(&joined),
    };
    let Some((start, end)) = span else { return };
    if end <= start {
        return;
    }
    // delete char span [start, end) across texts
    let mut bounds: Vec<(usize, usize)> = Vec::with_capacity(texts.len());
    let mut cur = 0usize;
    for t in &texts {
        let n = t.chars().count();
        bounds.push((cur, cur + n));
        cur += n;
    }
    let mut new_texts = texts.clone();
    let locate = |pos: usize, bounds: &[(usize, usize)], texts: &[String]| -> (usize, usize) {
        for (idx, &(s, e)) in bounds.iter().enumerate() {
            if (s <= pos && pos < e) || (pos == e && idx == bounds.len() - 1) {
                return (idx, pos - s);
            }
        }
        (bounds.len() - 1, texts[texts.len() - 1].chars().count())
    };
    let (si, soff) = locate(start, &bounds, &texts);
    let (ei, eoff) = locate(end - 1, &bounds, &texts);
    let slice = |s: &str, from: usize, to: usize| -> String {
        s.chars().skip(from).take(to.saturating_sub(from)).collect()
    };
    if si == ei {
        let cur = texts[si].clone();
        new_texts[si] = format!(
            "{}{}",
            slice(&cur, 0, soff),
            slice(&cur, eoff + 1, usize::MAX)
        );
    } else {
        let head = slice(&texts[si], 0, soff);
        new_texts[si] = head;
        for k in (si + 1)..ei {
            new_texts[k] = String::new();
        }
        new_texts[ei] = slice(&texts[ei].clone(), eoff + 1, usize::MAX);
    }
    for (idx, &(ri, ti)) in paths.iter().enumerate() {
        if let Node::Element(run) = &mut container.children[ri] {
            if let Node::Element(t) = &mut run.children[ti] {
                set_tnode_text(t, &new_texts[idx].clone());
            }
        }
    }
}

fn replace_page_fields(container: &mut Element, max_pages: usize) -> Result<bool> {
    let has_ordinal = {
        let mut instrs: Vec<&Element> = Vec::new();
        iter_descendants(container, "instrText", &mut instrs);
        instrs.iter().any(|el| itertext(el).contains("والأخيرة"))
    };
    if has_ordinal {
        return Ok(true);
    }
    split_field_runs(container);
    let fields = top_level_fields(container).unwrap_or_default();
    let numbering: Vec<(&'static str, Vec<usize>)> = fields
        .iter()
        .filter_map(|(instr, members)| page_instr_name(instr).map(|name| (name, members.clone())))
        .collect();
    if !numbering.iter().any(|(name, _)| *name == "PAGE") {
        return Ok(false);
    }

    // Snapshot everything the strips/insertions need BEFORE mutating:
    // raw element pointers stay valid (elements live in Boxes), indices
    // stay valid through text-only strips.
    let (member_ptrs, around_ptrs, base_rpr, betweens, after, before, lead) = {
        let elems: Vec<&Element> = elem_children(container);
        let first = numbering[0].1[0];
        let last = *numbering[numbering.len() - 1].1.last().unwrap();
        let member_ptrs: Vec<*const Element> = numbering
            .iter()
            .flat_map(|(_, members)| members.iter().map(|&mi| elems[mi] as *const Element))
            .collect();
        let mut base_rpr: Option<Element> = None;
        'outer: for (_name, members) in &numbering {
            for &mi in members {
                if let Some(rpr) = first_descendant_rpr(elems[mi]) {
                    base_rpr = Some(rpr);
                    break 'outer;
                }
            }
        }
        let mut betweens: Vec<Vec<usize>> = Vec::new();
        for pair in numbering.windows(2) {
            let left_last = *pair[0].1.last().unwrap();
            let right_first = pair[1].1[0];
            let between = text_runs_from(&elems, (left_last + 1) as i64, 1, right_first);
            if let Some(&b_last) = between.last() {
                if b_last >= right_first.saturating_sub(1) {
                    betweens.push(between);
                }
            }
        }
        let after = text_runs_from(&elems, (last + 1) as i64, 1, elems.len());
        let before = if first == 0 {
            Vec::new()
        } else {
            text_runs_from(&elems, first as i64 - 1, -1, elems.len())
        };
        let lead: String = after
            .iter()
            .flat_map(|&ri| {
                elem_children(elems[ri])
                    .into_iter()
                    .filter(|c| c.is_w("t"))
                    .map(|t| t.text_content())
                    .collect::<Vec<String>>()
            })
            .collect::<Vec<String>>()
            .concat();
        let around_ptrs: Vec<*const Element> = betweens
            .iter()
            .flatten()
            .chain(after.iter())
            .chain(before.iter())
            .map(|&ri| elems[ri] as *const Element)
            .collect();
        (
            member_ptrs,
            around_ptrs,
            base_rpr,
            betweens,
            after,
            before,
            lead,
        )
    };
    let first = numbering[0].1[0];

    for between in &betweens {
        strip_text(container, between, StripKind::WholeBetween);
    }
    if !after.is_empty() && after_search(&lead).is_some() {
        strip_text(container, &after, StripKind::SearchAfter);
    }
    if !before.is_empty() {
        strip_text(container, &before, StripKind::SearchBefore);
    }

    let new_runs = build_pagination_runs(max_pages, base_rpr.as_ref())?;
    for (offset, run) in new_runs.into_iter().enumerate() {
        insert_element_at(container, first + offset, run);
    }
    for ptr in &member_ptrs {
        remove_element_by_ptr(container, *ptr);
    }
    // drop around-runs left empty by the strips (identity-based, as in the reference)
    if !around_ptrs.is_empty() {
        let around_set: HashSet<*const Element> = around_ptrs.iter().copied().collect();
        let mut i = 0usize;
        while i < container.children.len() {
            let remove = match &container.children[i] {
                Node::Element(e) if around_set.contains(&(&**e as *const Element)) => {
                    elem_children(e)
                        .iter()
                        .filter(|c| c.is_w("t"))
                        .all(|t| t.text_content().is_empty())
                }
                _ => false,
            };
            if remove {
                container.children.remove(i);
            } else {
                i += 1;
            }
        }
    }
    Ok(true)
}

fn holds_only_label(p: &Element) -> bool {
    let allowed_run: [&str; 5] = ["rPr", "t", "fldChar", "instrText", "lastRenderedPageBreak"];
    for run in elem_children(p).into_iter().filter(|c| c.is_w("r")) {
        for el in elem_children(run) {
            if !(el.name.uri == W_NS && allowed_run.contains(&el.name.local.as_str())) {
                return false;
            }
        }
    }
    for el in elem_children(p) {
        if !(el.name.uri == W_NS
            && ["pPr", "r", "proofErr", "bookmarkStart", "bookmarkEnd"]
                .contains(&el.name.local.as_str()))
        {
            return false;
        }
    }
    evaluate_word_fields(p, 1, 1).trim() == matn_arabic::format_page_label(1, 1).unwrap_or_default()
}

fn elem_at_path_mut<'a>(root: &'a mut Element, path: &[usize]) -> &'a mut Element {
    let mut cur = root;
    for &idx in path {
        cur = match &mut cur.children[idx] {
            Node::Element(e) => &mut **e,
            Node::Text(_) => unreachable!("paths only address elements"),
        };
    }
    cur
}

fn replace_footer_pagination(
    footer_bytes: &[u8],
    max_pages: usize,
    styles: Option<&Element>,
) -> Result<(Vec<u8>, bool)> {
    fn visit(
        el: &mut Element,
        styles: Option<&Element>,
        max_pages: usize,
        replaced: &mut bool,
    ) -> Result<()> {
        if el.is_w("p") {
            // container = the paragraph itself
            let is_p_container = replace_page_fields(el, max_pages)?;
            if is_p_container {
                *replaced = true;
                if holds_only_label(el) {
                    if find_child(el, "pPr").is_none() {
                        insert_element_at(el, 0, Element::w("pPr"));
                    }
                    let ppr = find_child_mut(el, "pPr").unwrap();
                    make_ppr_rtl(ppr, styles);
                    order_ppr_children(ppr);
                }
            }
            // then sdtContent descendants (snapshot paths before descending)
            let mut paths: Vec<Vec<usize>> = Vec::new();
            fn collect(el: &Element, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
                for (i, c) in el.children.iter().enumerate() {
                    if let Node::Element(e) = c {
                        path.push(i);
                        if e.is_w("sdtContent") {
                            out.push(path.clone());
                        }
                        collect(e, path, out);
                        path.pop();
                    }
                }
            }
            collect(el, &mut Vec::new(), &mut paths);
            for pth in paths {
                let container = elem_at_path_mut(el, &pth);
                if replace_page_fields(container, max_pages)? {
                    *replaced = true;
                }
            }
        }
        for child in &mut el.children {
            if let Node::Element(e) = child {
                visit(e, styles, max_pages, replaced)?;
            }
        }
        Ok(())
    }

    let mut doc = parse_xml(footer_bytes)?;
    let mut replaced = false;
    visit(&mut doc.root, styles, max_pages, &mut replaced)?;
    if replaced {
        Ok((serialize_xml(&doc), true))
    } else {
        Ok((footer_bytes.to_vec(), false))
    }
}

fn add_footer_relationship_and_ref(
    files: &mut FileList,
    footer_name: &str,
    footer_bytes: Vec<u8>,
) -> Result<()> {
    let rel_id = ensure_part(files, footer_name, footer_bytes, "footer")?;
    let doc_bytes = files_get(files, "word/document.xml")
        .map(|b| b.to_vec())
        .ok_or_else(|| msg("missing part: word/document.xml"))?;
    let mut doc = parse_xml(&doc_bytes)?;
    let mut sects: Vec<&Element> = Vec::new();
    iter_descendants(&doc.root, "sectPr", &mut sects);
    let mut ref_el = Element::w("footerReference");
    set_w_attr(&mut ref_el, "type", "default");
    ref_el.set_attr(R_NS, "id", "r", &rel_id);
    if let Some(sect_ptr) = sects.first().map(|e| *e as *const Element) {
        // find the live element by identity and insert at element index 0
        fn insert_into(el: &mut Element, ptr: *const Element, child: Element) -> bool {
            if el as *const Element == ptr {
                insert_element_at(el, 0, child);
                return true;
            }
            for c in &mut el.children {
                if let Node::Element(e) = c {
                    if insert_into(e, ptr, child.clone()) {
                        return true;
                    }
                }
            }
            false
        }
        insert_into(&mut doc.root, sect_ptr, ref_el);
    } else {
        let has_body = find_child(&doc.root, "body").is_some();
        let mut sect = Element::w("sectPr");
        insert_element_at(&mut sect, 0, ref_el);
        if has_body {
            if let Some(body) = find_child_mut(&mut doc.root, "body") {
                body.children.push(Node::Element(Box::new(sect)));
            }
        } else {
            doc.root.children.push(Node::Element(Box::new(sect)));
        }
    }
    let xml = serialize_xml(&doc);
    files_set(files, "word/document.xml", xml);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginationMeta {
    pub applied: bool,
    pub reason: Option<String>,
    pub policy: Option<String>,
    pub max_pages: Option<usize>,
    pub updated_footers: Vec<String>,
    pub update_fields_enabled: bool,
}

/// Apply dynamic Arabic feminine ordinal pagination (reference `apply_dynamic_pagination`).
pub fn apply_dynamic_pagination(
    docx_bytes: &[u8],
    policy: &str,
    max_pages: usize,
    create_footer_if_missing: bool,
) -> Result<(Vec<u8>, PaginationMeta)> {
    if policy != "arabic_ordinal_footer" {
        return Ok((
            docx_bytes.to_vec(),
            PaginationMeta {
                applied: false,
                reason: Some(format!("policy={policy}")),
                policy: None,
                max_pages: None,
                updated_footers: Vec::new(),
                update_fields_enabled: false,
            },
        ));
    }
    let entries = zip_read_entries(docx_bytes)?;
    let mut files: FileList = Vec::with_capacity(entries.len());
    for e in &entries {
        files.push((e.name.clone(), zip_entry_data(e)?));
    }
    let originals: FileList = files.clone();

    let styles_root: Option<Element> = match files_get(&files, "word/styles.xml") {
        Some(b) => Some(parse_xml(b)?.root),
        None => None,
    };
    let mut updated_footers: Vec<String> = Vec::new();
    let footer_names: Vec<String> = files
        .iter()
        .map(|(n, _)| n.clone())
        .filter(|n| is_footer_part(n))
        .collect();
    for name in footer_names {
        let data = files_get(&files, &name).unwrap().to_vec();
        let (new_bytes, changed) =
            replace_footer_pagination(&data, max_pages, styles_root.as_ref())?;
        if changed {
            files_set(&mut files, &name, new_bytes);
            updated_footers.push(name);
        }
    }

    if updated_footers.is_empty() && create_footer_if_missing {
        let mut idx = 1usize;
        while files_get(&files, &format!("word/footer{idx}.xml")).is_some() {
            idx += 1;
        }
        let footer_name = format!("footer{idx}.xml");
        let mut ftr = Element::w("ftr");
        ftr.children
            .push(Node::Element(Box::new(build_pagination_paragraph(
                max_pages, None, None,
            )?)));
        let ftr_bytes = serialize_xml(&ParsedDoc {
            root: ftr,
            root_decls: Vec::new(),
        });
        add_footer_relationship_and_ref(&mut files, &footer_name, ftr_bytes)?;
        updated_footers.push(format!("word/{footer_name}"));
    }

    if updated_footers.is_empty() {
        return Ok((
            docx_bytes.to_vec(),
            PaginationMeta {
                applied: false,
                reason: Some("no PAGE field in any footer".to_string()),
                policy: None,
                max_pages: None,
                updated_footers: Vec::new(),
                update_fields_enabled: false,
            },
        ));
    }

    let settings_bytes = ensure_update_fields_setting(files_get(&files, "word/settings.xml"))?;
    ensure_part(&mut files, "settings.xml", settings_bytes, "settings")?;

    // write: originals in order (verbatim payload if unchanged), then new parts
    let original_names: HashSet<&str> = originals.iter().map(|(n, _)| n.as_str()).collect();
    let mut out_entries: Vec<ZipEntry> = Vec::with_capacity(files.len());
    let mut payloads: Vec<(u16, u32, u32, Vec<u8>)> = Vec::with_capacity(files.len());
    for e in &entries {
        let current = files_get(&files, &e.name).unwrap();
        let original = files_get(&originals, &e.name).unwrap();
        if current == original {
            payloads.push((e.method, e.crc, e.uncomp_size, e.comp.clone()));
        } else {
            payloads.push((
                8,
                crc32(current),
                current.len() as u32,
                deflate_stored(current),
            ));
        }
        out_entries.push(ZipEntry {
            name: e.name.clone(),
            method: e.method,
            crc: e.crc,
            comp: Vec::new(),
            uncomp_size: e.uncomp_size,
            dos_time: e.dos_time,
            dos_date: e.dos_date,
        });
    }
    for (name, data) in &files {
        if !original_names.contains(name.as_str()) {
            let crc = crc32(data);
            out_entries.push(ZipEntry {
                name: name.clone(),
                method: 8,
                crc,
                comp: Vec::new(),
                uncomp_size: data.len() as u32,
                dos_time: 0,
                dos_date: 0x21,
            });
            payloads.push((8, crc, data.len() as u32, deflate_stored(data)));
        }
    }
    let payload = zip_write_entries(&out_entries, &payloads);
    Ok((
        payload,
        PaginationMeta {
            applied: true,
            reason: None,
            policy: Some(policy.to_string()),
            max_pages: Some(max_pages),
            updated_footers,
            update_fields_enabled: true,
        },
    ))
}

// ---------------------------------------------------------------------------
// static page labels (detector + opt-in stripper)
// ---------------------------------------------------------------------------

fn is_unicode_digit(c: char) -> bool {
    c.is_ascii_digit()
        || ('\u{0660}'..='\u{0669}').contains(&c)
        || ('\u{06F0}'..='\u{06F9}').contains(&c)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_unicode_digit)
}

/// True iff `text` is an exact standalone legacy static page label.
pub fn is_static_page_label(text: &str) -> bool {
    let normalized: String = text.trim().split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return false;
    }
    let tokens: Vec<&str> = normalized.split(' ').collect();
    let suffix_ok = |t: &str| ["../..", "والأخيرة", "الأخيرة"].contains(&t);
    if tokens[0] == "الصفحة" {
        // alternative 1: الصفحة + 1..5 arabic words + suffix
        if tokens.len() >= 3 && tokens.len() <= 7 && suffix_ok(tokens[tokens.len() - 1]) {
            let middle = &tokens[1..tokens.len() - 1];
            if middle
                .iter()
                .all(|t| !t.is_empty() && t.chars().all(|c| ('\u{0621}'..='\u{064A}').contains(&c)))
            {
                return true;
            }
        }
        // alternative 2: الصفحة + digits + (suffix | من digits)
        if tokens.len() >= 2 && all_digits(tokens[1]) {
            if tokens.len() == 3 && suffix_ok(tokens[2]) {
                return true;
            }
            if tokens.len() == 4 && tokens[2] == "من" && all_digits(tokens[3]) {
                return true;
            }
        }
    }
    // alternative 3: digits من digits صفحة
    tokens.len() == 4
        && all_digits(tokens[0])
        && tokens[1] == "من"
        && all_digits(tokens[2])
        && tokens[3] == "صفحة"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticLabelHit {
    pub part: String,
    pub paragraph_index: usize,
    pub text: String,
}

fn has_field_descendant(p: &Element) -> bool {
    let mut v: Vec<&Element> = Vec::new();
    iter_descendants(p, "fldChar", &mut v);
    if !v.is_empty() {
        return true;
    }
    let mut v2: Vec<&Element> = Vec::new();
    iter_descendants(p, "fldSimple", &mut v2);
    !v2.is_empty()
}

/// Audit a DOCX for standalone hardcoded page labels in the body.
pub fn detect_static_page_labels(docx_bytes: &[u8]) -> Result<Vec<StaticLabelHit>> {
    let entries = zip_read_entries(docx_bytes)?;
    let Some(data) = part_data(&entries, "word/document.xml")? else {
        return Ok(Vec::new());
    };
    let doc = parse_xml(&data)?;
    let mut hits: Vec<StaticLabelHit> = Vec::new();
    let mut paras: Vec<&Element> = Vec::new();
    iter_descendants(&doc.root, "p", &mut paras);
    for (idx, p) in paras.iter().enumerate() {
        if has_field_descendant(p) {
            continue;
        }
        let text = subtree_text(p).trim().to_string();
        if is_static_page_label(&text) {
            hits.push(StaticLabelHit {
                part: "word/document.xml".to_string(),
                paragraph_index: idx,
                text,
            });
        }
    }
    Ok(hits)
}

/// Opt-in removal of exact standalone static page-label paragraphs.
pub fn strip_static_page_labels(docx_bytes: &[u8]) -> Result<(Vec<u8>, Vec<StaticLabelHit>)> {
    fn walk(el: &mut Element, para_index: &mut usize, removed: &mut Vec<StaticLabelHit>) {
        // process this parent's direct w:p children (snapshot semantics)
        let mut i = 0usize;
        while i < el.children.len() {
            let is_p = matches!(&el.children[i], Node::Element(e) if e.is_w("p"));
            if !is_p {
                i += 1;
                continue;
            }
            let cur_idx = *para_index;
            *para_index += 1;
            let (has_field, text) = match &el.children[i] {
                Node::Element(p) => (has_field_descendant(p), subtree_text(p).trim().to_string()),
                Node::Text(_) => unreachable!(),
            };
            if !has_field && is_static_page_label(&text) {
                el.children.remove(i);
                removed.push(StaticLabelHit {
                    part: "word/document.xml".to_string(),
                    paragraph_index: cur_idx,
                    text,
                });
                continue;
            }
            i += 1;
        }
        let mut j = 0usize;
        while j < el.children.len() {
            if let Node::Element(e) = &mut el.children[j] {
                walk(e, para_index, removed);
            }
            j += 1;
        }
    }

    let entries = zip_read_entries(docx_bytes)?;
    let mut payloads: Vec<(u16, u32, u32, Vec<u8>)> = Vec::with_capacity(entries.len());
    let mut removed: Vec<StaticLabelHit> = Vec::new();
    for e in &entries {
        if e.name == "word/document.xml" {
            let data = zip_entry_data(e)?;
            let mut doc = parse_xml(&data)?;
            walk(&mut doc.root, &mut 0, &mut removed);
            let xml = serialize_xml(&doc);
            payloads.push((8, crc32(&xml), xml.len() as u32, deflate_stored(&xml)));
        } else {
            payloads.push((e.method, e.crc, e.uncomp_size, e.comp.clone()));
        }
    }
    Ok((zip_write_entries(&entries, &payloads), removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_paragraph_evaluates_to_goldens() {
        let p = build_pagination_paragraph(DEFAULT_MAX_ORDINAL_PAGES, None, None).unwrap();
        assert_eq!(field_nesting_depth(&p), 2);
        assert_eq!(evaluate_word_fields(&p, 1, 1), "الصفحة الأولى والأخيرة");
        assert_eq!(evaluate_word_fields(&p, 2, 5), "الصفحة الثانية ../..");
        assert_eq!(evaluate_word_fields(&p, 5, 5), "الصفحة الخامسة والأخيرة");
        assert_eq!(evaluate_word_fields(&p, 61, 70), "الصفحة 61 ../..");
    }

    #[test]
    fn acte_footer_replaced_with_ordinal_fields() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let (out, meta) = apply_dynamic_pagination(
            raw,
            "arabic_ordinal_footer",
            DEFAULT_MAX_ORDINAL_PAGES,
            false,
        )
        .unwrap();
        assert!(meta.applied);
        assert_eq!(meta.updated_footers, vec!["word/footer1.xml".to_string()]);
        assert!(meta.update_fields_enabled);

        let info = inspect_template_layout(&out).unwrap();
        assert!(info.update_fields_on_open);
        assert!(info.footers[0].has_arabic_ordinal_if);

        let entries = zip_read_entries(&out).unwrap();
        let fdata = entries
            .iter()
            .find(|e| e.name == "word/footer1.xml")
            .unwrap();
        let fbytes = zip_entry_data(fdata).unwrap();
        let fdoc = parse_xml(&fbytes).unwrap();
        let mut paras: Vec<&Element> = Vec::new();
        iter_descendants(&fdoc.root, "p", &mut paras);
        let p = paras[0];
        assert_eq!(field_nesting_depth(p), 2);
        assert_eq!(evaluate_word_fields(p, 1, 1), "الصفحة الأولى والأخيرة");
        assert_eq!(evaluate_word_fields(p, 1, 3), "الصفحة الأولى ../..");
        assert_eq!(evaluate_word_fields(p, 2, 3), "الصفحة الثانية ../..");
        assert_eq!(evaluate_word_fields(p, 3, 3), "الصفحة الثالثة والأخيرة");
    }

    #[test]
    fn inspect_original_acte_golden() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let info = inspect_template_layout(raw).unwrap();
        assert_eq!(info.section_count, 1);
        assert!(info.has_footer);
        assert!(!info.update_fields_on_open);
        assert_eq!(info.footers.len(), 1);
        assert_eq!(info.footers[0].text, "1 من 1 صفحة");
        assert!(info.footers[0].has_page_field);
        assert!(info.footers[0].has_numpages_field);
        assert!(!info.footers[0].has_arabic_ordinal_if);
        assert_eq!(info.document_tabs, 109);
        assert_eq!(info.document_tab_stops, 13);
        assert_eq!(info.document_line_breaks, 1);
        assert_eq!(info.document_fields, 0);
        assert!(detect_static_page_labels(raw).unwrap().is_empty());
    }

    #[test]
    fn static_label_matcher_goldens() {
        for t in [
            "الصفحة الأولى والأخيرة",
            "الصفحة السادسة عشرة والأخيرة",
            "الصفحة 2 ../..",
            "1 من 1 صفحة",
            "الصفحة 12 من 40",
        ] {
            assert!(is_static_page_label(t), "expected label: {t}");
        }
        for t in ["هذا العقد يثبت أن الصفحة الأولى مذكورة", "الصفحة الأولى", ""]
        {
            assert!(!is_static_page_label(t), "expected non-label: {t}");
        }
        // strip on acte: nothing removed, output still readable
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let (out, removed) = strip_static_page_labels(raw).unwrap();
        assert!(removed.is_empty());
        let paras = crate::docx_engine::rendered_paragraphs(&out).unwrap();
        assert!(!paras.is_empty());
    }

    #[test]
    fn policy_none_returns_bytes_unchanged() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let (out, meta) =
            apply_dynamic_pagination(raw, "none", DEFAULT_MAX_ORDINAL_PAGES, false).unwrap();
        assert!(!meta.applied);
        assert_eq!(meta.reason.as_deref(), Some("policy=none"));
        assert_eq!(out.as_slice(), raw);
    }
}
