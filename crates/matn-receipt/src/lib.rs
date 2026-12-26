//! وصل تسليم قابل للطبع — DOCX يُبنى من الصفر بلا قالب خارجي.
//!
//! Port of `receipt.py`. The receipt is an internal delivery document,
//! so it is built from text paragraphs (no office template), sealed with
//! the party fingerprint/date, and stored in the vault like any
//! generated file. The build is **time-fixed** (ZIP timestamps pinned to
//! 1980-01-01) so rebuilding the same inputs yields the same bytes —
//! the same condition applied to release packages.
//!
//! Byte-level difference from the reference: Python's `zipfile` writes
//! DEFLATE-compressed entries; this port writes stored (uncompressed)
//! entries with identical XML payloads and layout. The DOCX is equally
//! valid and still deterministic; `extract_text` reads stored entries
//! (its own writer's output).

pub const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

const CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>";

const RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>";

/// DOS date for 1980-01-01 (the pinned ZIP timestamp).
const DOS_DATE_1980_01_01: u16 = (1 << 5) | 1;
const DOS_TIME_MIDNIGHT: u16 = 0;

// ---------------------------------------------------------------------------
// CRC-32 (IEEE 802.3, polynomial 0xEDB88320)
// ---------------------------------------------------------------------------

const fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB88320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = build_crc_table();

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = CRC_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

// ---------------------------------------------------------------------------
// XML helpers
// ---------------------------------------------------------------------------

/// `xml.sax.saxutils.escape` equivalent: `&`, `<`, `>` (quotes untouched).
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// فقرة RTL بخطّ عربي افتراضي — بلا أنماط خارجية.
pub fn paragraph_xml(text: &str, bold: bool, size: u32, align: &str) -> String {
    let mut run_props = format!("<w:sz w:val=\"{size}\"/><w:rtl/>");
    if bold {
        run_props.push_str("<w:b/>");
    }
    format!(
        "<w:p><w:pPr><w:bidi/><w:jc w:val=\"{align}\"/></w:pPr><w:r><w:rPr>{run_props}</w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
        xml_escape(text)
    )
}

pub fn document_xml(title: &str, lines: &[String], footer: &str) -> String {
    let mut body = String::new();
    body.push_str(&paragraph_xml(title, true, 32, "center"));
    for line in lines {
        body.push_str(&paragraph_xml(line, false, 24, "right"));
    }
    if !footer.is_empty() {
        body.push_str(&paragraph_xml(footer, false, 20, "right"));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document xmlns:w=\"{W_NS}\"><w:body>{body}<w:sectPr><w:bidi/></w:sectPr></w:body></w:document>"
    )
}

// ---------------------------------------------------------------------------
// Deterministic ZIP writer (stored entries, pinned timestamps)
// ---------------------------------------------------------------------------

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let offset = out.len() as u32;
        // Local file header.
        put_u32(&mut out, 0x0403_4B50);
        put_u16(&mut out, 20); // version needed
        put_u16(&mut out, 0); // flags
        put_u16(&mut out, 0); // method: stored
        put_u16(&mut out, DOS_TIME_MIDNIGHT);
        put_u16(&mut out, DOS_DATE_1980_01_01);
        put_u32(&mut out, crc);
        put_u32(&mut out, data.len() as u32);
        put_u32(&mut out, data.len() as u32);
        put_u16(&mut out, name_bytes.len() as u16);
        put_u16(&mut out, 0); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);
        // Central directory record.
        put_u32(&mut central, 0x0201_4B50);
        put_u16(&mut central, 20); // version made by
        put_u16(&mut central, 20); // version needed
        put_u16(&mut central, 0); // flags
        put_u16(&mut central, 0); // method
        put_u16(&mut central, DOS_TIME_MIDNIGHT);
        put_u16(&mut central, DOS_DATE_1980_01_01);
        put_u32(&mut central, crc);
        put_u32(&mut central, data.len() as u32);
        put_u32(&mut central, data.len() as u32);
        put_u16(&mut central, name_bytes.len() as u16);
        put_u16(&mut central, 0); // extra
        put_u16(&mut central, 0); // comment
        put_u16(&mut central, 0); // disk
        put_u16(&mut central, 0); // internal attrs
        put_u32(&mut central, 0); // external attrs
        put_u32(&mut central, offset);
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory.
    put_u32(&mut out, 0x0605_4B50);
    put_u16(&mut out, 0);
    put_u16(&mut out, 0);
    put_u16(&mut out, entries.len() as u16);
    put_u16(&mut out, entries.len() as u16);
    put_u32(&mut out, central.len() as u32);
    put_u32(&mut out, cd_offset);
    put_u16(&mut out, 0);
    out
}

