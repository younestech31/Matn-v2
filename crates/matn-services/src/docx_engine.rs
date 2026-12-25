//! DOCX merge engine — port of `ce/docx_engine.py` (run-aware span
//! replacement + `${block}`/`${if}`/`${each}` container expansion over
//! editable `w:t` segments, field-instruction protected).
//!
//! No XML/ZIP crates are available in this workspace, so the engine
//! carries two small faithful implementations:
//! * a ZIP reader/writer (method 8 inflation ported 1:1 from the
//!   verified DEFLATE decoder; writing uses DEFLATE *stored* blocks,
//!   which every inflater accepts; untouched parts pass through with
//!   their original compressed payload byte for byte);
//! * an OOXML XML DOM that keeps expanded `{uri}local` names plus the
//!   prefix each name was read with, and re-emits the root `xmlns`
//!   declarations (the Python `parse_xml_preserving_ns` /
//!   `serialize_xml` contract), so Word never sees an undeclared
//!   `mc:Ignorable` prefix.
//!
//! Token offsets from `matn_tokens::scan` are byte offsets; the span
//! machinery below converts them to char offsets to mirror Python
//! string indexing exactly.

use matn_storage::error::{Result, StorageError};
use matn_tokens::{scan, MergeContext, ResolvedSource, Syntax, Token};
use matn_validation::{RenderReport, Severity};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

pub const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// One clause to expand inside `${block}` regions (title + body lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClauseText {
    pub title: String,
    pub body: String,
}

impl From<&matn_authoring::ClauseOut> for ClauseText {
    fn from(c: &matn_authoring::ClauseOut) -> Self {
        ClauseText {
            title: c.title.clone(),
            body: c.body.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// tiny XML DOM (expanded names, prefix preserving)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlName {
    pub uri: String,
    pub local: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Box<Element>),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub name: XmlName,
    pub prefix: String,
    /// (expanded name, prefix used, value); `xmlns` declarations are not
    /// kept here (they live in the parsed document's root declarations).
    pub attrs: Vec<(XmlName, String, String)>,
    /// xmlns declarations carried by this element in the source part
    /// (kept for scope resolution and root re-emission).
    pub decls: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub(crate) fn new(uri: &str, local: &str, prefix: &str) -> Self {
        Element {
            name: XmlName {
                uri: uri.to_string(),
                local: local.to_string(),
            },
            prefix: prefix.to_string(),
            attrs: Vec::new(),
            decls: Vec::new(),
            children: Vec::new(),
        }
    }
    pub(crate) fn w(local: &str) -> Self {
        Element::new(W_NS, local, "w")
    }
    pub(crate) fn is_w(&self, local: &str) -> bool {
        self.name.uri == W_NS && self.name.local == local
    }
    pub(crate) fn get_attr(&self, uri: &str, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _, _)| n.uri == uri && n.local == local)
            .map(|(_, _, v)| v.as_str())
    }
    pub(crate) fn set_attr(&mut self, uri: &str, local: &str, prefix: &str, value: &str) {
        if let Some(slot) = self
            .attrs
            .iter_mut()
            .find(|(n, _, _)| n.uri == uri && n.local == local)
        {
            slot.2 = value.to_string();
            return;
        }
        self.attrs.push((
            XmlName {
                uri: uri.to_string(),
                local: local.to_string(),
            },
            prefix.to_string(),
            value.to_string(),
        ));
    }
    pub(crate) fn remove_attr(&mut self, uri: &str, local: &str) {
        self.attrs
            .retain(|(n, _, _)| !(n.uri == uri && n.local == local));
    }
    /// Direct text content (for `w:t` nodes).
    pub(crate) fn text_content(&self) -> String {
        let mut out = String::new();
        for c in &self.children {
            if let Node::Text(t) = c {
                out.push_str(t);
            }
        }
        out
    }
}

