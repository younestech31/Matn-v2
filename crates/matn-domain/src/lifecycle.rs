//! Lifecycle state machine, gates and role permissions — the single-user
//! workflow order: DEPOSIT → DRAFTED → APPROVED → INDEXED → EXPORTED →
//! REGISTERED → PUBLISHED → DELIVERED → ARCHIVED.
//! Indexing is strictly forbidden until approved (`is_indexed ⇒ is_approved`).
//! Missing attachments never block unless the deed type enforces them.

/// Contract states. `Ready` is the legacy compatibility alias of Deposit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Deposit,
    Ready,
    Drafted,
    Approved,
    Indexed,
    Exported,
    Registered,
    Published,
    Delivered,
    Archived,
}

pub const ORDER: [State; 9] = [
    State::Deposit,
    State::Drafted,
    State::Approved,
    State::Indexed,
    State::Exported,
    State::Registered,
    State::Published,
    State::Delivered,
    State::Archived,
];

impl State {
    pub fn code(self) -> &'static str {
        match self {
            State::Deposit => "DEPOSIT",
            State::Ready => "READY",
            State::Drafted => "DRAFTED",
            State::Approved => "APPROVED",
            State::Indexed => "INDEXED",
            State::Exported => "EXPORTED",
            State::Registered => "REGISTERED",
            State::Published => "PUBLISHED",
            State::Delivered => "DELIVERED",
            State::Archived => "ARCHIVED",
        }
    }

    pub fn label_ar(self) -> &'static str {
        match self {
            State::Deposit => "إيداع / استقبال",
            State::Ready => "استقبال (متوافق)",
            State::Drafted => "مسوّدة قيد التحرير والمراجعة",
            State::Approved => "معتمَد (النسخة الموقّعة مقفولة)",
            State::Indexed => "مفهرس في السجل",
            State::Exported => "مُصدَّر",
            State::Registered => "مسجَّل",
            State::Published => "مشهَر",
            State::Delivered => "مُسلَّم",
            State::Archived => "مؤرشف",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        ORDER
            .iter()
            .copied()
            .chain(std::iter::once(State::Ready))
            .find(|s| s.code() == code)
    }

    pub fn order_index(self) -> i32 {
        if self == State::Ready {
            return 0;
        }
        ORDER
            .iter()
            .position(|s| *s == self)
            .map(|i| i as i32)
            .unwrap_or(-1)
    }

    pub fn is_terminal(self) -> bool {
        self == State::Archived
    }
}

pub const PERMISSIONS: [&str; 9] = [
    "deposit.create",
    "deposit.edit",
    "draft.edit",
    "approve",
    "export",
    "integrate",
    "deliver",
    "archive",
    "admin",
];

fn role_permissions(role: &str) -> &'static [&'static str] {
    match role {
        "editor" => &["deposit.create", "deposit.edit", "draft.edit"],
        "reviewer" => &["draft.edit"],
        "approver" => &["approve", "export"],
        "deliverer" => &["integrate", "deliver", "archive"],
        _ => &[],
    }
}

/// The office actor. Single-user mode (the default) grants everything,
/// exactly as in the reference (`users_enabled == False`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub username: String,
    pub role: String,
    pub users_enabled: bool,
}

impl Default for Actor {
    fn default() -> Self {
        Self {
            username: "owner".to_string(),
            role: "owner".to_string(),
            users_enabled: false,
        }
    }
}

