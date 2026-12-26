//! Matn command host for the WordCraft desktop shell.
//!
//! This library is the application-level bridge described in the
//! Phase-2 plan: `wordcraft_ui_egui::AppExtension` is the generic port
//! (no Matn types in the engine or the UI crate), and [`MatnHost`] is
//! Matn's implementation. It carries the Matn context (profile
//! directory, freeze state) that plain `CommandSpec` function pointers
//! cannot, and every document edit it makes goes through
//! `wordcraft_engine::Session::run`, so Matn actions join the ordinary
//! undo history and fail pristine (compute first, mutate once).
//!
//! First slice only: context info, an Arabic tafqeet insertion built on
//! `matn-arabic`, and the freeze guard consulted before every unclaimed
//! engine command. Lifecycle/depot binding, variables/clauses inside
//! the document model, and the Matn panel come in later slices; the
//! freeze flag here is host state, not yet the approval record.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use wordcraft_engine::Session;
use wordcraft_ui_egui::AppExtension;

/// The `matn.*` command ids this host claims.
pub const MATN_COMMANDS: &[&str] = &[
    "matn.context.info",
    "matn.document.freeze",
    "matn.number.tafqeet",
    "matn.panel.toggle",
];

/// Matn-side application context injected into the WordCraft shell.
#[derive(Debug, Clone)]
pub struct MatnContext {
    profile_dir: PathBuf,
}

impl MatnContext {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self { profile_dir }
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }
}

/// Matn's [`AppExtension`] implementation, installed by the desktop
/// host (`vendor/wordcraft/apps/wordcraft/src/main.rs`, `matn` feature).
pub struct MatnHost {
    context: MatnContext,
    panel_open: bool,
    amount_input: String,
    panel_notice: Option<String>,
}

impl MatnHost {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self {
            context: MatnContext::new(profile_dir),
            panel_open: false,
            amount_input: "5888.64".to_string(),
            panel_notice: None,
        }
    }

    pub fn context(&self) -> &MatnContext {
        &self.context
    }

    fn next_bookmark(session: &Session) -> Result<String, String> {
        let existing: std::collections::HashSet<String> =
            session.doc.bookmarks().into_iter().map(|(name, _)| name).collect();
        (1u32..=99_999)
            .map(|n| format!("MatnAmount{n}"))
            .find(|name| !existing.contains(name))
            .ok_or_else(|| "تعذّر إنشاء اسم إشارة مرجعية فريد للمبلغ".to_string())
    }

    fn insert_tafqeet(session: &mut Session, amount: &str, key: &str) -> Result<Value, String> {
        if session.sel.focus.story != wordcraft_doc::StoryRef::Body {
            return Err("أدرج حقل المبلغ في متن العقد، وليس في الرأس أو التذييل".into());
        }
        if !session.sel.is_collapsed() {
            return Err("ضع المؤشر في موضع الإدراج دون تحديد نص".into());
        }
        if session.doc.control_at(&session.sel.focus).is_some() {
            return Err("لا يمكن إنشاء متغير مبلغ داخل عنصر تحكم آخر".into());
        }
        let amount = amount.trim();
        let words = matn_arabic::amount_to_words(amount)
            .map_err(|e| format!("تفقيط غير صالح: {e}"))?;
        let key: String = key.chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
            .take(48)
            .collect();
        if key.is_empty() {
            return Err("مفتاح المتغير غير صالح".into());
        }
        let tag = format!("matn.variable.amount.{key}");
        let bookmark = Self::next_bookmark(session)?;
        let field_instr = format!("REF {bookmark} \\* MatnTafqeet");
        session.run(
            "developer.richText",
            &json!({
                "title": "المبلغ",
                "tag": tag,
                "value": amount,
                "bookmark": bookmark,
                "fieldInstr": field_instr,
                "fieldResult": words,
                "fieldSeparator": " — ",
            }),
        ).map_err(|e| e.to_string())?;
        Ok(json!({ "amount": amount, "words": words, "tag": tag, "bookmark": bookmark, "field": field_instr }))
    }
}

impl AppExtension for MatnHost {
    fn handles(&self, id: &str) -> bool {
        id.starts_with("matn.")
    }

