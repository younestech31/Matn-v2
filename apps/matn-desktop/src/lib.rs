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
    frozen: bool,
}

impl MatnContext {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self { profile_dir, frozen: false }
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }
}

/// Whether `id` may run while the document is frozen. Navigation,
/// selection, view changes, reading/review queries, saving and
/// exporting do not alter the approved content; everything else is
/// denied by default until the lifecycle binding (Phase 4) replaces
/// this allow-list with the acta's real rules.
fn frozen_allows(id: &str) -> bool {
    id.starts_with("caret.")
        || id.starts_with("select.")
        || id.starts_with("view.")
        || id.starts_with("ui.")
        || matches!(
            id,
            "file.info"
                | "file.save"
                | "file.saveAs"
                | "file.exportPdf"
                | "file.exportPng"
                | "file.print"
                | "review.wordCount"
                | "review.spelling"
                | "review.issues"
                | "review.suggestions"
                | "review.thesaurus"
                | "matn.context.info"
        )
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

    fn insert_tafqeet(session: &mut Session, amount: &str) -> Result<String, String> {
        // Compute first: invalid input cannot change the live document.
        let words = matn_arabic::amount_to_words(amount)
            .map_err(|e| format!("تفقيط غير صالح: {e}"))?;
        session
            .run("text.insert", &json!({ "text": words }))
            .map_err(|e| e.to_string())?;
        Ok(words)
    }
}

impl AppExtension for MatnHost {
    fn handles(&self, id: &str) -> bool {
        id.starts_with("matn.")
    }

    fn guard(&self, _session: &Session, id: &str, _params: &Value) -> Result<(), String> {
        if self.context.frozen && !frozen_allows(id) {
            return Err(format!("المستند مجمّد (ختم الاعتماد): الأمر «{id}» يغيّر المحتوى وهو ممنوع"));
        }
        Ok(())
    }

    fn run(&mut self, session: &mut Session, id: &str, params: &Value) -> Result<Value, String> {
        match id {
            "matn.context.info" => Ok(json!({
                "app": "matn",
                "profileDir": self.context.profile_dir.to_string_lossy(),
                "frozen": self.context.frozen,
                "commands": MATN_COMMANDS,
            })),
            "matn.document.freeze" => {
                let frozen = params
                    .get("frozen")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "المعامل frozen مطلوب (true/false)".to_string())?;
                self.context.frozen = frozen;
                Ok(json!({ "frozen": frozen }))
            }
            "matn.panel.toggle" => {
                self.panel_open = !self.panel_open;
                Ok(json!({ "open": self.panel_open }))
            }
            "matn.number.tafqeet" => {
                if self.context.frozen {
                    return Err("المستند مجمّد (ختم الاعتماد): لا يمكن إدراج التفقيط".to_string());
                }
                let amount = match params.get("amount") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err("المعامل amount مطلوب (نص أو عدد)".to_string()),
                };
                let words = Self::insert_tafqeet(session, &amount)?;
                Ok(json!({ "amount": amount, "inserted": words }))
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
            ui.label("أدخل المبلغ ثم أدرجه عند موضع المؤشر.");
            ui.add(
                egui::TextEdit::singleline(&mut self.amount_input)
                    .hint_text("مثال: 5888.64")
                    .desired_width(f32::INFINITY),
            );
            if ui.button("إدراج التفقيط عند المؤشر").clicked() {
                let amount = self.amount_input.trim().to_string();
                self.panel_notice = Some(match Self::insert_tafqeet(session, &amount) {
                    Ok(words) => format!("تم إدراج: {words}"),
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
    fn tafqeet_insert_enters_undo_history() {
        let mut s = session();
        let mut h = host();
        let r = h.run(&mut s, "matn.number.tafqeet", &json!({ "amount": "5888.64" })).unwrap();
        assert_eq!(r["inserted"], json!(matn_arabic::amount_to_words("5888.64").unwrap()));
        // The insertion went through Session::run, so the engine can undo it.
        assert!(s.run("edit.undo", &json!({})).is_ok());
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
    fn freeze_guard_blocks_mutation_allows_readonly() {
        let mut s = session();
        let mut h = host();
        h.run(&mut s, "matn.document.freeze", &json!({ "frozen": true })).unwrap();
        assert!(h.guard(&s, "text.insert", &json!({})).is_err());
        assert!(h.guard(&s, "edit.undo", &json!({})).is_err());
        assert!(h.guard(&s, "caret.docEnd", &json!({})).is_ok());
        assert!(h.guard(&s, "file.save", &json!({})).is_ok());
        assert!(h.run(&mut s, "matn.number.tafqeet", &json!({ "amount": "1" })).is_err());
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
