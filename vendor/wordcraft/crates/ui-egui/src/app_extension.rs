//! Application-level extension port: a host program (for example the
//! Matn desktop build) plugs its own command namespace into the
//! WordCraft interface without the engine or this crate learning its
//! domain types.
//!
//! The host installs one implementation in [`crate::Services::extension`].
//! [`WordApp::run`](crate::WordApp::run) dispatch consults it twice:
//! commands it claims are handed to it with the live
//! [`wordcraft_engine::Session`], and every other command passes its
//! [`guard`](AppExtension::guard) before the engine runs it (the freeze
//! policy hook). Implementations edit the document only through
//! `Session::run`, so their changes join the ordinary undo history and
//! a failed command leaves no half-applied edit behind.

use serde_json::Value;
use wordcraft_engine::Session;

/// A host application's own commands and policies, run inside the
/// WordCraft interface. Implementations live in the host program, not
/// in the engine: this trait carries no storage or domain types, only
/// command ids and JSON parameters/results.
pub trait AppExtension: Send {
    /// Whether this extension handles `id` itself (instead of the
    /// engine). Handled commands never reach `Session::run` directly.
    fn handles(&self, id: &str) -> bool {
        false
    }

    /// Run a handled command against the live session. Edits must go
    /// through `session.run(...)` so they enter the undo history; an
    /// `Err` is shown in the status bar and must pristine-fail.
    fn run(&mut self, session: &mut Session, id: &str, params: &Value) -> Result<Value, String> {
        let _ = (session, params);
        Err(format!("extension does not handle {id}"))
    }

    /// Gate consulted before every unhandled command is dispatched to
    /// the engine. `Err` blocks the command; nothing runs.
    fn guard(&self, session: &Session, id: &str, params: &Value) -> Result<(), String> {
        let _ = (session, id, params);
        Ok(())
    }

    /// An optional status-bar action `(label, command id, params)`
    /// drawn when a document is open: the extension's visible entry
    /// point until it grows a ribbon tab or panel of its own.
    fn status_bar_action(&self) -> Option<(String, String, Value)> {
        None
    }

    /// Whether the host's contextual side panel is open for the active document.
    fn panel_open(&self) -> bool {
        false
    }

    /// Draw the host's contextual side panel inside the document workspace.
    /// The host may edit the live document only through `session.run(...)`.
    fn show_panel(&mut self, ui: &mut egui::Ui, session: &mut Session) {
        let _ = (ui, session);
    }
}