    fn run(&mut self, session: &mut Session, id: &str, params: &Value) -> Result<Value, String> {
        match id {
            "matn.context.info" => Ok(json!({
                "app": "matn",
                "profileDir": self.context.profile_dir.to_string_lossy(),
                "frozen": session.doc.settings.protection.as_deref().is_some_and(|mode| mode != "none"),
                "protection": session.doc.settings.protection,
                "commands": MATN_COMMANDS,
            })),
            "matn.document.freeze" => {
                let frozen = params
                    .get("frozen")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "المعامل frozen مطلوب (true/false)".to_string())?;
                let currently_frozen = session.doc.settings.protection.as_deref().is_some_and(|mode| mode != "none");
                if frozen == currently_frozen {
                    return Ok(json!({ "frozen": currently_frozen, "protection": session.doc.settings.protection }));
                }
                let result = if frozen {
                    session.run("review.restrict", &json!({ "mode": "readOnly" }))
                } else {
                    session.run("review.restrict", &json!({ "stop": true }))
                }.map_err(|e| e.to_string())?;
                Ok(json!({
                    "frozen": session.doc.settings.protection.as_deref().is_some_and(|mode| mode != "none"),
                    "protection": result.get("protection").cloned().unwrap_or(Value::Null),
                }))
            }
            "matn.panel.toggle" => {
                self.panel_open = !self.panel_open;
                Ok(json!({ "open": self.panel_open }))
            }
            "matn.number.tafqeet" => {
                let amount = match params.get("amount") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err("المعامل amount مطلوب (نص أو عدد)".to_string()),
                };
                let key = params.get("key").and_then(Value::as_str).unwrap_or("amount");
                Self::insert_tafqeet(session, &amount, key)
            }
            _ => Err(format!("أمر مَتْن غير معروف: {id}")),
        }
    }

    fn status_bar_action(&self) -> Option<(String, String, Value)> {
        Some((
            if self.panel_open {
                "إخفاء مساحة مَتْن".to_string()
            } else {
                "فتح مساحة مَتْن".to_string()
            },
            "matn.panel.toggle".to_string(),
            json!({}),
        ))
    }

    fn panel_open(&self) -> bool {
        self.panel_open
    }

    fn show_panel(&mut self, ui: &mut egui::Ui, session: &mut Session) {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.heading("مَتْن");
                if ui.small_button("إغلاق").clicked() {
                    self.panel_open = false;
                }
            });
            ui.label("أدوات مَتْن داخل محرر WordCraft الأصلي.");
            ui.separator();

            ui.heading("التفقيط");
            ui.label("يُخزّن الرقم داخل عنصر تحكم Word، وتُعرض الكلمات بحقل REF قابل للتحديث.");
            ui.add(
                egui::TextEdit::singleline(&mut self.amount_input)
                    .hint_text("مثال: 5888.64")
                    .desired_width(f32::INFINITY),
            );
            if ui.button("إدراج التفقيط عند المؤشر").clicked() {
                let amount = self.amount_input.trim().to_string();
                self.panel_notice = Some(match Self::insert_tafqeet(session, &amount, "amount") {
                    Ok(result) => format!("أُنشئ متغير المبلغ {} مع حقل تفقيط مرتبط.", result["tag"].as_str().unwrap_or("")),
                    Err(error) => error,
                });
            }
            if let Some(notice) = self.panel_notice.as_deref() {
                ui.label(notice);
            }

            ui.separator();
            ui.label("ربط هذا المستند بملف الإيداع والاعتماد والفهرسة لم يُفعّل بعد.");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::Document;
    use wordcraft_ui_egui::AppExtension as _;

    fn session() -> Session {
        Session::new(Document::from_text("نص ثابت"))
    }

    fn host() -> MatnHost {
        MatnHost::new(PathBuf::from("/tmp/matn-profile-test"))
    }

    #[test]
    fn context_info_reports_profile_and_commands() {
        let mut s = session();
        let mut h = host();
        let info = h.run(&mut s, "matn.context.info", &json!({})).unwrap();
        assert_eq!(info["profileDir"], json!("/tmp/matn-profile-test"));
        assert_eq!(info["frozen"], json!(false));
        assert_eq!(info["commands"], json!(MATN_COMMANDS));
    }

    #[test]
    fn panel_toggle_is_exposed_as_a_real_host_panel() {
        let mut s = session();
        let mut h = host();
        assert!(!h.panel_open());
        let (label, command, params) = h.status_bar_action().unwrap();
        assert_eq!(label, "فتح مساحة مَتْن");
        assert_eq!(command, "matn.panel.toggle");
        h.run(&mut s, &command, &params).unwrap();
        assert!(h.panel_open());
        assert_eq!(h.status_bar_action().unwrap().0, "إخفاء مساحة مَتْن");
        h.run(&mut s, &command, &params).unwrap();
        assert!(!h.panel_open());
    }

    #[test]
    fn tafqeet_is_stored_as_a_word_control_with_a_linked_ref_field() {
        let mut s = session();
        let mut h = host();
        let result = h.run(&mut s, "matn.number.tafqeet", &json!({ "amount": "5888.64", "key": "price" })).unwrap();
        let words = matn_arabic::amount_to_words("5888.64").unwrap();
        assert_eq!(result["words"], json!(words));
        assert_eq!(result["tag"], json!("matn.variable.amount.price"));
        let control = s.doc.control_ranges(wordcraft_doc::StoryRef::Body).into_iter()
            .find(|range| range.control.tag == "matn.variable.amount.price")
            .expect("Matn amount is a real content control");
        assert!(!control.control.showing_placeholder);
        assert_eq!(s.doc.control_text(&control), format!("5888.64 — {words}"));
        let bookmark = result["bookmark"].as_str().unwrap();
        assert!(s.doc.bookmarks().iter().any(|(name, _)| name == bookmark));
        let field_instr = result["field"].as_str().unwrap();
        let has_field = s.doc.para_paths(wordcraft_doc::StoryRef::Body).into_iter().any(|path| {
            s.doc.para(wordcraft_doc::StoryRef::Body, &path).is_some_and(|para| {
                para.objects.iter().any(|object| matches!(object,
                    wordcraft_doc::InlineObject::Field { instr, result, .. } if instr == field_instr && result == &words
                ))
            })
        });
        assert!(has_field);
        assert!(s.run("edit.undo", &json!({})).is_ok());
        assert!(s.doc.control_ranges(wordcraft_doc::StoryRef::Body).is_empty());
    }

    #[test]
    fn matn_ref_switch_recalculates_the_field_from_its_bookmark_on_f9() {
        let mut s = session();
        let mut h = host();
        let result = h.run(&mut s, "matn.number.tafqeet", &json!({ "amount": "125.50" })).unwrap();
        let words = matn_arabic::amount_to_words("125.50").unwrap();
        let field_instr = result["field"].as_str().unwrap().to_string();
        for path in s.doc.para_paths(wordcraft_doc::StoryRef::Body) {
            let para = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &path).unwrap();
            for object in &mut para.objects {
                if let wordcraft_doc::InlineObject::Field { instr, result, .. } = object {
                    if instr == &field_instr { *result = "stale".to_string(); }
                }
            }
        }
        s.run("references.updateFields", &json!({ "all": true })).unwrap();
        let recalculated = s.doc.para_paths(wordcraft_doc::StoryRef::Body).into_iter().any(|path| {
            s.doc.para(wordcraft_doc::StoryRef::Body, &path).is_some_and(|para| {
                para.objects.iter().any(|object| matches!(object,
                    wordcraft_doc::InlineObject::Field { instr, result, .. } if instr == &field_instr && result == &words
                ))
            })
        });
        assert!(recalculated, "F9 should calculate Arabic words from the raw bookmark value");
    }

    #[test]
    fn invalid_amount_fails_pristine() {
        let mut s = session();
        let mut h = host();
        let before = s.run("review.wordCount", &json!({})).unwrap();
        assert!(h.run(&mut s, "matn.number.tafqeet", &json!({ "amount": "abc" })).is_err());
        let after = s.run("review.wordCount", &json!({})).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn freeze_uses_wordcraft_read_only_protection() {
        let mut s = session();
        let mut h = host();
        h.run(&mut s, "matn.document.freeze", &json!({ "frozen": true })).unwrap();
        assert_eq!(s.doc.settings.protection.as_deref(), Some("readOnly"));
        assert!(s.run("text.insert", &json!({ "text": "ممنوع" })).is_err());
        assert!(h.run(&mut s, "matn.number.tafqeet", &json!({ "amount": "1" })).is_err());
        h.run(&mut s, "matn.document.freeze", &json!({ "frozen": false })).unwrap();
        assert!(s.doc.settings.protection.is_none());
        assert!(s.run("text.insert", &json!({ "text": "مسموح" })).is_ok());
    }

    #[test]
    fn unknown_matn_command_is_an_error() {
        let mut s = session();
        let mut h = host();
        assert!(h.handles("matn.unknown"));
        assert!(h.run(&mut s, "matn.unknown", &json!({})).is_err());
        assert!(!h.handles("text.insert"));
    }
}