impl Actor {
    pub fn new(username: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            ..Default::default()
        }
    }

    pub fn can(&self, permission: &str) -> bool {
        if !self.users_enabled {
            return PERMISSIONS.contains(&permission);
        }
        if self.role == "owner" {
            return PERMISSIONS.contains(&permission);
        }
        role_permissions(&self.role).contains(&permission)
    }

    pub fn label(&self) -> String {
        if self.users_enabled {
            self.username.clone()
        } else {
            format!("{} (وضع مستخدم واحد)", self.username)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GateResult {
    pub ok: bool,
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
}

impl GateResult {
    pub fn pass() -> Self {
        Self {
            ok: true,
            reasons: Vec::new(),
            warnings: Vec::new(),
        }
    }
    fn fail(reasons: Vec<String>) -> Self {
        Self {
            ok: false,
            reasons,
            warnings: Vec::new(),
        }
    }
    fn fail_with(reasons: Vec<String>, warnings: Vec<String>) -> Self {
        Self {
            ok: false,
            reasons,
            warnings,
        }
    }
}

/// Everything gates may look at (the reference passes a context dict).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GateContext {
    pub draft_markdown: String,
    pub clause_count: usize,
    pub unfilled_variables: Vec<String>,
    pub typed_errors: Vec<String>,
    pub preamble_present: bool,
    pub render_unresolved: Vec<String>,
    pub render_empty: Vec<String>,
    pub draft_warnings: Vec<String>,
    pub working_copy_verified: bool,
    pub working_copy_reason: Option<String>,
    pub revision_attested: bool,
    pub revision_no: i64,
    pub is_approved: bool,
    pub is_indexed: bool,
    pub generated_ok: bool,
    pub type_acte_id: Option<String>,
    pub declared_value: Option<String>,
    pub party1: String,
    pub missing_documents: Vec<String>,
    pub docs_enforced: bool,
    pub attachments_bad: Vec<String>,
    pub registration_ref: Option<String>,
    pub publication_ref: Option<String>,
    pub delivery_ref: Option<String>,
    pub archive_ref: Option<String>,
}

fn present(v: &Option<String>) -> bool {
    v.as_ref().map(|s| !s.trim().is_empty()).unwrap_or(false)
}

fn docs_complete(ctx: &GateContext) -> GateResult {
    let mut reasons: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if !ctx.missing_documents.is_empty() {
        if ctx.docs_enforced {
            reasons.push(format!(
                "وثائق إلزامية ناقصة قبل الفهرسة: {}",
                ctx.missing_documents.join(", ")
            ));
        } else {
            warnings.push(format!(
                "مرفقات غير مرفوعة (اختياري): {}",
                ctx.missing_documents.join(", ")
            ));
        }
    }
    if !ctx.attachments_bad.is_empty() {
        reasons.push(format!(
            "مرفقات مفقودة أو بصمتها مختلفة: {}",
            ctx.attachments_bad.join(", ")
        ));
    }
    if reasons.is_empty() {
        GateResult {
            ok: true,
            reasons,
            warnings,
        }
    } else {
        GateResult::fail_with(reasons, warnings)
    }
}

fn draft_exists(ctx: &GateContext) -> GateResult {
    if ctx.draft_markdown.trim().is_empty() {
        return GateResult::fail(vec!["لا توجد مسوّدة محفوظة".to_string()]);
    }
    if ctx.clause_count == 0 {
        return GateResult::fail(vec!["المسوّدة لا تحتوي أي بند (#)".to_string()]);
    }
    GateResult::pass()
}

fn draft_complete(ctx: &GateContext) -> GateResult {
    let mut reasons: Vec<String> = Vec::new();
    if ctx.draft_markdown.trim().is_empty() {
        reasons.push("لا توجد مسوّدة محفوظة".to_string());
    } else if ctx.clause_count == 0 {
        reasons.push("المسوّدة لا تحتوي أي بند (#)".to_string());
    }
    if !ctx.unfilled_variables.is_empty() {
        reasons.push(format!(
            "متغيرات غير معبّأة: {}",
            ctx.unfilled_variables.join("، ")
        ));
    }
    if !ctx.typed_errors.is_empty() {
        reasons.push(format!(
            "قيم لا تطابق نوعها: {}",
            ctx.typed_errors.join("، ")
        ));
    }
    if ctx.preamble_present {
        reasons.push("نص قبل أول بند (#) — يُضاف في القالب".to_string());
    }
    if !ctx.render_unresolved.is_empty() {
        reasons.push(format!(
            "رموز قالب غير محلولة: {}",
            ctx.render_unresolved.join("، ")
        ));
    }
    if !ctx.render_empty.is_empty() {
        reasons.push(format!(
            "قيم فارغة في رموز إلزامية: {}",
            ctx.render_empty.join("، ")
        ));
    }
    let warnings = ctx.draft_warnings.clone();
    if reasons.is_empty() {
        GateResult {
            ok: true,
            reasons,
            warnings,
        }
    } else {
        GateResult::fail_with(reasons, warnings)
    }
}

fn approvable(ctx: &GateContext) -> GateResult {
    if ctx.revision_attested {
        let revision_no = if ctx.revision_no == 0 {
            1
        } else {
            ctx.revision_no
        };
        return GateResult::fail(vec![format!(
            "الإصدار {revision_no} معتمَد مسبقًا — افتح إصدارًا جديدًا للتعديل"
        )]);
    }
    let mut reasons: Vec<String> = Vec::new();
    if ctx.draft_markdown.trim().is_empty() {
        reasons.push("لا توجد مسوّدة محفوظة للاعتماد".to_string());
    } else if ctx.clause_count == 0 {
        reasons.push("المسوّدة لا تحتوي أي بند (#)".to_string());
    }
    if !ctx.render_unresolved.is_empty() {
        reasons.push(format!(
            "رموز قالب غير محلولة: {}",
            ctx.render_unresolved.join("، ")
        ));
    }
    if !ctx.render_empty.is_empty() {
        reasons.push(format!(
            "قيم فارغة في رموز إلزامية: {}",
            ctx.render_empty.join("، ")
        ));
    }
    if !ctx.unfilled_variables.is_empty() {
        reasons.push(format!(
            "متغيرات غير معبّأة: {}",
            ctx.unfilled_variables.join("، ")
        ));
    }
    if ctx.preamble_present {
        reasons.push("نص قبل أول بند (#) — يُضاف في القالب".to_string());
    }
    if !ctx.typed_errors.is_empty() {
        reasons.push(format!(
            "قيم لا تطابق نوعها: {}",
            ctx.typed_errors.join("، ")
        ));
    }
    if !ctx.working_copy_verified {
        reasons.push(
            ctx.working_copy_reason.clone().unwrap_or_else(|| {
                "يجب تحميل نسخة العمل للمراجعة والمطابقة قبل الاعتماد".to_string()
            }),
        );
    }
    if reasons.is_empty() {
        GateResult::pass()
    } else {
        GateResult::fail(reasons)
    }
}

fn index_ready(ctx: &GateContext) -> GateResult {
    let mut reasons: Vec<String> = Vec::new();
    if !ctx.is_approved {
        reasons.push("يجب اعتماد المسوّدة وتوقيعها قبل الفهرسة".to_string());
    }
    let docs = docs_complete(ctx);
    if !docs.ok {
        reasons.extend(docs.reasons);
    }
    if !present(&ctx.type_acte_id) {
        reasons.push("نوع العقد غير محدد".to_string());
    }
    if !present(&ctx.declared_value) {
        reasons.push("القيمة المصرحة غير محددة".to_string());
    }
    if ctx.party1.trim().is_empty() {
        reasons.push("الطرف الأول مطلوب للفهرسة".to_string());
    }
    if reasons.is_empty() {
        GateResult::pass()
    } else {
        GateResult::fail(reasons)
    }
}

fn exported_ok(ctx: &GateContext) -> GateResult {
    let revision_no = if ctx.revision_no == 0 {
        1
    } else {
        ctx.revision_no
    };
    if !ctx.is_approved || !ctx.revision_attested {
        return GateResult::fail(vec![format!(
            "الإصدار {revision_no} غير معتمد — لا يمكن التصدير الرسمي قبل اعتماد الإصدار الحالي (REQ-VER-01)"
        )]);
    }
    if !ctx.is_indexed {
        return GateResult::fail(vec![
            "يجب فهرسة العقد المعتمد قبل تصدير الوثائق الرسمية".to_string()
        ]);
    }
    if !ctx.generated_ok {
        return GateResult::fail(vec!["لم تُولَّد أي وثيقة رسمية سليمة بعد".to_string()]);
    }
    GateResult::pass()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    DraftExists,
    DraftComplete,
    Approvable,
    IndexReady,
    ExportedOk,
    RegistrationRef,
    PublicationRef,
    DeliveryRef,
    ArchiveRef,
    Always,
}

impl Gate {
    pub fn name(self) -> &'static str {
        match self {
            Gate::DraftExists => "draft_exists",
            Gate::DraftComplete => "draft_complete",
            Gate::Approvable => "approvable",
            Gate::IndexReady => "index_ready",
            Gate::ExportedOk => "exported_ok",
            Gate::RegistrationRef => "registration_ref",
            Gate::PublicationRef => "publication_ref",
            Gate::DeliveryRef => "delivery_ref",
            Gate::ArchiveRef => "archive_ref",
            Gate::Always => "always",
        }
    }

    pub fn evaluate(self, ctx: &GateContext) -> GateResult {
        match self {
            Gate::DraftExists => draft_exists(ctx),
            Gate::DraftComplete => draft_complete(ctx),
            Gate::Approvable => approvable(ctx),
            Gate::IndexReady => index_ready(ctx),
            Gate::ExportedOk => exported_ok(ctx),
            Gate::RegistrationRef => {
                ref_gate(&ctx.registration_ref, "مرجع التسجيل غير مُدخل (واجهة تكامل)")
            }
            Gate::PublicationRef => ref_gate(
                &ctx.publication_ref,
                "مرجع الشهر العقاري غير مُدخل (واجهة تكامل)",
            ),
            Gate::DeliveryRef => ref_gate(
                &ctx.delivery_ref,
                "لا يوجد سجل تسليم (واجهة تكامل — بلا بصمة بيومترية)",
            ),
            Gate::ArchiveRef => ref_gate(&ctx.archive_ref, "لم تُنشأ حزمة أرشيف"),
            Gate::Always => GateResult::pass(),
        }
    }
}