/// يبني DOCX الوصل من عنوان وأسطر ويعيد البايتات (PK…).
pub fn build_receipt(title: &str, lines: &[String], footer: &str) -> Vec<u8> {
    let document = document_xml(title, lines, footer);
    zip_stored(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", RELS.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ])
}

// ---------------------------------------------------------------------------
// Text extraction (stored-entry reader)
// ---------------------------------------------------------------------------

fn get_u16(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn get_u32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Read one stored entry by name from a ZIP archive (local-header walk).
/// Returns None for missing entries or compressed ones (not inflated here).
pub fn zip_read_stored(data: &[u8], wanted: &str) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos + 30 <= data.len() {
        if get_u32(data, pos)? != 0x0403_4B50 {
            return None;
        }
        let method = get_u16(data, pos + 8)?;
        let comp_size = get_u32(data, pos + 18)? as usize;
        let name_len = get_u16(data, pos + 26)? as usize;
        let extra_len = get_u16(data, pos + 28)? as usize;
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let name = std::str::from_utf8(data.get(name_start..name_start + name_len)?).ok()?;
        if name == wanted {
            if method != 0 {
                return None;
            }
            return data
                .get(data_start..data_start + comp_size)
                .map(|s| s.to_vec());
        }
        pos = data_start + comp_size;
    }
    None
}

fn xml_unescape(text: &str) -> String {
    // Same replacement order as the reference: &amp; first.
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// نصّ الوثيقة كما هو داخلها — يُستخدم للتحقق لا للعرض.
pub fn extract_text(payload: &[u8]) -> String {
    let Some(xml_bytes) = zip_read_stored(payload, "word/document.xml") else {
        return String::new();
    };
    let xml = String::from_utf8_lossy(&xml_bytes);
    let mut lines: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    while let Some(p_start) = xml[cursor..].find("<w:p") {
        let p_start = cursor + p_start;
        let Some(p_end_rel) = xml[p_start..].find("</w:p>") else {
            break;
        };
        let p_end = p_start + p_end_rel + "</w:p>".len();
        let paragraph = &xml[p_start..p_end];
        let mut text = String::new();
        let mut pcursor = 0usize;
        while pcursor < paragraph.len() {
            let Some(t_start_rel) = paragraph[pcursor..].find("<w:t") else {
                break;
            };
            let t_start = pcursor + t_start_rel;
            let Some(gt_rel) = paragraph[t_start..].find('>') else {
                break;
            };
            let inner_start = t_start + gt_rel + 1;
            let Some(close_rel) = paragraph[inner_start..].find("</w:t>") else {
                break;
            };
            text.push_str(&paragraph[inner_start..inner_start + close_rel]);
            pcursor = inner_start + close_rel + "</w:t>".len();
        }
        lines.push(xml_unescape(&text));
        cursor = p_end;
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden: ce.receipt.extract_text(receipt.build_receipt(...)) round-trip.
    const TITLE: &str = "وصل تسليم";
    fn golden_lines() -> Vec<String> {
        vec![
            "استلم السيد أحمد العقد رقم 980/2026".into(),
            "الطرف الثاني: شركة الأمل <&>".into(),
        ]
    }

    #[test]
    fn golden_roundtrip() {
        let doc = build_receipt(TITLE, &golden_lines(), "مَتْن");
        assert!(doc.starts_with(b"PK\x03\x04"));
        let text = extract_text(&doc);
        assert_eq!(
            text,
            "وصل تسليم\nاستلم السيد أحمد العقد رقم 980/2026\nالطرف الثاني: شركة الأمل <&>\nمَتْن"
        );
    }

    #[test]
    fn deterministic_bytes() {
        let a = build_receipt(TITLE, &golden_lines(), "مَتْن");
        let b = build_receipt(TITLE, &golden_lines(), "مَتْن");
        assert_eq!(a, b);
        // Different footer → different bytes (fingerprint must notice).
        let c = build_receipt(TITLE, &golden_lines(), "أخرى");
        assert_ne!(a, c);
    }

    #[test]
    fn paragraph_and_crc() {
        assert_eq!(
            paragraph_xml("نص", true, 32, "center"),
            "<w:p><w:pPr><w:bidi/><w:jc w:val=\"center\"/></w:pPr><w:r><w:rPr><w:sz w:val=\"32\"/><w:rtl/><w:b/></w:rPr><w:t xml:space=\"preserve\">نص</w:t></w:r></w:p>"
        );
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926); // standard CRC-32 check value
        assert_eq!(crc32(b""), 0);
        assert_eq!(xml_escape("<a&b>"), "&lt;a&amp;b&gt;");
    }

    #[test]
    fn structure_entries_present() {
        let doc = build_receipt("ت", &["س".into()], "");
        assert!(zip_read_stored(&doc, "[Content_Types].xml").is_some());
        assert!(zip_read_stored(&doc, "_rels/.rels").is_some());
        assert!(zip_read_stored(&doc, "word/document.xml").is_some());
        assert!(zip_read_stored(&doc, "missing.xml").is_none());
        // Footer omitted → only title + one line.
        assert_eq!(extract_text(&doc), "ت\nس");
    }
}