pub(crate) struct ParsedDoc {
    pub(crate) root: Element,
    pub(crate) root_decls: Vec<(String, String)>, // (prefix, uri) in source order
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find(';') {
            Some(j) => {
                let ent = &tail[..j];
                let decoded: Option<String> = match ent {
                    "amp" => Some("&".into()),
                    "lt" => Some("<".into()),
                    "gt" => Some(">".into()),
                    "quot" => Some("\"".into()),
                    "apos" => Some("'".into()),
                    _ => {
                        if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X"))
                        {
                            u32::from_str_radix(hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .map(|c| c.to_string())
                        } else if let Some(dec) = ent.strip_prefix('#') {
                            dec.parse::<u32>()
                                .ok()
                                .and_then(char::from_u32)
                                .map(|c| c.to_string())
                        } else {
                            None
                        }
                    }
                };
                match decoded {
                    Some(d) => out.push_str(&d),
                    None => {
                        out.push('&');
                        out.push_str(ent);
                        out.push(';');
                    }
                }
                rest = &tail[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

fn normalize_text(s: &str) -> String {
    // expat folds CRLF/CR to LF in character data.
    s.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn parse_xml(data: &[u8]) -> Result<ParsedDoc> {
    let text = std::str::from_utf8(data).map_err(|_| msg("أجزاء OOXML ليست UTF-8"))?;
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut root_decls: Vec<(String, String)> = Vec::new();

    let scope_of = |stack: &[Element]| -> HashMap<String, String> {
        // Rebuilt from stored declarations attached to each open element.
        let mut m: HashMap<String, String> = HashMap::new();
        for el in stack {
            for (p, u) in &el.decls {
                m.insert(p.clone(), u.clone());
            }
        }
        m
    };

    while pos < bytes.len() {
        if bytes[pos] == b'<' {
            if text[pos..].starts_with("<!--") {
                match text[pos + 4..].find("-->") {
                    Some(j) => pos += 4 + j + 3,
                    None => return Err(msg("تعليق XML غير مغلق")),
                }
            } else if text[pos..].starts_with("<![CDATA[") {
                let rest = &text[pos + 9..];
                match rest.find("]]>") {
                    Some(j) => {
                        let raw = &rest[..j];
                        if let Some(top) = stack.last_mut() {
                            if !raw.is_empty() {
                                top.children.push(Node::Text(normalize_text(raw)));
                            }
                        }
                        pos += 9 + j + 3;
                    }
                    None => return Err(msg("CDATA غير مغلق")),
                }
            } else if text[pos..].starts_with("<?") {
                match text[pos + 2..].find("?>") {
                    Some(j) => pos += 2 + j + 2,
                    None => return Err(msg("إعلان XML غير مغلق")),
                }
            } else if text[pos..].starts_with("<!") {
                // DOCTYPE and friends: skip to '>' respecting an internal subset.
                let mut depth = 0i32;
                let mut i = pos + 2;
                while i < bytes.len() {
                    match bytes[i] {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        b'>' if depth <= 0 => break,
                        _ => {}
                    }
                    i += 1;
                }
                pos = (i + 1).min(bytes.len());
            } else if text[pos..].starts_with("</") {
                let end = text[pos..]
                    .find('>')
                    .map(|j| pos + j)
                    .ok_or_else(|| msg("وسم إغلاق غير مكتمل"))?;
                let _qname = text[pos + 2..end].trim();
                let el = stack.pop().ok_or_else(|| msg("وسم إغلاق زائد"))?;
                pos = end + 1;
                if let Some(top) = stack.last_mut() {
                    top.children.push(Node::Element(Box::new(el)));
                } else {
                    root = Some(el);
                }
            } else {
                // start tag (maybe self-closing)
                let mut i = pos + 1;
                let mut in_q = 0u8;
                while i < bytes.len() {
                    let c = bytes[i];
                    if in_q != 0 {
                        if c == in_q {
                            in_q = 0;
                        }
                    } else if c == b'"' || c == b'\'' {
                        in_q = c;
                    } else if c == b'>' {
                        break;
                    }
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(msg("وسم بداية غير مكتمل"));
                }
                let inside = &text[pos + 1..i];
                let trimmed = inside.trim_end();
                let self_closing = trimmed.ends_with('/');
                let inside = if self_closing {
                    &trimmed[..trimmed.len() - 1]
                } else {
                    inside
                };
                pos = i + 1;

                let mut split_at = inside.len();
                for (idx, ch) in inside.char_indices() {
                    if ch.is_whitespace() {
                        split_at = idx;
                        break;
                    }
                }
                let qname = &inside[..split_at];
                let attr_src = &inside[split_at..];

                // attributes + xmlns declarations
                let mut decls: Vec<(String, String)> = Vec::new();
                let mut raw_attrs: Vec<(String, String, String)> = Vec::new(); // (prefix, local, value)
                let ab = attr_src.as_bytes();
                let mut ai = 0usize;
                while ai < ab.len() {
                    while ai < ab.len() && (ab[ai] as char).is_whitespace() {
                        ai += 1;
                    }
                    if ai >= ab.len() {
                        break;
                    }
                    let name_start = ai;
                    while ai < ab.len() && ab[ai] != b'=' && !(ab[ai] as char).is_whitespace() {
                        ai += 1;
                    }
                    let aname = &attr_src[name_start..ai];
                    while ai < ab.len() && (ab[ai] as char).is_whitespace() {
                        ai += 1;
                    }
                    if ai >= ab.len() || ab[ai] != b'=' {
                        return Err(msg("صفة XML بلا قيمة"));
                    }
                    ai += 1;
                    while ai < ab.len() && (ab[ai] as char).is_whitespace() {
                        ai += 1;
                    }
                    if ai >= ab.len() || (ab[ai] != b'"' && ab[ai] != b'\'') {
                        return Err(msg("قيمة صفة غير مقتبسة"));
                    }
                    let quote = ab[ai];
                    ai += 1;
                    let vstart = ai;
                    while ai < ab.len() && ab[ai] != quote {
                        ai += 1;
                    }
                    let raw_val = &attr_src[vstart..ai];
                    ai += 1; // closing quote
                             // expat: literal tab/newline in attr values fold to space
                    let folded: String = raw_val
                        .chars()
                        .map(|c| {
                            if c == '\t' || c == '\n' || c == '\r' {
                                ' '
                            } else {
                                c
                            }
                        })
                        .collect();
                    let value = decode_entities(&folded);
                    if aname == "xmlns" {
                        decls.push((String::new(), value));
                    } else if let Some(p) = aname.strip_prefix("xmlns:") {
                        decls.push((p.to_string(), value));
                    } else {
                        let (pfx, local) = match aname.split_once(':') {
                            Some((p, l)) => (p.to_string(), l.to_string()),
                            None => (String::new(), aname.to_string()),
                        };
                        raw_attrs.push((pfx, local, value));
                    }
                }

                let is_root = stack.is_empty() && root.is_none();
                if is_root {
                    root_decls = decls.clone();
                }
                let mut scope = scope_of(&stack);
                for (p, u) in &decls {
                    scope.insert(p.clone(), u.clone());
                }
                let (epfx, elocal) = match qname.split_once(':') {
                    Some((p, l)) => (p.to_string(), l.to_string()),
                    None => (String::new(), qname.to_string()),
                };
                let euri = if epfx == "xml" {
                    XML_NS.to_string()
                } else {
                    scope.get(&epfx).cloned().unwrap_or_default()
                };
                let mut el = Element::new(&euri, &elocal, &epfx);
                el.decls = decls;
                for (pfx, local, value) in raw_attrs {
                    let uri = if pfx == "xml" {
                        XML_NS.to_string()
                    } else if pfx.is_empty() {
                        String::new() // unprefixed attributes are in no namespace
                    } else {
                        scope.get(&pfx).cloned().unwrap_or_default()
                    };
                    el.attrs.push((XmlName { uri, local }, pfx, value));
                }
                if self_closing {
                    if let Some(top) = stack.last_mut() {
                        top.children.push(Node::Element(Box::new(el)));
                    } else {
                        root = Some(el);
                    }
                } else {
                    stack.push(el);
                }
            }
        } else {
            let next = text[pos..]
                .find('<')
                .map(|j| pos + j)
                .unwrap_or(bytes.len());
            let raw = &text[pos..next];
            if let Some(top) = stack.last_mut() {
                let decoded = normalize_text(&decode_entities(raw));
                if !decoded.is_empty() {
                    top.children.push(Node::Text(decoded));
                }
            }
            pos = next;
        }
    }
    if !stack.is_empty() {
        return Err(msg("XML غير مغلق: عناصر متداخلة بلا إغلاق"));
    }
    match root {
        Some(r) => Ok(ParsedDoc {
            root: r,
            root_decls,
        }),
        None => Err(msg("empty XML part")),
    }
}

fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            _ => out.push(c),
        }
    }
}

fn qname_of(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_string()
    } else {
        format!("{prefix}:{local}")
    }
}

pub(crate) fn serialize_xml(doc: &ParsedDoc) -> Vec<u8> {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>");
    // Re-emit every root declaration (Word refuses a part whose
    // mc:Ignorable names an undeclared prefix), then any namespace the
    // tree uses that the source never declared on the root.
    let mut declared: HashSet<String> = HashSet::new();
    let mut extra: Vec<(String, String)> = Vec::new();
    for (p, u) in &doc.root_decls {
        if declared.insert(p.clone()) {
            extra.push((p.clone(), u.clone()));
        }
    }
    // any namespace used in the tree but never declared on the root
    let mut used: Vec<(String, String)> = Vec::new();
    collect_used_ns(&doc.root, &mut used);
    for (pfx, uri) in used {
        if !pfx.is_empty() && !declared.contains(&pfx) {
            extra.push((pfx.clone(), uri));
            declared.insert(pfx);
        }
    }
    write_element(&doc.root, &extra, true, &mut out);
    out.into_bytes()
}

fn collect_used_ns(el: &Element, out: &mut Vec<(String, String)>) {
    if !el.name.uri.is_empty()
        && el.name.uri != XML_NS
        && !out
            .iter()
            .any(|(p, u)| p == &el.prefix && u == &el.name.uri)
    {
        out.push((el.prefix.clone(), el.name.uri.clone()));
    }
    for (n, pfx, _) in &el.attrs {
        if !n.uri.is_empty() && n.uri != XML_NS && !out.iter().any(|(p, u)| p == pfx && u == &n.uri)
        {
            out.push((pfx.clone(), n.uri.clone()));
        }
    }
    for c in &el.children {
        if let Node::Element(e) = c {
            collect_used_ns(e, out);
        }
    }
}

fn write_element(el: &Element, extra_decls: &[(String, String)], is_root: bool, out: &mut String) {
    out.push('<');
    out.push_str(&qname_of(&el.prefix, &el.name.local));
    // root: source declarations + hoisted missing ones; nested elements:
    // their own source declarations (redundant redeclaration is valid XML)
    let decls_to_write: &[(String, String)] = if is_root { extra_decls } else { &el.decls };
    for (p, u) in decls_to_write {
        out.push_str(" xmlns");
        if !p.is_empty() {
            out.push(':');
            out.push_str(p);
        }
        out.push_str("=\"");
        escape_attr(u, out);
        out.push('"');
    }
    for (n, pfx, v) in &el.attrs {
        out.push(' ');
        out.push_str(&qname_of(pfx, &n.local));
        out.push_str("=\"");
        escape_attr(v, out);
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str(" />");
        return;
    }
    out.push('>');
    for c in &el.children {
        match c {
            Node::Text(t) => escape_text(t, out),
            Node::Element(e) => write_element(e, &[], false, out),
        }
    }
    out.push_str("</");
    out.push_str(&qname_of(&el.prefix, &el.name.local));
    out.push('>');
}

// ---------------------------------------------------------------------------
// ZIP reading (inflate) and writing (stored-block deflate)
// ---------------------------------------------------------------------------

pub(crate) struct ZipEntry {
    pub(crate) name: String,
    pub(crate) method: u16,
    pub(crate) crc: u32,
    pub(crate) comp: Vec<u8>,
    pub(crate) uncomp_size: u32,
    pub(crate) dos_time: u16,
    pub(crate) dos_date: u16,
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB88320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn read_u16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn read_u32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

pub(crate) fn zip_read_entries(data: &[u8]) -> Result<Vec<ZipEntry>> {
    if data.len() < 22 {
        return Err(msg("ملف ZIP تالف: قصير جدًا"));
    }
    let scan_from = data.len().saturating_sub(65557);
    let mut eocd: Option<usize> = None;
    let mut i = data.len() - 22;
    loop {
        if read_u32(data, i) == 0x0605_4B50 {
            eocd = Some(i);
            break;
        }
        if i == scan_from {
            break;
        }
        i -= 1;
    }
    let eocd = eocd.ok_or_else(|| msg("ملف ZIP تالف: لا يوجد EOCD"))?;
    let total = read_u16(data, eocd + 10) as usize;
    let cd_off = read_u32(data, eocd + 16) as usize;
    let mut entries = Vec::with_capacity(total);
    let mut p = cd_off;
    for _ in 0..total {
        if p + 46 > data.len() || read_u32(data, p) != 0x0201_4B50 {
            return Err(msg("ملف ZIP تالف: مجلد مركزي غير صالح"));
        }
        let method = read_u16(data, p + 10);
        let dos_time = read_u16(data, p + 12);
        let dos_date = read_u16(data, p + 14);
        let crc = read_u32(data, p + 16);
        let comp_size = read_u32(data, p + 20);
        let uncomp_size = read_u32(data, p + 24);
        let name_len = read_u16(data, p + 28) as usize;
        let extra_len = read_u16(data, p + 30) as usize;
        let comment_len = read_u16(data, p + 32) as usize;
        let local_off = read_u32(data, p + 42) as usize;
        if comp_size == 0xFFFF_FFFF || local_off == 0xFFFF_FFFF {
            return Err(msg("أرشيف ZIP64 غير مدعوم"));
        }
        let name = String::from_utf8_lossy(&data[p + 46..p + 46 + name_len]).into_owned();
        // payload via local header
        if local_off + 30 > data.len() || read_u32(data, local_off) != 0x0403_4B50 {
            return Err(msg("ملف ZIP تالف: ترويسة محلية غير صالحة"));
        }
        let lname = read_u16(data, local_off + 26) as usize;
        let lextra = read_u16(data, local_off + 28) as usize;
        let dstart = local_off + 30 + lname + lextra;
        let comp = data[dstart..dstart + comp_size as usize].to_vec();
        entries.push(ZipEntry {
            name,
            method,
            crc,
            comp,
            uncomp_size,
            dos_time,
            dos_date,
        });
        p += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

pub(crate) fn zip_entry_data(e: &ZipEntry) -> Result<Vec<u8>> {
    match e.method {
        0 => Ok(e.comp.clone()),
        8 => inflate(&e.comp),
        m => Err(msg(format!("طريقة ضغط ZIP غير مدعومة: {m}"))),
    }
}

pub(crate) fn zip_write_entries(
    entries: &[ZipEntry],
    payloads: &[(u16, u32, u32, Vec<u8>)],
) -> Vec<u8> {
    // payloads[i] = (method, crc, uncomp_size, bytes-to-write) aligned with entries
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<Vec<u8>> = Vec::with_capacity(entries.len());
    for (e, (method, crc, usize_, comp)) in entries.iter().zip(payloads.iter()) {
        let offset = out.len() as u32;
        let name = e.name.as_bytes();
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&e.dos_time.to_le_bytes());
        out.extend_from_slice(&e.dos_date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&usize_.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(comp);

        let mut c = Vec::with_capacity(46 + name.len());
        c.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        c.extend_from_slice(&20u16.to_le_bytes()); // version made by
        c.extend_from_slice(&20u16.to_le_bytes());
        c.extend_from_slice(&0x0800u16.to_le_bytes());
        c.extend_from_slice(&method.to_le_bytes());
        c.extend_from_slice(&e.dos_time.to_le_bytes());
        c.extend_from_slice(&e.dos_date.to_le_bytes());
        c.extend_from_slice(&crc.to_le_bytes());
        c.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        c.extend_from_slice(&usize_.to_le_bytes());
        c.extend_from_slice(&(name.len() as u16).to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes()); // extra
        c.extend_from_slice(&0u16.to_le_bytes()); // comment
        c.extend_from_slice(&0u16.to_le_bytes()); // disk
        c.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        c.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        c.extend_from_slice(&offset.to_le_bytes());
        c.extend_from_slice(name);
        central.push(c);
    }
    let cd_start = out.len() as u32;
    for c in &central {
        out.extend_from_slice(c);
    }
    let cd_size = out.len() as u32 - cd_start;
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// DEFLATE stored-blocks encoding (valid deflate; deterministic).
pub(crate) fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 5 * (data.len() / 65535 + 1));
    if data.is_empty() {
        return vec![1, 0, 0, 0xFF, 0xFF];
    }
    let mut chunks = data.chunks(65535).peekable();
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        out.push(if last { 1 } else { 0 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

// --- inflate (1:1 port of the verified decoder) ---------------------------

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bitbuf: u32,
    bitcnt: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            bitbuf: 0,
            bitcnt: 0,
        }
    }
    fn bits(&mut self, n: u32) -> Result<u32> {
        while self.bitcnt < n {
            if self.pos >= self.data.len() {
                return Err(msg("تيار DEFLATE مقطوع"));
            }
            self.bitbuf |= (self.data[self.pos] as u32) << self.bitcnt;
            self.pos += 1;
            self.bitcnt += 8;
        }
        let v = if n == 0 {
            0
        } else {
            self.bitbuf & ((1u32 << n) - 1)
        };
        self.bitbuf >>= n;
        self.bitcnt -= n;
        Ok(v)
    }
    fn align(&mut self) {
        let drop = self.bitcnt % 8;
        self.bitbuf >>= drop;
        self.bitcnt -= drop;
    }
}

type HuffTable = HashMap<(u32, u32), u16>;

fn build_huffman(lengths: &[u8]) -> (HuffTable, u32) {
    let maxbits = lengths.iter().copied().max().unwrap_or(0) as u32;
    let mut bl_count = vec![0u32; (maxbits + 1) as usize];
    for &l in lengths {
        if l > 0 {
            bl_count[l as usize] += 1;
        }
    }
    let mut next_code = vec![0u32; (maxbits + 1) as usize];
    let mut code = 0u32;
    for b in 1..=(maxbits as usize) {
        code = (code + bl_count[b - 1]) << 1;
        next_code[b] = code;
    }
    let mut table = HuffTable::new();
    for (sym, &l) in lengths.iter().enumerate() {
        if l > 0 {
            table.insert((l as u32, next_code[l as usize]), sym as u16);
            next_code[l as usize] += 1;
        }
    }
    (table, maxbits)
}

fn huff_decode(br: &mut BitReader, table: &HuffTable, maxbits: u32) -> Result<u16> {
    let mut code = 0u32;
    for ln in 1..=maxbits {
        code = (code << 1) | br.bits(1)?;
        if let Some(&sym) = table.get(&(ln, code)) {
            return Ok(sym);
        }
    }
    Err(msg("رمز Huffman تالف في DEFLATE"))
}

const LBASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEXT: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DEXT: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CLORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn inflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut br = BitReader::new(data);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let bfinal = br.bits(1)?;
        let btype = br.bits(2)?;
        match btype {
            0 => {
                br.align();
                let ln = br.bits(16)? as usize;
                let _nlen = br.bits(16)?;
                for _ in 0..ln {
                    out.push(br.bits(8)? as u8);
                }
            }
            1 | 2 => {
                let (lit_lengths, dist_lengths): (Vec<u8>, Vec<u8>) = if btype == 1 {
                    let mut lit = vec![8u8; 144];
                    lit.extend(vec![9u8; 112]);
                    lit.extend(vec![7u8; 24]);
                    lit.extend(vec![8u8; 8]);
                    (lit, vec![5u8; 30])
                } else {
                    let hlit = br.bits(5)? as usize + 257;
                    let hdist = br.bits(5)? as usize + 1;
                    let hclen = br.bits(4)? as usize + 4;
                    let mut cl_lengths = [0u8; 19];
                    for i in 0..hclen {
                        cl_lengths[CLORDER[i]] = br.bits(3)? as u8;
                    }
                    let (ctab, cmax) = build_huffman(&cl_lengths);
                    let mut lengths: Vec<u8> = Vec::with_capacity(hlit + hdist);
                    while lengths.len() < hlit + hdist {
                        let sym = huff_decode(&mut br, &ctab, cmax)?;
                        match sym {
                            0..=15 => lengths.push(sym as u8),
                            16 => {
                                let rep = 3 + br.bits(2)? as usize;
                                let prev = *lengths
                                    .last()
                                    .ok_or_else(|| msg("DEFLATE: تكرار بلا سابق"))?;
                                lengths.extend(vec![prev; rep]);
                            }
                            17 => {
                                let rep = 3 + br.bits(3)? as usize;
                                lengths.extend(vec![0u8; rep]);
                            }
                            _ => {
                                let rep = 11 + br.bits(7)? as usize;
                                lengths.extend(vec![0u8; rep]);
                            }
                        }
                    }
                    (
                        lengths[..hlit].to_vec(),
                        lengths[hlit..hlit + hdist].to_vec(),
                    )
                };
                let (ltab, lmax) = build_huffman(&lit_lengths);
                let (dtab, dmax) = build_huffman(&dist_lengths);
                loop {
                    let sym = huff_decode(&mut br, &ltab, lmax)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let idx = (sym - 257) as usize;
                        let length = LBASE[idx] as usize + br.bits(LEXT[idx])? as usize;
                        let dsym = huff_decode(&mut br, &dtab, dmax)? as usize;
                        let dist = DBASE[dsym] as usize + br.bits(DEXT[dsym])? as usize;
                        if dist > out.len() {
                            return Err(msg("DEFLATE: مسافة رجوع تتجاوز المخرج"));
                        }
                        let start = out.len() - dist;
                        for k in 0..length {
                            let b = out[start + k];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err(msg("نوع كتلة DEFLATE محجوز")),
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// paragraph helpers
// ---------------------------------------------------------------------------

const PARA_TRANSPARENT: [&str; 8] = [
    "pPr",
    "proofErr",
    "bookmarkStart",
    "bookmarkEnd",
    "permStart",
    "permEnd",
    "commentRangeStart",
    "commentRangeEnd",
];
const RUN_TRANSPARENT: [&str; 3] = ["rPr", "lastRenderedPageBreak", "proofErr"];
const RUN_BARRIER: [&str; 15] = [
    "tab",
    "br",
    "cr",
    "noBreakHyphen",
    "softHyphen",
    "fldChar",
    "instrText",
    "delInstrText",
    "drawing",
    "pict",
    "object",
    "sym",
    "footnoteReference",
    "endnoteReference",
    "commentReference",
];
const PARA_BARRIER: [&str; 9] = [
    "fldSimple",
    "hyperlink",
    "ins",
    "del",
    "moveFrom",
    "moveTo",
    "oMath",
    "oMathPara",
    "sdt",
];

fn is_text_part(name: &str) -> bool {
    // ^word/(document|header\d*|footer\d*)\.xml$
    let Some(rest) = name.strip_prefix("word/") else {
        return false;
    };
    let Some(core) = rest.strip_suffix(".xml") else {
        return false;
    };
    if core == "document" {
        return true;
    }
    for pfx in ["header", "footer"] {
        if let Some(digits) = core.strip_prefix(pfx) {
            if digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn may_hold_tokens(data: &[u8]) -> bool {
    data.contains(&b'$') || data.contains(&b'[')
}

/// Joined text of every `w:t` inside the element (runs re-assembled).
pub(crate) fn subtree_text(el: &Element) -> String {
    let mut out = String::new();
    collect_wt_text(el, &mut out);
    out
}

fn collect_wt_text(el: &Element, out: &mut String) {
    if el.is_w("t") {
        out.push_str(&el.text_content());
    }
    for c in &el.children {
        if let Node::Element(e) = c {
            collect_wt_text(e, out);
        }
    }
}

pub(crate) fn set_tnode_text(tnode: &mut Element, text: &str) {
    tnode.children = if text.is_empty() {
        Vec::new()
    } else {
        vec![Node::Text(text.to_string())]
    };
    if !text.is_empty() && text != text.trim() {
        tnode.set_attr(XML_NS, "space", "xml", "preserve");
    } else {
        tnode.remove_attr(XML_NS, "space");
    }
}

/// Contiguous editable `(run_child_idx, t_child_idx)` segments of a paragraph.
fn editable_segments(p: &Element) -> Vec<Vec<(usize, usize)>> {
    let mut segments: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut current: Vec<(usize, usize)> = Vec::new();
    let mut field_stack: Vec<&'static str> = Vec::new();
    macro_rules! flush {
        () => {
            if !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
        };
    }
    for (ci, child) in p.children.iter().enumerate() {
        let el = match child {
            Node::Element(e) => e,
            Node::Text(_) => continue,
        };
        if el.name.uri == W_NS && PARA_TRANSPARENT.contains(&el.name.local.as_str()) {
            continue;
        }
        if el.name.uri == W_NS && PARA_BARRIER.contains(&el.name.local.as_str()) {
            flush!();
            continue;
        }
        if !el.is_w("r") {
            flush!();
            continue;
        }
        for (ni, node) in el.children.iter().enumerate() {
            let nel = match node {
                Node::Element(e) => e,
                Node::Text(_) => continue,
            };
            if nel.name.uri == W_NS && RUN_TRANSPARENT.contains(&nel.name.local.as_str()) {
                continue;
            }
            if nel.is_w("fldChar") {
                flush!();
                match nel.get_attr(W_NS, "fldCharType").unwrap_or("") {
                    "begin" => field_stack.push("instr"),
                    "separate" => {
                        if let Some(top) = field_stack.last_mut() {
                            *top = "result";
                        }
                    }
                    "end" => {
                        field_stack.pop();
                    }
                    _ => {}
                }
                continue;
            }
            if nel.name.uri == W_NS && RUN_BARRIER.contains(&nel.name.local.as_str()) {
                flush!();
                continue;
            }
            if nel.is_w("t") {
                if field_stack.contains(&"instr") {
                    flush!();
                    continue;
                }
                current.push((ci, ni));
            } else {
                flush!();
            }
        }
    }
    flush!();
    segments
}

fn elem_at_mut<'a>(root: &'a mut Element, path: (usize, usize)) -> &'a mut Element {
    let run = match &mut root.children[path.0] {
        Node::Element(e) => e,
        Node::Text(_) => unreachable!("segment paths only address elements"),
    };
    match &mut run.children[path.1] {
        Node::Element(e) => e,
        Node::Text(_) => unreachable!("segment paths only address elements"),
    }
}

fn segment_bounds(texts: &[String]) -> Vec<(usize, usize)> {
    // char-space bounds
    let mut bounds = Vec::with_capacity(texts.len());
    let mut cursor = 0usize;
    for t in texts {
        let n = t.chars().count();
        bounds.push((cursor, cursor + n));
        cursor += n;
    }
    bounds
}

fn locate_offset(bounds: &[(usize, usize)], texts: &[String], pos: usize) -> (usize, usize) {
    for (idx, &(s, e)) in bounds.iter().enumerate() {
        if (s <= pos && pos < e) || (pos == e && idx == bounds.len() - 1) {
            return (idx, pos - s);
        }
    }
    (bounds.len() - 1, texts[texts.len() - 1].chars().count())
}

fn char_slice(s: &str, from: usize, to: usize) -> String {
    s.chars().skip(from).take(to.saturating_sub(from)).collect()
}

fn apply_span_replacements(
    p: &mut Element,
    seg: &[(usize, usize)],
    texts: &mut Vec<String>,
    replacements: &[(usize, usize, String)],
) {
    if replacements.is_empty() {
        return;
    }
    let mut sorted: Vec<(usize, usize, String)> = replacements.to_vec();
    sorted.sort_by_key(|r| std::cmp::Reverse(r.0));
    let mut bounds = segment_bounds(texts);
    for (start, end, value) in &sorted {
        let (ri, off) = locate_offset(&bounds, texts, *start);
        let (rj, off_end) = locate_offset(&bounds, texts, end - 1);
        if ri == rj {
            let cur = texts[ri].clone();
            texts[ri] = format!(
                "{}{}{}",
                char_slice(&cur, 0, off),
                value,
                char_slice(&cur, off_end + 1, usize::MAX)
            );
        } else {
            let head = char_slice(&texts[ri].clone(), 0, off);
            texts[ri] = format!("{head}{value}");
            for k in (ri + 1)..rj {
                texts[k] = String::new();
            }
            let tail_src = texts[rj].clone();
            texts[rj] = char_slice(&tail_src, off_end + 1, usize::MAX);
        }
        bounds = segment_bounds(texts);
    }
    for (idx, &path) in seg.iter().enumerate() {
        let tnode = elem_at_mut(p, path);
        set_tnode_text(tnode, &texts[idx].clone());
    }
}

fn byte_to_char(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx].chars().count()
}

fn replace_in_paragraph(
    p: &mut Element,
    text_map: &BTreeMap<String, String>,
    ctx: &mut MergeContext,
    report: &mut RenderReport,
    part: &str,
    only: Option<&BTreeSet<String>>,
) -> Result<()> {
    for seg in editable_segments(p) {
        let mut texts: Vec<String> = seg
            .iter()
            .map(|&path| elem_at_mut(p, path).text_content())
            .collect();
        let joined: String = texts.concat();
        if joined.is_empty() {
            continue;
        }
        let scan_rep = scan(&joined);
        if scan_rep.tokens.is_empty() {
            continue;
        }
        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for tok in &scan_rep.tokens {
            if let Some(only) = only {
                if !only.contains(&tok.name) && tok.filters.is_empty() {
                    continue;
                }
            }
            if let Some(v) = text_map.get(&tok.name) {
                replacements.push((
                    byte_to_char(&joined, tok.start),
                    byte_to_char(&joined, tok.end),
                    v.clone(),
                ));
                continue;
            }
            if tok.is_control() {
                report.add(
                    "STRAY_CONTROL",
                    &format!(
                        "control marker {} is outside any valid block/if/each",
                        tok.raw
                    ),
                    Severity::Error,
                    &tok.raw,
                    part,
                );
                continue;
            }
            let res = ctx.resolve(tok, false).map_err(|e| msg(e.0))?;
            if res.source == ResolvedSource::Unresolved {
                report.add(
                    "UNRESOLVED_TOKEN",
                    &format!(
                        "token {} could not be resolved ({})",
                        tok.raw,
                        tok.syntax.code()
                    ),
                    Severity::Error,
                    &tok.raw,
                    part,
                );
                report.unresolved.push(tok.name.clone());
                continue;
            }
            if res.source == ResolvedSource::Context && res.note == "empty-value" {
                report.add(
                    "EMPTY_VALUE",
                    &format!("token {} resolved to an empty value", tok.raw),
                    Severity::Warning,
                    &tok.raw,
                    part,
                );
                report.empty.push(tok.name.clone());
            }
            report.resolved += 1;
            *report
                .by_source
                .entry(res.source.code().to_string())
                .or_insert(0) += 1;
            replacements.push((
                byte_to_char(&joined, tok.start),
                byte_to_char(&joined, tok.end),
                res.value.clone(),
            ));
        }
        apply_span_replacements(p, &seg, &mut texts, &replacements);
    }
    Ok(())
}

fn clear_paragraph_content(p: &mut Element, text: &str) {
    let mut flat: Vec<(usize, usize)> = Vec::new();
    for seg in editable_segments(p) {
        flat.extend(seg);
    }
    if !flat.is_empty() {
        let first = flat[0];
        set_tnode_text(elem_at_mut(p, first), text);
        for &path in &flat[1..] {
            set_tnode_text(elem_at_mut(p, path), "");
        }
        return;
    }
    // append a new run cloning the first run's rPr
    let mut template_rpr: Option<Element> = None;
    for child in &p.children {
        if let Node::Element(e) = child {
            if e.is_w("r") {
                for rc in &e.children {
                    if let Node::Element(r) = rc {
                        if r.is_w("rPr") {
                            template_rpr = Some((**r).clone());
                        }
                    }
                }
                break;
            }
        }
    }
    let mut run = Element::w("r");
    if let Some(rpr) = template_rpr {
        run.children.push(Node::Element(Box::new(rpr)));
    }
    let mut t = Element::w("t");
    set_tnode_text(&mut t, text);
    run.children.push(Node::Element(Box::new(t)));
    p.children.push(Node::Element(Box::new(run)));
}

fn clone_paragraph_with_text(p: &Element, text: &str) -> Element {
    let mut clone = p.clone();
    clear_paragraph_content(&mut clone, text);
    clone
}

// ---------------------------------------------------------------------------
// control layer (${block} ${if:…} ${each:…})
// ---------------------------------------------------------------------------

fn is_each_list(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            c.is_alphanumeric() || c == '_' || c == '.' || ('\u{600}'..='\u{6FF}').contains(&c)
        })
}

fn marker_kind(inner: &str) -> bool {
    // IF_RE / IFNOT_RE / EACH_RE / REQ_RE on the stripped inner text
    if let Some(rest) = inner.strip_prefix("if:") {
        return !rest.is_empty();
    }
    if let Some(rest) = inner.strip_prefix("ifnot:") {
        return !rest.is_empty();
    }
    if let Some(rest) = inner.strip_prefix("each:") {
        return is_each_list(rest);
    }
    if let Some(rest) = inner.strip_prefix("req:") {
        return !rest.is_empty();
    }
    false
}

fn marker_of(node: &Node) -> Option<String> {
    let el = match node {
        Node::Element(e) => e,
        Node::Text(_) => return None,
    };
    if !el.is_w("p") {
        return None;
    }
    let text = subtree_text(el);
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix("${")?
        .strip_suffix('}')?
        .trim()
        .to_string();
    if ["block", "/block", "else", "/if", "/each", "titre", "clause"].contains(&inner.as_str()) {
        return Some(inner);
    }
    if marker_kind(&inner) {
        return Some(inner);
    }
    None
}

fn find_end(kids: &[Option<Node>], start: usize, kind: &str) -> Option<usize> {
    let closer = format!("/{kind}");
    for k in start..kids.len() {
        if let Some(n) = &kids[k] {
            if marker_of(n).as_deref() == Some(closer.as_str()) {
                return Some(k);
            }
        }
    }
    None
}

fn value_of(name: &str, ctx: &mut MergeContext) -> Result<String> {
    let tok = Token {
        raw: format!("${{{name}}}"),
        inner: name.to_string(),
        name: name.to_string(),
        filters: Vec::new(),
        start: 0,
        end: 0,
        syntax: Syntax::Primary,
    };
    let res = ctx.resolve(&tok, false).map_err(|e| msg(e.0))?;
    Ok(if res.source == ResolvedSource::Unresolved {
        String::new()
    } else {
        res.value
    })
}

fn eval_expr(expr: &str, ctx: &mut MergeContext) -> Result<bool> {
    let expr = expr.trim();
    if let Some((left, right)) = expr.split_once("!=") {
        return Ok(value_of(left.trim(), ctx)? != right.trim());
    }
    if let Some((left, right)) = expr.split_once('=') {
        return Ok(value_of(left.trim(), ctx)? == right.trim());
    }
    if let Some(rest) = expr.strip_prefix('!') {
        return Ok(value_of(rest, ctx)?.is_empty());
    }
    Ok(!value_of(expr, ctx)?.is_empty())
}

fn holds_clause_tokens(inner: &[Node]) -> bool {
    fn walk(el: &Element) -> bool {
        if el.is_w("p") {
            let text = subtree_text(el);
            if scan(&text)
                .tokens
                .iter()
                .any(|t| t.name == "titre" || t.name == "clause")
            {
                return true;
            }
        }
        el.children
            .iter()
            .any(|c| matches!(c, Node::Element(e) if walk(e)))
    }
    inner
        .iter()
        .any(|n| matches!(n, Node::Element(e) if walk(e)))
}

const CONTAINER_TAGS: [&str; 7] = [
    "body",
    "tbl",
    "tr",
    "tc",
    "txbxContent",
    "sdt",
    "sdtContent",
];

fn expand_container(
    container: &mut Element,
    ctx: &mut MergeContext,
    clauses: &[ClauseText],
    report: &mut RenderReport,
    part: &str,
    depth: usize,
) -> Result<()> {
    if depth > 40 {
        report.add(
            "NESTING_TOO_DEEP",
            "control nesting exceeds the supported depth",
            Severity::Error,
            "",
            part,
        );
        return Ok(());
    }
    let kids: Vec<Node> = std::mem::take(&mut container.children);
    let mut slots: Vec<Option<Node>> = kids.into_iter().map(Some).collect();
    let mut out: Vec<Node> = Vec::new();
    let mut frame_ends: HashSet<usize> = HashSet::new();
    let mut i = 0usize;
    while i < slots.len() {
        let mk = slots[i].as_ref().and_then(marker_of);
        if mk.as_deref() == Some("block") {
            match find_end(&slots, i + 1, "block") {
                None => {
                    report.add(
                        "UNCLOSED_BLOCK",
                        "${block} without ${/block}",
                        Severity::Error,
                        "",
                        part,
                    );
                    out.push(slots[i].take().unwrap());
                    i += 1;
                    continue;
                }
                Some(end) => {
                    let inner: Vec<Node> = slots[i + 1..end]
                        .iter()
                        .map(|s| s.as_ref().unwrap().clone())
                        .collect();
                    if inner
                        .iter()
                        .any(|x| marker_of(x).as_deref() == Some("block"))
                    {
                        report.add(
                            "NESTED_BLOCK",
                            "nested ${block} is not supported (ADR-004)",
                            Severity::Error,
                            "",
                            part,
                        );
                    }
                    if !holds_clause_tokens(&inner) {
                        frame_ends.insert(end);
                        i += 1;
                        continue;
                    }
                    for clause in clauses {
                        let produced = expand_block_inner(&inner, clause, ctx, report, part)?;
                        out.extend(produced);
                        report.clauses_rendered += 1;
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        if frame_ends.contains(&i) {
            i += 1;
            continue;
        }
        // ${if:…} / ${ifnot:…}
        let if_parts: Option<(bool, String)> = mk.as_ref().and_then(|m| {
            if let Some(rest) = m.strip_prefix("ifnot:") {
                if !rest.is_empty() {
                    return Some((true, rest.to_string()));
                }
            }
            if let Some(rest) = m.strip_prefix("if:") {
                if !rest.is_empty() {
                    return Some((false, rest.to_string()));
                }
            }
            None
        });
        if let Some((negate, expr)) = if_parts {
            match find_end(&slots, i + 1, "if") {
                None => {
                    report.add(
                        "UNCLOSED_IF",
                        "${if} without ${/if}",
                        Severity::Error,
                        "",
                        part,
                    );
                    out.push(slots[i].take().unwrap());
                    i += 1;
                    continue;
                }
                Some(end) => {
                    let inner: Vec<Node> = slots[i + 1..end]
                        .iter()
                        .map(|s| s.as_ref().unwrap().clone())
                        .collect();
                    let else_at = inner
                        .iter()
                        .position(|x| marker_of(x).as_deref() == Some("else"));
                    let mut taken = eval_expr(&expr, ctx)?;
                    if negate {
                        taken = !taken;
                    }
                    let branch: &[Node] = match (taken, else_at) {
                        (true, Some(k)) => &inner[..k],
                        (true, None) => &inner[..],
                        (false, Some(k)) => &inner[k + 1..],
                        (false, None) => &[],
                    };
                    for x in branch {
                        out.push(x.clone());
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        // ${each:list}
        let each_list: Option<String> = mk.as_ref().and_then(|m| {
            m.strip_prefix("each:")
                .filter(|l| is_each_list(l))
                .map(|l| l.to_string())
        });
        if let Some(list_name) = each_list {
            match find_end(&slots, i + 1, "each") {
                None => {
                    report.add(
                        "UNCLOSED_EACH",
                        "${each} without ${/each}",
                        Severity::Error,
                        "",
                        part,
                    );
                    out.push(slots[i].take().unwrap());
                    i += 1;
                    continue;
                }
                Some(end) => {
                    let inner: Vec<Node> = slots[i + 1..end]
                        .iter()
                        .map(|s| s.as_ref().unwrap().clone())
                        .collect();
                    let items = ctx.lists.get(&list_name).cloned().unwrap_or_default();
                    for (index, item) in items.iter().enumerate() {
                        let mut text_map = item.clone();
                        text_map
                            .entry("index".to_string())
                            .or_insert_with(|| (index + 1).to_string());
                        for x in &inner {
                            let mut clone = x.clone();
                            if let Node::Element(el) = &mut clone {
                                replace_in_paragraph(el, &text_map, ctx, report, part, None)?;
                            }
                            out.push(clone);
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        if let Some(m) = &mk {
            if ["/block", "/if", "/each", "else", "titre", "clause"].contains(&m.as_str()) {
                out.push(slots[i].take().unwrap());
                i += 1;
                continue;
            }
        }
        // recurse into structural containers, then keep the element
        let mut node = slots[i].take().unwrap();
        if let Node::Element(el) = &mut node {
            if el.name.uri == W_NS && CONTAINER_TAGS.contains(&el.name.local.as_str()) {
                expand_container(el, ctx, clauses, report, part, depth + 1)?;
            }
        }
        out.push(node);
        i += 1;
    }
    container.children = out;
    Ok(())
}

fn expand_block_inner(
    inner: &[Node],
    clause: &ClauseText,
    ctx: &mut MergeContext,
    report: &mut RenderReport,
    part: &str,
) -> Result<Vec<Node>> {
    let lines: Vec<&str> = clause.body.split('\n').collect();
    let lines: Vec<&str> = if lines.is_empty() { vec![""] } else { lines };
    let mut produced: Vec<Node> = Vec::new();
    for x in inner {
        let Node::Element(xel) = x else {
            produced.push(x.clone());
            continue;
        };
        let mk = marker_of(x);
        if mk.as_deref() == Some("titre") {
            let mut clone = xel.clone();
            let map: BTreeMap<String, String> = [("titre".to_string(), clause.title.clone())]
                .into_iter()
                .collect();
            replace_in_paragraph(&mut clone, &map, ctx, report, part, None)?;
            produced.push(Node::Element(Box::new(clone)));
            continue;
        }
        if mk.as_deref() == Some("clause") {
            for line in &lines {
                let mut clone = xel.clone();
                let map: BTreeMap<String, String> = [("clause".to_string(), line.to_string())]
                    .into_iter()
                    .collect();
                replace_in_paragraph(&mut clone, &map, ctx, report, part, None)?;
                produced.push(Node::Element(Box::new(clone)));
            }
            continue;
        }
        let text = subtree_text(xel);
        if text.contains("${clause}") || text.contains("[clause]") {
            for line in &lines {
                let mut clone = xel.clone();
                let map: BTreeMap<String, String> = [
                    ("titre".to_string(), clause.title.clone()),
                    ("clause".to_string(), line.to_string()),
                ]
                .into_iter()
                .collect();
                replace_in_paragraph(&mut clone, &map, ctx, report, part, None)?;
                produced.push(Node::Element(Box::new(clone)));
            }
            continue;
        }
        let mut clone = xel.clone();
        if text.contains("${titre}") || text.contains("[titre]") {
            let map: BTreeMap<String, String> = [("titre".to_string(), clause.title.clone())]
                .into_iter()
                .collect();
            replace_in_paragraph(&mut clone, &map, ctx, report, part, None)?;
        }
        produced.push(Node::Element(Box::new(clone)));
    }
    Ok(produced)
}

fn for_each_paragraph_mut<F: FnMut(&mut Element) -> Result<()>>(
    el: &mut Element,
    f: &mut F,
) -> Result<()> {
    if el.is_w("p") {
        f(el)?;
    }
    for child in &mut el.children {
        if let Node::Element(e) = child {
            for_each_paragraph_mut(e, f)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// public API
// ---------------------------------------------------------------------------

/// Render `template_bytes` with `context`; mirrors `docx_engine.render`.
pub fn render(
    template_bytes: &[u8],
    context: &mut MergeContext,
    clauses: &[ClauseText],
    strict: bool,
    required: &[&str],
) -> Result<(Vec<u8>, RenderReport)> {
    let mut report = RenderReport::default();
    for name in required {
        let tok = Token {
            raw: format!("${{req:{name}}}"),
            inner: format!("req:{name}"),
            name: (*name).to_string(),
            filters: Vec::new(),
            start: 0,
            end: 0,
            syntax: Syntax::Primary,
        };
        let res = context.resolve(&tok, false).map_err(|e| msg(e.0))?;
        if res.source == ResolvedSource::Unresolved || res.value.is_empty() {
            report.add(
                "MISSING_REQUIRED",
                &format!("required value '{name}' is missing"),
                Severity::Error,
                name,
                "",
            );
            report.unresolved.push((*name).to_string());
        }
    }

    let entries = zip_read_entries(template_bytes)?;
    let mut payloads: Vec<(u16, u32, u32, Vec<u8>)> = Vec::with_capacity(entries.len());
    for e in &entries {
        if is_text_part(&e.name) {
            let data = zip_entry_data(e)?;
            if may_hold_tokens(&data) {
                let mut doc = parse_xml(&data)?;
                expand_container(
                    &mut doc.root,
                    context,
                    clauses,
                    &mut report,
                    &e.name.clone(),
                    0,
                )?;
                let part_name = e.name.clone();
                for_each_paragraph_mut(&mut doc.root, &mut |p: &mut Element| {
                    replace_in_paragraph(
                        p,
                        &BTreeMap::new(),
                        context,
                        &mut report,
                        &part_name,
                        None,
                    )
                })?;
                let xml = serialize_xml(&doc);
                let crc = crc32(&xml);
                let comp = deflate_stored(&xml);
                payloads.push((8, crc, xml.len() as u32, comp));
                continue;
            }
            // text part without $/[ : decompressed passthrough below reuses
            // the ORIGINAL compressed payload only when bytes are unchanged;
            // here data == original content, so keep compressed verbatim.
            payloads.push((e.method, e.crc, e.uncomp_size, e.comp.clone()));
        } else {
            payloads.push((e.method, e.crc, e.uncomp_size, e.comp.clone()));
        }
    }
    let payload = zip_write_entries(&entries, &payloads);
    if strict && !report.ok() {
        let message = report
            .errors()
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(msg(if message.is_empty() {
            "unresolved tokens".to_string()
        } else {
            message
        }));
    }
    Ok((payload, report))
}

fn normalize_paragraph(p: &mut Element) -> (usize, String) {
    let mut split_total = 0usize;
    let mut preview_parts: Vec<String> = Vec::new();
    for seg in editable_segments(p) {
        let texts: Vec<String> = seg
            .iter()
            .map(|&path| elem_at_mut(p, path).text_content())
            .collect();
        let joined: String = texts.concat();
        if joined.is_empty() {
            continue;
        }
        preview_parts.push(joined.clone());
        let scan_rep = scan(&joined);
        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for tok in &scan_rep.tokens {
            let (cs, ce) = (
                byte_to_char(&joined, tok.start),
                byte_to_char(&joined, tok.end),
            );
            if runs_covered(cs, ce, &texts) > 1 {
                split_total += 1;
                replacements.push((cs, ce, tok.raw.clone()));
            }
        }
        if !replacements.is_empty() {
            let mut texts_mut = texts;
            apply_span_replacements(p, &seg, &mut texts_mut, &replacements);
        }
    }
    (split_total, preview_parts.concat())
}

fn runs_covered(start: usize, end: usize, texts: &[String]) -> usize {
    let mut cursor = 0usize;
    let mut covered = 0usize;
    for t in texts {
        let n = t.chars().count();
        let (s, e) = (cursor, cursor + n);
        if !(end <= s || start >= e) {
            covered += 1;
        }
        cursor = e;
    }
    covered
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizeFinding {
    pub part: String,
    pub split_tokens: usize,
    pub text: String,
}

/// Re-assemble split tokens and report template health (REQ-TPL-02).
pub fn normalize_template(template_bytes: &[u8]) -> Result<(Vec<u8>, Vec<NormalizeFinding>)> {
    let entries = zip_read_entries(template_bytes)?;
    let mut findings: Vec<NormalizeFinding> = Vec::new();
    let mut payloads: Vec<(u16, u32, u32, Vec<u8>)> = Vec::with_capacity(entries.len());
    for e in &entries {
        if is_text_part(&e.name) {
            let data = zip_entry_data(e)?;
            let mut doc = parse_xml(&data)?;
            let mut part_findings: Vec<NormalizeFinding> = Vec::new();
            // normalize mutably (document order)
            let mut pairs: Vec<(usize, String)> = Vec::new();
            for_each_paragraph_mut(&mut doc.root, &mut |p: &mut Element| {
                pairs.push(normalize_paragraph(p));
                Ok(())
            })?;
            for (split, preview) in pairs {
                if split > 0 {
                    part_findings.push(NormalizeFinding {
                        part: e.name.clone(),
                        split_tokens: split,
                        text: preview.chars().take(120).collect(),
                    });
                }
            }
            if !part_findings.is_empty() {
                findings.extend(part_findings);
                let xml = serialize_xml(&doc);
                payloads.push((8, crc32(&xml), xml.len() as u32, deflate_stored(&xml)));
                continue;
            }
        }
        payloads.push((e.method, e.crc, e.uncomp_size, e.comp.clone()));
    }
    Ok((zip_write_entries(&entries, &payloads), findings))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartInventory {
    pub paragraphs: usize,
    pub tables: usize,
    pub tokens: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateInventory {
    pub parts: BTreeMap<String, PartInventory>,
    pub tokens: Vec<String>,
    pub names: Vec<String>,
    pub has_block: bool,
}

fn count_tag(el: &Element, local: &str) -> usize {
    let mut n = if el.is_w(local) { 1 } else { 0 };
    for c in &el.children {
        if let Node::Element(e) = c {
            n += count_tag(e, local);
        }
    }
    n
}

fn ordered_text_parts<'a>(entries: &'a [ZipEntry]) -> Vec<&'a ZipEntry> {
    let mut text: Vec<&ZipEntry> = entries.iter().filter(|e| is_text_part(&e.name)).collect();
    text.sort_by(|a, b| a.name.cmp(&b.name));
    text
}

/// Raw token stream in document order (for block-nesting analysis).
pub fn template_token_stream(template_bytes: &[u8]) -> Result<Vec<String>> {
    let entries = zip_read_entries(template_bytes)?;
    let mut names: Vec<&ZipEntry> = entries.iter().filter(|e| is_text_part(&e.name)).collect();
    let primary = names
        .iter()
        .position(|e| e.name == "word/document.xml")
        .map(|i| names.remove(i));
    names.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(p) = primary {
        names.insert(0, p);
    }
    let mut stream: Vec<String> = Vec::new();
    for e in names {
        let data = zip_entry_data(e)?;
        let doc = parse_xml(&data)?;
        let text = subtree_text(&doc.root);
        stream.extend(scan(&text).tokens.iter().map(|t| t.raw.clone()));
    }
    Ok(stream)
}

/// Inventory of a template: tokens per part, paragraphs, tables, loops.
pub fn template_tokens(template_bytes: &[u8]) -> Result<TemplateInventory> {
    let entries = zip_read_entries(template_bytes)?;
    let mut parts: BTreeMap<String, PartInventory> = BTreeMap::new();
    let mut all: Vec<String> = Vec::new();
    let mut has_block = false;
    for e in &entries {
        if !is_text_part(&e.name) {
            continue;
        }
        let data = zip_entry_data(e)?;
        let doc = parse_xml(&data)?;
        let text = subtree_text(&doc.root);
        let rep = scan(&text);
        let toks: Vec<String> = rep.tokens.iter().map(|t| t.raw.clone()).collect();
        if text.contains("${block}") {
            has_block = true;
        }
        all.extend(toks.iter().cloned());
        parts.insert(
            e.name.clone(),
            PartInventory {
                paragraphs: count_tag(&doc.root, "p"),
                tables: count_tag(&doc.root, "tbl"),
                tokens: toks,
            },
        );
    }
    let unique: BTreeSet<String> = all.into_iter().collect();
    let tokens: Vec<String> = unique.iter().cloned().collect();
    let joined = tokens.concat();
    let mut name_set: BTreeSet<String> = BTreeSet::new();
    for t in scan(&joined).tokens {
        if !t.is_control() {
            name_set.insert(t.name.clone());
        }
    }
    Ok(TemplateInventory {
        parts,
        tokens,
        names: name_set.into_iter().collect(),
        has_block,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedTextTokens {
    pub dollar_tokens: Vec<String>,
    pub bracket_vars: Vec<String>,
}

fn collect_paragraphs<'a>(el: &'a Element, out: &mut Vec<&'a Element>) {
    if el.is_w("p") {
        out.push(el);
    }
    for c in &el.children {
        if let Node::Element(e) = c {
            collect_paragraphs(e, out);
        }
    }
}

/// Inspect a rendered DOCX for surviving `${…}` / `[…]` tokens.
pub fn rendered_text_tokens(docx_bytes: &[u8]) -> Result<RenderedTextTokens> {
    let entries = zip_read_entries(docx_bytes)?;
    let mut dollar: BTreeSet<String> = BTreeSet::new();
    let mut bracket: BTreeSet<String> = BTreeSet::new();
    for e in &entries {
        if !is_text_part(&e.name) {
            continue;
        }
        let data = zip_entry_data(e)?;
        let doc = parse_xml(&data)?;
        let mut paras: Vec<&Element> = Vec::new();
        collect_paragraphs(&doc.root, &mut paras);
        for p in paras {
            let mut texts: Vec<String> = Vec::new();
            for seg in editable_segments(p) {
                let mut joined = String::new();
                for &path in &seg {
                    let run = match &p.children[path.0] {
                        Node::Element(r) => r,
                        Node::Text(_) => unreachable!(),
                    };
                    let t = match &run.children[path.1] {
                        Node::Element(t) => t,
                        Node::Text(_) => unreachable!(),
                    };
                    joined.push_str(&t.text_content());
                }
                texts.push(joined);
            }
            for child in &p.children {
                if let Node::Element(ce) = child {
                    if ce.name.uri == W_NS && PARA_BARRIER.contains(&ce.name.local.as_str()) {
                        texts.push(subtree_text(ce));
                    }
                }
            }
            for joined in texts {
                if joined.is_empty() {
                    continue;
                }
                for tok in scan(&joined).tokens {
                    if tok.syntax == Syntax::Primary {
                        dollar.insert(tok.raw.clone());
                    } else {
                        bracket.insert(tok.raw.clone());
                    }
                }
            }
        }
    }
    Ok(RenderedTextTokens {
        dollar_tokens: dollar.into_iter().collect(),
        bracket_vars: bracket.into_iter().collect(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedParagraph {
    pub part: String,
    pub paragraph_index: usize,
    pub text: String,
}

/// Visible text of every paragraph across document, headers, footers.
pub fn rendered_paragraphs(docx_bytes: &[u8]) -> Result<Vec<RenderedParagraph>> {
    let entries = zip_read_entries(docx_bytes)?;
    let mut out: Vec<RenderedParagraph> = Vec::new();
    for e in ordered_text_parts(&entries) {
        let data = zip_entry_data(e)?;
        let doc = parse_xml(&data)?;
        let mut paras: Vec<&Element> = Vec::new();
        collect_paragraphs(&doc.root, &mut paras);
        for (idx, p) in paras.into_iter().enumerate() {
            let mut text = String::new();
            for seg in editable_segments(p) {
                for &path in &seg {
                    let run = match &p.children[path.0] {
                        Node::Element(r) => r,
                        Node::Text(_) => unreachable!(),
                    };
                    let t = match &run.children[path.1] {
                        Node::Element(t) => t,
                        Node::Text(_) => unreachable!(),
                    };
                    text.push_str(&t.text_content());
                }
            }
            out.push(RenderedParagraph {
                part: e.name.clone(),
                paragraph_index: idx,
                text,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_from(values: &[(&str, &str)]) -> MergeContext {
        let mut values_map = BTreeMap::new();
        for (k, v) in values {
            values_map.insert(k.to_string(), v.to_string());
        }
        MergeContext::new(values_map, BTreeMap::new(), BTreeMap::new(), &[])
    }

    fn clause(title: &str, body: &str) -> ClauseText {
        ClauseText {
            title: title.to_string(),
            body: body.to_string(),
        }
    }

    #[test]
    fn boal_render_with_values() {
        let raw = matn_templates::bundled_template_bytes("boal").unwrap();
        let mut ctx = ctx_from(&[
            ("boal_text_fr", "TEXTE FRANCAIS ICI"),
            ("boal_text_ar", "النص العربي هنا"),
        ]);
        let (out, report) = render(raw, &mut ctx, &[], false, &[]).unwrap();
        assert!(report.ok(), "report: {:?}", report.diagnostics);
        assert_eq!(report.resolved, 2);
        let paras = rendered_paragraphs(&out).unwrap();
        let texts: Vec<&str> = paras
            .iter()
            .filter(|p| p.part == "word/document.xml")
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(
            texts,
            vec![
                "RÉPUBLIQUE ALGÉRIENNE DÉMOCRATIQUE ET POPULAIRE",
                "BULLETIN OFFICIEL DES ANNONCES LÉGALES (B.O.A.L)",
                "",
                "--- TEXTE EN FRANÇAIS ---",
                "TEXTE FRANCAIS ICI",
                "",
                "--- النص باللغة العربية ---",
                "النص العربي هنا",
            ]
        );
    }

    #[test]
    fn acte_block_expansion_empty_context() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let mut ctx = ctx_from(&[]);
        let clauses = vec![clause("البند الأول", "نص البند الأول\nسطر ثانٍ من البند")];
        let (out, report) = render(raw, &mut ctx, &clauses, false, &[]).unwrap();
        assert_eq!(report.clauses_rendered, 1);
        let unresolved: BTreeSet<&str> = report.unresolved.iter().map(|s| s.as_str()).collect();
        assert_eq!(
            unresolved,
            [
                "anne2lettre_acte",
                "date_acte",
                "jourmois2lettre_acte",
                "num_acte",
                "office_addr",
                "office_name",
                "tasjil_acte",
                "type_acte"
            ]
            .into_iter()
            .collect::<BTreeSet<_>>()
        );
        let paras = rendered_paragraphs(&out).unwrap();
        let doc: Vec<&RenderedParagraph> = paras
            .iter()
            .filter(|p| p.part == "word/document.xml")
            .collect();
        assert_eq!(doc.len(), 16);
        assert_eq!(doc[7].text, "البند الأول");
        assert_eq!(doc[8].text, "نص البند الأول");
        assert_eq!(doc[9].text, "سطر ثانٍ من البند");
        // unresolved tokens survived visibly for the VAL-01 gate to catch
        let resid = rendered_text_tokens(&out).unwrap();
        assert!(resid.dollar_tokens.contains(&"${type_acte}".to_string()));
    }

    #[test]
    fn acte_render_with_values_ok() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let mut ctx = ctx_from(&[
            ("type_acte", "بيع عقار"),
            ("date_acte", "2026/03/04"),
            ("num_acte", "125-2026"),
            ("office_name", "مكتب الأستاذ"),
            ("office_addr", "الجزائر"),
            ("anne2lettre_acte", "ألفان وستة وعشرون (2026)"),
            ("jourmois2lettre_acte", "الرابع من مارس (2026/03/04)"),
            ("tasjil_acte", "مسجل بـX تحت رقم 1"),
        ]);
        let clauses = vec![clause("البند الأول", "نص البند الأول\nسطر ثانٍ من البند")];
        let (out, report) = render(raw, &mut ctx, &clauses, false, &[]).unwrap();
        assert!(report.ok(), "diags: {:?}", report.diagnostics);
        assert_eq!(report.resolved, 8);
        let paras = rendered_paragraphs(&out).unwrap();
        let doc: Vec<&RenderedParagraph> = paras
            .iter()
            .filter(|p| p.part == "word/document.xml")
            .collect();
        assert_eq!(doc[0].text, "بيع عقار");
        assert_eq!(
            doc[6].text,
            "لدى المكتب العمومي للتوثيق مكتب الأستاذ  الكائن مقره الجزائر, الموقع أدناه."
        );
        assert_eq!(doc[15].text, "مسجل بـX تحت رقم 1");
        let resid = rendered_text_tokens(&out).unwrap();
        assert!(
            resid.dollar_tokens.is_empty() && resid.bracket_vars.is_empty(),
            "residue: {:?}",
            resid
        );
    }

    #[test]
    fn template_inventory_acte() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let inv = template_tokens(raw).unwrap();
        assert!(inv.has_block);
        assert_eq!(
            inv.names,
            vec![
                "anne2lettre_acte",
                "date_acte",
                "jourmois2lettre_acte",
                "num_acte",
                "office_addr",
                "office_name",
                "tasjil_acte",
                "type_acte"
            ]
        );
        assert_eq!(inv.parts["word/document.xml"].paragraphs, 17);
        assert_eq!(inv.parts["word/document.xml"].tables, 0);
        let stream = template_token_stream(raw).unwrap();
        assert_eq!(
            stream,
            vec![
                "${type_acte}",
                "${date_acte}",
                "${num_acte}",
                "${office_name}",
                "${office_addr}",
                "${block}",
                "${titre}",
                "${clause}",
                "${/block}",
                "${anne2lettre_acte}",
                "${jourmois2lettre_acte}",
                "${tasjil_acte}"
            ]
        );
    }

    #[test]
    fn normalize_split_run_reassembles() {
        let xml = "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>${office_</w:t></w:r><w:r><w:t>name}</w:t></w:r></w:p></w:body></w:document>";
        let mut doc = parse_xml(xml.as_bytes()).unwrap();
        let mut found = None;
        for_each_paragraph_mut(&mut doc.root, &mut |p: &mut Element| {
            found = Some(normalize_paragraph(p));
            Ok(())
        })
        .unwrap();
        assert_eq!(found, Some((1, "${office_name}".to_string())));
        let mut texts = Vec::new();
        if let Node::Element(body) = &doc.root.children[0] {
            if let Node::Element(p) = &body.children[0] {
                for run in &p.children {
                    if let Node::Element(r) = run {
                        let mut joined = String::new();
                        for tn in &r.children {
                            if let Node::Element(t) = tn {
                                joined.push_str(&t.text_content());
                            }
                        }
                        texts.push(joined);
                    }
                }
            }
        }
        assert_eq!(texts, vec!["${office_name}".to_string(), String::new()]);
    }

    #[test]
    fn zip_roundtrip_and_inflate_golden() {
        let raw = matn_templates::bundled_template_bytes("acte").unwrap();
        let entries = zip_read_entries(raw).unwrap();
        let doc = entries
            .iter()
            .find(|e| e.name == "word/document.xml")
            .unwrap();
        let data = zip_entry_data(doc).unwrap();
        assert_eq!(data.len(), 23232); // pinned golden (infolist, acte.docx)
                                       // deflate-stored round trip through our own inflater
        let sample: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(inflate(&deflate_stored(&sample)).unwrap(), sample);
        assert_eq!(inflate(&deflate_stored(&[])).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn field_instruction_text_is_protected() {
        // token inside fldChar begin..separate (instruction) must survive;
        // the result-segment token resolves normally.
        let xml = concat!(
            "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p>",
            "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>",
            "<w:r><w:instrText>${office_name}</w:instrText></w:r>",
            "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
            "<w:r><w:t>${office_name}</w:t></w:r>",
            "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>",
            "</w:p></w:body></w:document>"
        );
        let mut doc = parse_xml(xml.as_bytes()).unwrap();
        let mut ctx = ctx_from(&[("office_name", "مكتب الأستاذ")]);
        let mut report = RenderReport::default();
        for_each_paragraph_mut(&mut doc.root, &mut |p: &mut Element| {
            replace_in_paragraph(
                p,
                &BTreeMap::new(),
                &mut ctx,
                &mut report,
                "word/document.xml",
                None,
            )
        })
        .unwrap();
        let ser = String::from_utf8_lossy(&serialize_xml(&doc)).into_owned();
        assert!(
            ser.contains("<w:instrText>${office_name}</w:instrText>"),
            "instr damaged: {ser}"
        );
        assert!(
            ser.contains(">مكتب الأستاذ</w:t>"),
            "result not resolved: {ser}"
        );
    }
}