fn ref_gate(value: &Option<String>, reason: &str) -> GateResult {
    if present(value) {
        GateResult::pass()
    } else {
        GateResult::fail(vec![reason.to_string()])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub source: State,
    pub target: State,
    pub permission: &'static str,
    pub gate: Gate,
    pub label_ar: &'static str,
}

pub const TRANSITIONS: [Transition; 9] = [
    Transition {
        source: State::Deposit,
        target: State::Drafted,
        permission: "draft.edit",
        gate: Gate::DraftExists,
        label_ar: "بدء تحرير المسوّدة",
    },
    Transition {
        source: State::Ready,
        target: State::Drafted,
        permission: "draft.edit",
        gate: Gate::DraftExists,
        label_ar: "بدء تحرير المسوّدة",
    },
    Transition {
        source: State::Drafted,
        target: State::Approved,
        permission: "approve",
        gate: Gate::Approvable,
        label_ar: "اعتماد النسخة الموقّعة",
    },
    Transition {
        source: State::Approved,
        target: State::Indexed,
        permission: "deposit.edit",
        gate: Gate::IndexReady,
        label_ar: "فهرسة العقد في السجل",
    },
    Transition {
        source: State::Indexed,
        target: State::Exported,
        permission: "export",
        gate: Gate::ExportedOk,
        label_ar: "تصدير الوثائق الرسمية",
    },
    Transition {
        source: State::Exported,
        target: State::Registered,
        permission: "integrate",
        gate: Gate::RegistrationRef,
        label_ar: "تسجيل مرجع التسجيل",
    },
    Transition {
        source: State::Registered,
        target: State::Published,
        permission: "integrate",
        gate: Gate::PublicationRef,
        label_ar: "تسجيل مرجع الشهر",
    },
    Transition {
        source: State::Published,
        target: State::Delivered,
        permission: "deliver",
        gate: Gate::DeliveryRef,
        label_ar: "تسجيل التسليم",
    },
    Transition {
        source: State::Delivered,
        target: State::Archived,
        permission: "archive",
        gate: Gate::ArchiveRef,
        label_ar: "أرشفة حزمة العقد",
    },
];

/// Allowed outside linear order: (source, target, gate-name).
pub const SIDE_TRANSITIONS: [(State, State, &str); 2] = [
    (State::Approved, State::Drafted, "open_new_revision"),
    (State::Indexed, State::Drafted, "open_new_revision"),
];

pub struct Lifecycle;

impl Lifecycle {
    pub fn transitions_from(state: State) -> Vec<&'static Transition> {
        TRANSITIONS.iter().filter(|t| t.source == state).collect()
    }

    pub fn next_states(state: State) -> Vec<State> {
        Self::transitions_from(state)
            .iter()
            .map(|t| t.target)
            .collect()
    }

    /// Evaluate a transition in a given context — mirrors the reference:
    /// unknown pair → failure (unless a side transition), then permission,
    /// then the gate.
    pub fn evaluate(source: State, target: State, actor: &Actor, ctx: &GateContext) -> GateResult {
        let found = TRANSITIONS
            .iter()
            .find(|t| t.source == source && t.target == target);
        let Some(trans) = found else {
            if SIDE_TRANSITIONS
                .iter()
                .any(|(s, t, _)| *s == source && *t == target)
            {
                return GateResult::pass();
            }
            return GateResult::fail(vec![format!(
                "انتقال غير مسموح: {} → {}",
                source.code(),
                target.code()
            )]);
        };
        if !actor.can(trans.permission) {
            return GateResult::fail(vec![format!(
                "الدور «{}» لا يملك الصلاحية {} لتنفيذ «{}»",
                actor.role, trans.permission, trans.label_ar
            )]);
        }
        trans.gate.evaluate(ctx)
    }

    pub fn best_next(state: State, actor: &Actor, ctx: &GateContext) -> Option<State> {
        Self::transitions_from(state)
            .iter()
            .find(|t| Self::evaluate(state, t.target, actor, ctx).ok)
            .map(|t| t.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approvable_ctx() -> GateContext {
        GateContext {
            draft_markdown: "# بند\nنص العقد".to_string(),
            clause_count: 1,
            working_copy_verified: true,
            revision_no: 1,
            ..Default::default()
        }
    }

    #[test]
    fn linear_flow_and_gates() {
        let owner = Actor::default();
        // DEPOSIT -> DRAFTED needs a draft with a clause
        let empty = GateContext::default();
        let r = Lifecycle::evaluate(State::Deposit, State::Drafted, &owner, &empty);
        assert!(!r.ok);
        assert!(r.reasons.iter().any(|s| s.contains("لا توجد مسوّدة")));

        let mut ctx = approvable_ctx();
        assert!(Lifecycle::evaluate(State::Deposit, State::Drafted, &owner, &ctx).ok);
        assert!(Lifecycle::evaluate(State::Ready, State::Drafted, &owner, &ctx).ok);

        // DRAFTED -> APPROVED blocks on unfilled variables and attested revision
        ctx.unfilled_variables = vec!["الثمن".to_string()];
        let r = Lifecycle::evaluate(State::Drafted, State::Approved, &owner, &ctx);
        assert!(!r.ok && r.reasons.iter().any(|s| s.contains("الثمن")));
        ctx.unfilled_variables.clear();
        ctx.working_copy_verified = false;
        let r = Lifecycle::evaluate(State::Drafted, State::Approved, &owner, &ctx);
        assert!(!r.ok && r.reasons.iter().any(|s| s.contains("نسخة العمل")));
        ctx.working_copy_verified = true;
        assert!(Lifecycle::evaluate(State::Drafted, State::Approved, &owner, &ctx).ok);
        ctx.revision_attested = true;
        let r = Lifecycle::evaluate(State::Drafted, State::Approved, &owner, &ctx);
        assert!(!r.ok && r.reasons.iter().any(|s| s.contains("معتمَد مسبقًا")));
    }

    #[test]
    fn indexing_requires_approval() {
        let owner = Actor::default();
        let mut ctx = GateContext {
            revision_no: 1,
            ..Default::default()
        };
        // is_approved false ⇒ index_ready fails mentioning approval
        let r = Lifecycle::evaluate(State::Approved, State::Indexed, &owner, &ctx);
        assert!(!r.ok && r.reasons.iter().any(|s| s.contains("اعتماد المسوّدة")));
        ctx.is_approved = true;
        ctx.type_acte_id = Some("vente".to_string());
        ctx.declared_value = Some("1000".to_string());
        ctx.party1 = "السيد أ".to_string();
        // missing attachments are only warnings when not enforced
        ctx.missing_documents = vec!["رخصة البناء".to_string()];
        assert!(Lifecycle::evaluate(State::Approved, State::Indexed, &owner, &ctx).ok);
        // ...but block when enforced
        ctx.docs_enforced = true;
        let r = Lifecycle::evaluate(State::Approved, State::Indexed, &owner, &ctx);
        assert!(!r.ok && r.reasons.iter().any(|s| s.contains("وثائق إلزامية")));
    }

    #[test]
    fn side_transitions_and_unknown() {
        let owner = Actor::default();
        let ctx = GateContext::default();
        assert!(Lifecycle::evaluate(State::Approved, State::Drafted, &owner, &ctx).ok);
        assert!(Lifecycle::evaluate(State::Indexed, State::Drafted, &owner, &ctx).ok);
        let r = Lifecycle::evaluate(State::Deposit, State::Approved, &owner, &ctx);
        assert!(!r.ok && r.reasons.iter().any(|s| s.contains("انتقال غير مسموح")));
        assert_eq!(State::Ready.order_index(), 0);
        assert!(State::Archived.is_terminal());
        assert_eq!(State::from_code("APPROVED"), Some(State::Approved));
        assert_eq!(Lifecycle::next_states(State::Deposit), vec![State::Drafted]);
    }

    #[test]
    fn role_permissions_single_user_default() {
        assert!(Actor::default().can("approve"));
        let editor = Actor {
            username: "e".into(),
            role: "editor".into(),
            users_enabled: true,
        };
        assert!(editor.can("draft.edit"));
        assert!(!editor.can("approve"));
        let ctx = approvable_ctx();
        let r = Lifecycle::evaluate(State::Drafted, State::Approved, &editor, &ctx);
        assert!(
            !r.ok
                && r.reasons
                    .iter()
                    .any(|s| s.contains("draft.edit") || s.contains("approve"))
        );
    }

    #[test]
    fn best_next_picks_first_passing() {
        let owner = Actor::default();
        let ctx = approvable_ctx();
        assert_eq!(
            Lifecycle::best_next(State::Drafted, &owner, &ctx),
            Some(State::Approved)
        );
        assert_eq!(
            Lifecycle::best_next(State::Deposit, &owner, &GateContext::default()),
            None
        );
    }
}
