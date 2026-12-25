//! Validation gates — port of `validation.py` (REQ-VAL-01/02) plus the
//! typed variable checks of `services/common.py::_check_typed_value` and
//! `draft_service.validate_variables`.
//!
//! The As-Is system happily produced DOCX files with unfilled variables
//! and empty index numbers; here that becomes an explicit blocking
//! result with the list of what is missing.

use matn_arabic::DecimalParts;
use std::collections::{BTreeMap, BTreeSet};

pub const INDEX_CRITICAL_TOKENS: [&str; 3] = ["num_acte", "repertoire", "pages_acte"];
pub const SIGNING_DATE_TOKENS: [&str; 5] = ["date_acte", "anne2lettre_acte", "jourmois2lettre_acte", "date2lettre_acte", "date2lettre_acte_only"];
pub const ALWAYS_CRITICAL_TOKENS: [&str; 7] = ["type_acte", "office_name", "office_addr", "act_value", "total", "totalLettre", "numtolettre"];

// ---------------------------------------------------------------------------
// Issues
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub code: String,
    pub message: String,
    pub severity: Severity,
    pub items: Vec<String>,
}

impl Issue {
    pub fn error(code: &str, message: &str) -> Self {
        Self { code: code.into(), message: message.into(), severity: Severity::Error, items: Vec::new() }
    }
    pub fn error_items(code: &str, message: &str, items: Vec<String>) -> Self {
        Self { code: code.into(), message: message.into(), severity: Severity::Error, items }
    }
    pub fn warning(code: &str, message: &str) -> Self {
        Self { code: code.into(), message: message.into(), severity: Severity::Warning, items: Vec::new() }
    }
    pub fn warning_items(code: &str, message: &str, items: Vec<String>) -> Self {
        Self { code: code.into(), message: message.into(), severity: Severity::Warning, items }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidationResult {
    pub issues: Vec<Issue>,
}

impl ValidationResult {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, issue: Issue) {
        self.issues.push(issue);
    }
    pub fn errors(&self) -> Vec<&Issue> {
        self.issues.iter().filter(|i| i.severity == Severity::Error).collect()
    }
    pub fn warnings(&self) -> Vec<&Issue> {
        self.issues.iter().filter(|i| i.severity == Severity::Warning).collect()
    }
    pub fn ok(&self) -> bool {
        self.errors().is_empty()
    }
    pub fn items_of(&self, code: &str) -> Vec<String> {
        for issue in &self.issues {
            if issue.code == code {
                return issue.items.clone();
            }
        }
        Vec::new()
    }
}

/// Format an issue including its exact offending items when available.
pub fn format_issue(issue: &Issue) -> String {
    if issue.items.is_empty() {
        issue.message.clone()
    } else {
        format!("{} [{}]", issue.message, issue.items.join("، "))
    }
}

/// Export gate: Err(joined message) when the result is not ok.
pub fn assert_exportable(result: &ValidationResult) -> Result<(), String> {
    if result.ok() {
        Ok(())
    } else {
        Err(result.errors().iter().map(|i| format_issue(i)).collect::<Vec<_>>().join("; "))
    }
}

/// Checks applied while authoring / before approval.
pub fn validate_draft(markdown: &str, values: &BTreeMap<String, String>) -> ValidationResult {
    let mut res = ValidationResult::new();
    let doc = matn_authoring::parse(markdown, false);
    if doc.clauses.is_empty() {
        res.push(Issue::error("NO_CLAUSES", "المسوّدة لا تحتوي أي بند (#)"));
    }
    let left = matn_authoring::unresolved_in(markdown, values);
    if !left.is_empty() {
        res.push(Issue::error_items("UNFILLED_VARIABLE", &format!("{} متغيرًا غير معبّأ", left.len()), left));
    }
    for w in &doc.warnings {
        let code = w.split(':').next().unwrap_or("").to_string();
        res.push(Issue::warning(&code, w));
    }
    res
}

// ---------------------------------------------------------------------------
// Render report (docx_engine.RenderReport port) and post-render gate
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub token: String,
    pub part: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderReport {
    pub resolved: usize,
    pub by_source: BTreeMap<String, usize>,
    pub unresolved: Vec<String>,
    pub empty: Vec<String>,
    pub clauses_rendered: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl RenderReport {
    pub fn errors(&self) -> Vec<&Diagnostic> {
        self.diagnostics.iter().filter(|d| d.severity == Severity::Error).collect()
    }
    pub fn warnings(&self) -> Vec<&Diagnostic> {
        self.diagnostics.iter().filter(|d| d.severity == Severity::Warning).collect()
    }
    pub fn ok(&self) -> bool {
        self.errors().is_empty() && self.unresolved.is_empty() && self.empty.is_empty()
    }
    pub fn add(&mut self, code: &str, message: &str, severity: Severity, token: &str, part: &str) {
        self.diagnostics.push(Diagnostic {
            code: code.into(),
            message: message.into(),
            token: token.into(),
            part: part.into(),
            severity,
        });
    }
}

/// Text extracted from a rendered DOCX by the document layer
/// (`rendered_text_tokens` + `rendered_paragraphs` + static page-label
/// detection in the reference). Extraction lives with the WordCraft-core
/// adapter (Phase 2); the gate logic below is identical.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RenderedScan {
    pub dollar_tokens: Vec<String>,
    pub bracket_vars: Vec<String>,
    pub paragraph_texts: Vec<String>,
    pub static_page_labels: Vec<String>,
}

pub const TECHNICAL_ARTIFACT_MARKERS: [&str; 3] = ["النص المستورد", "بند مستورد", "⟦خطأ في قيمة"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderGateOptions {
    pub require_index: bool,
    pub require_signing_date: bool,
    pub check_static_page_labels: bool,
}

impl Default for RenderGateOptions {
    fn default() -> Self {
        Self { require_index: true, require_signing_date: true, check_static_page_labels: true }
    }
}

/// Mandatory post-render VAL-01 gate. Always inspect the rendered text
/// itself when supplied — even if `report.unresolved` looks empty.
pub fn validate_render(report: &RenderReport, rendered: Option<&RenderedScan>, opts: &RenderGateOptions) -> ValidationResult {
    let mut res = ValidationResult::new();
    let mut critical_set: BTreeSet<&str> = ALWAYS_CRITICAL_TOKENS.iter().copied().collect();
    if opts.require_index {
        critical_set.extend(INDEX_CRITICAL_TOKENS.iter().copied());
    }
    if opts.require_signing_date {
        critical_set.extend(SIGNING_DATE_TOKENS.iter().copied());
    }

    if !report.unresolved.is_empty() {
        let items: Vec<String> = report.unresolved.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        res.push(Issue::error_items("UNRESOLVED_TOKEN", "رموز لم تُحلّ في الوثيقة", items));
    }
    if !report.empty.is_empty() {
        let uniq: Vec<String> = report.empty.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        let critical: Vec<String> = uniq.iter().filter(|n| critical_set.contains(n.as_str())).cloned().collect();
        let others: Vec<String> = uniq.iter().filter(|n| !critical_set.contains(n.as_str())).cloned().collect();
        if !critical.is_empty() {
            res.push(Issue::error_items("EMPTY_CRITICAL", "قيم إلزامية فارغة في الوثيقة", critical));
        }
        if !others.is_empty() {
            res.push(Issue::warning_items("EMPTY_VALUE", "رموز فارغة مسموح بها قبل التسجيل أو الفهرسة", others));
        }
    }
    for d in report.errors() {
        res.push(Issue::error(&d.code, &d.message));
    }
    for d in report.warnings() {
        if d.code != "EMPTY_VALUE" {
            res.push(Issue::warning(&d.code, &d.message));
        }
    }

    if let Some(found) = rendered {
        if !found.dollar_tokens.is_empty() {
            res.push(Issue::error_items(
                "LEFTOVER_TOKEN",
                "الوثيقة الناتجة تحتوي رموز قالب غير مستبدلة (${...})",
                found.dollar_tokens.clone(),
            ));
        }
        let mut bracket_vars = found.bracket_vars.clone();
        if !bracket_vars.is_empty() && (!opts.require_index || !opts.require_signing_date) {
            let mut allowed: BTreeSet<&str> = BTreeSet::new();
            if !opts.require_index {
                allowed.extend(["[يُخصَّص عند الفهرسة]", "[قيد الفهرسة]", "[غير مفهرس بعد]"]);
            }
            if !opts.require_signing_date {
                allowed.extend(["[تاريخ الإمضاء]", "[السنة عند الإمضاء]", "[اليوم والشهر عند الإمضاء]"]);
            }
            bracket_vars.retain(|tok| {
                !allowed.contains(tok.as_str()) && !(!opts.require_index && tok.starts_with("[ملف رقم "))
            });
        }
        if !bracket_vars.is_empty() {
            res.push(Issue::error_items("LEFTOVER_VARIABLE", "الوثيقة النهائية تحتوي متغيرات غير معبّأة", bracket_vars));
        }

        let mut leaked: Vec<String> = Vec::new();
        for para in &found.paragraph_texts {
            for marker in TECHNICAL_ARTIFACT_MARKERS {
                if para.contains(marker) && !leaked.iter().any(|m| m == marker) {
                    leaked.push(marker.to_string());
                }
            }
        }
        if !leaked.is_empty() {
            res.push(Issue::error_items(
                "TECHNICAL_ARTIFACT",
                "تسرّبت عبارة تقنية غير مسموح بها داخل الوثيقة الرسمية",
                leaked,
            ));
        }

        if opts.check_static_page_labels && !found.static_page_labels.is_empty() {
            let mut issue = Issue::error_items(
                "STATIC_PAGE_LABEL",
                "توجد تسميات ترقيم صفحات ثابتة قديمة داخل متن الوثيقة",
                found.static_page_labels.clone(),
            );
            if !opts.require_index {
                issue.severity = Severity::Warning;
            }
            res.push(issue);
        }
    }
    res
}

// ---------------------------------------------------------------------------
// Typed variable checks (REQ-VAR-01)
// ---------------------------------------------------------------------------

pub const VARIABLE_REASON_AR: &[(&str, &str)] = &[
    ("empty", "القيمة مطلوبة"),
    ("not-a-number", "ليست رقمًا صالحًا"),
    ("amount-precision", "المبلغ يتجاوز خانتين عشريتين"),
    ("amount-range", "المبلغ يتجاوز الحد المدعوم للتفقيط"),
    ("amount-filter", "المبلغ غير صالح للتفقيط"),
    ("area-filter", "المساحة غير صالحة للتفقيط"),
    ("date-filter", "التاريخ غير صالح للتفقيط — استعمل YYYY-MM-DD أو DD/MM/YYYY"),
    ("year-filter", "السنة غير صالحة للتفقيط"),
    ("number-filter", "العدد غير صالح للتفقيط"),
    ("negative-amount", "المبلغ لا يكون سالبًا"),
    ("not-positive", "يجب أن تكون القيمة أكبر من صفر"),
    ("not-a-date", "تاريخ غير صالح — استعمل 2026-03-04 أو 04/03/2026"),
    ("not-in-registry", "الاسم غير مسجّل في سجل الأشخاص — أضِفه أولًا"),
    ("not-in-nae-list", "النشاط غير مدرج في قائمة الأنشطة المعتمدة"),
    ("no-draft", "لا توجد مسوّدة لهذا الملف — ابدأ التحرير من نموذج"),
    ("no-clauses", "المسوّدة لا تحتوي أي بند (#)"),
];

pub fn reason_ar(reason: &str) -> String {
    for (code, msg) in VARIABLE_REASON_AR {
        if *code == reason {
            return (*msg).to_string();
        }
    }
    reason.to_string()
}

/// Registry / settings inputs for typed checks (storage-backed in Phase 1.5+).
#[derive(Debug, Clone, Default)]
pub struct TypedContext {
    /// Full names registered in the persons registry.
    pub person_full_names: BTreeSet<String>,
    /// Approved NAE activities (None = no list configured → anything passes).
    pub nae_list: Option<Vec<String>>,
}

fn is_negative(parts: &DecimalParts) -> bool {
    parts.negative && !parts.is_zero()
}

/// Strict calendar date in `%Y-%m-%d`, `%d/%m/%Y` or `%Y/%m/%d` (after
/// Arabic-Indic digit normalization), mirroring `datetime.strptime`.
pub fn is_valid_date(value: &str) -> bool {
    let digits = matn_arabic::normalize_digits(value.trim());
    for sep in ['-', '/'] {
        let parts: Vec<&str> = digits.split(sep).collect();
        if parts.len() != 3 {
            continue;
        }
        let nums: Option<Vec<i64>> = parts.iter().map(|p| p.parse::<i64>().ok()).collect();
        let Some(nums) = nums else { continue };
        // Probe both orderings the reference's format list accepts
        // (%Y-%m-%d / %Y/%m/%d and %d/%m/%Y); each must be a real date.
        if valid_ymd(nums[0], nums[1], nums[2]) || valid_ymd(nums[2], nums[1], nums[0]) {
            // Python tries formats in order and accepts the first that parses.
            // A value like 04/03/2026 parses as %d/%m/%Y; 2026/03/04 as %Y/%m/%d.
            // Both are accepted by the reference, so probing both is equivalent
            // EXCEPT for impossible-first-format cases, which strptime also
            // falls through. Return true.
            return true;
        }
    }
    false
}

fn leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn valid_ymd(year: i64, month: i64, day: i64) -> bool {
    if !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap(year) {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    day <= max_day
}

/// Returns the rejection reason code, or "" when the value matches its type.
pub fn check_typed_value(vtype: &str, value: &str, ctx: &TypedContext) -> &'static str {
    let number = matn_authoring::parse_number(value);
    match vtype {
        "amount" => {
            let Some(parts) = number else { return "not-a-number" };
            if is_negative(&parts) {
                return "negative-amount";
            }
            match matn_arabic::amount_to_words(value) {
                Ok(_) => "",
                Err(exc) => {
                    if exc.to_string().contains("الحد المدعوم") {
                        "amount-range"
                    } else {
                        "amount-precision"
                    }
                }
            }
        }
        "number" => {
            if number.is_some() {
                ""
            } else {
                "not-a-number"
            }
        }
        "area" => match number {
            None => "not-a-number",
            Some(parts) => {
                if parts.is_zero() || is_negative(&parts) {
                    "not-positive"
                } else {
                    ""
                }
            }
        },
        "date_letters" | "date_digits" => {
            if is_valid_date(value) {
                ""
            } else {
                "not-a-date"
            }
        }
        "duration_months" | "duration_days" => match number {
            Some(parts) if !is_negative(&parts) => "",
            _ => "not-a-number",
        },
        "person" | "witness" | "legal_person" => {
            if ctx.person_full_names.contains(value) {
                ""
            } else {
                "not-in-registry"
            }
        }
        "nae" => {
            if let Some(allowed) = &ctx.nae_list {
                if !allowed.is_empty() && !allowed.iter().any(|a| a == value) {
                    return "not-in-nae-list";
                }
            }
            ""
        }
        _ => "",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableRow {
    pub name: String,
    pub vtype: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableError {
    pub name: String,
    pub vtype: String,
    pub reason: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariableValidation {
    pub errors: Vec<VariableError>,
    pub ok: bool,
}

const FILTER_KINDS: &[(&str, &str)] = &[
    ("letters", "amount"),
    ("amount_letters", "amount"),
    ("amount_words_with_digits", "amount"),
    ("area", "area"),
    ("area_letters", "area"),
    ("area_words_with_digits", "area"),
    ("date_ar", "date"),
    ("date_letters", "date"),
    ("date_words_with_digits", "date"),
    ("year_letters", "year"),
    ("number_letters", "number"),
    ("number_words_with_digits", "number"),
];

fn filter_kind(spec: &str) -> Option<&'static str> {
    let head = spec.split('=').next().unwrap_or("").trim();
    FILTER_KINDS.iter().find(|(name, _)| *name == head).map(|(_, kind)| *kind)
}

/// `draft_service.validate_variables`: typed checks for every stored
/// variable row, then per-token filter application checks.
pub fn validate_variables(markdown: &str, rows: &[VariableRow], ctx: &TypedContext) -> VariableValidation {
    let mut errors: Vec<VariableError> = Vec::new();
    for row in rows {
        let value = row.value.trim();
        let reason: &'static str = if value.is_empty() {
            "empty"
        } else {
            check_typed_value(&row.vtype, value, ctx)
        };
        if !reason.is_empty() {
            errors.push(VariableError {
                name: row.name.clone(),
                vtype: row.vtype.clone(),
                reason: reason.to_string(),
                message: reason_ar(reason),
            });
        }
    }

    let scan = matn_tokens::scan_with(markdown, &[matn_tokens::Syntax::Bracket], true);
    for token in &scan.tokens {
        let kinds: Vec<&str> = token.filters.iter().filter_map(|f| filter_kind(f)).collect();
        if kinds.is_empty() {
            continue;
        }
        let Some(row) = rows.iter().find(|r| r.name == token.name) else { continue };
        if row.value.trim().is_empty() || errors.iter().any(|e| e.name == token.name) {
            continue;
        }
        for spec in &token.filters {
            if filter_kind(spec).is_some() {
                if let Err(exc) = matn_tokens::apply_filter(row.value.trim(), spec) {
                    errors.push(VariableError {
                        name: token.name.clone(),
                        vtype: row.vtype.clone(),
                        reason: format!("{}-filter", kinds[0]),
                        message: exc.to_string(),
                    });
                    break;
                }
            }
        }
    }
    let ok = errors.is_empty();
    VariableValidation { errors, ok }
}

/// Result when no draft exists (reference `no-draft` payload).
pub fn no_draft_validation() -> VariableValidation {
    VariableValidation {
        errors: vec![VariableError {
            name: String::new(),
            vtype: String::new(),
            reason: "no-draft".into(),
            message: reason_ar("no-draft"),
        }],
        ok: false,
    }
}

// ---------------------------------------------------------------------------
// Draft readiness core (draft_service.draft_readiness, pure decision part)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessItem {
    pub field: String,
    pub name: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessWarning {
    pub field: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    pub ok: bool,
    pub approvable: bool,
    pub blocking: Vec<ReadinessItem>,
    pub warnings: Vec<ReadinessWarning>,
    pub headline: String,
}

/// Continuous readiness check for a draft. `markdown: None` = no draft yet.
/// `working_copy_stale` and `approvable` come from the working-copy and
/// lifecycle-gate services; the headline/blocking logic is identical to
/// the reference.
pub fn draft_readiness_core(
    markdown: Option<&str>,
    var_errors: &[VariableError],
    working_copy_stale: bool,
    approvable: bool,
) -> Readiness {
    let Some(markdown) = markdown else {
        let message = reason_ar("no-draft");
        return Readiness {
            ok: false,
            approvable: false,
            blocking: vec![ReadinessItem {
                field: String::new(),
                name: String::new(),
                code: "no-draft".into(),
                message: message.clone(),
            }],
            warnings: Vec::new(),
            headline: message,
        };
    };

    let mut blocking: Vec<ReadinessItem> = Vec::new();
    let doc = matn_authoring::parse(markdown, false);
    if doc.clauses.is_empty() {
        blocking.push(ReadinessItem {
            field: String::new(),
            name: String::new(),
            code: "no-clauses".into(),
            message: reason_ar("no-clauses"),
        });
    }
    for error in var_errors {
        blocking.push(ReadinessItem {
            field: error.name.clone(),
            name: error.name.clone(),
            code: error.reason.clone(),
            message: error.message.clone(),
        });
    }
    let warnings: Vec<ReadinessWarning> = doc
        .warnings
        .iter()
        .map(|w| ReadinessWarning {
            field: String::new(),
            code: w.split(':').next().unwrap_or("").to_string(),
            message: w.clone(),
        })
        .collect();

    let headline = if !blocking.is_empty() {
        if blocking.len() == 1 {
            "حقل واحد يحتاج إكمالًا".to_string()
        } else {
            format!("{} حقول تحتاج إكمالًا", blocking.len())
        }
    } else if approvable {
        "المسوّدة ونسخة العمل جاهزتان للاعتماد".to_string()
    } else if working_copy_stale {
        "تغيّرت المسوّدة — أعد تحميل نسخة العمل للمراجعة قبل الاعتماد".to_string()
    } else {
        "المسوّدة مكتملة — حمّل نسخة العمل للمراجعة قبل الاعتماد".to_string()
    };

    Readiness { ok: blocking.is_empty(), approvable, blocking, warnings, headline }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(persons: &[&str]) -> TypedContext {
        TypedContext { person_full_names: persons.iter().map(|s| s.to_string()).collect(), nae_list: None }
    }

    #[test]
    fn draft_gate() {
        let md = "# حضر\nحضر [البائع] بمبلغ [الثمن]";
        let res = validate_draft(md, &BTreeMap::from([("البائع".to_string(), "أحمد".to_string())]));
        assert!(!res.ok());
        assert_eq!(res.items_of("UNFILLED_VARIABLE"), vec!["الثمن"]);
        let empty = validate_draft("", &BTreeMap::new());
        assert_eq!(empty.items_of("NO_CLAUSES").len(), 0);
        assert!(empty.errors().iter().any(|i| i.code == "NO_CLAUSES"));
    }

    #[test]
    fn typed_checks() {
        let c = ctx(&["أحمد بن يوسف"]);
        assert_eq!(check_typed_value("amount", "100,50", &c), "");
        assert_eq!(check_typed_value("amount", "-5", &c), "negative-amount");
        assert_eq!(check_typed_value("amount", "abc", &c), "not-a-number");
        assert_eq!(check_typed_value("amount", "1,234", &c), "amount-precision");
        assert_eq!(check_typed_value("number", "42", &c), "");
        assert_eq!(check_typed_value("area", "0", &c), "not-positive");
        assert_eq!(check_typed_value("area", "12,5", &c), "");
        assert_eq!(check_typed_value("person", "أحمد بن يوسف", &c), "");
        assert_eq!(check_typed_value("person", "غريب", &c), "not-in-registry");
        assert_eq!(check_typed_value("date_letters", "2026-03-04", &c), "");
        assert_eq!(check_typed_value("date_letters", "04/03/2026", &c), "");
        assert_eq!(check_typed_value("date_letters", "2026/03/04", &c), "");
        assert_eq!(check_typed_value("date_letters", "2026-02-30", &c), "not-a-date");
        assert_eq!(check_typed_value("date_letters", "xxxx", &c), "not-a-date");
        assert_eq!(check_typed_value("duration_months", "-1", &c), "not-a-number");
        assert_eq!(check_typed_value("duration_months", "6", &c), "");
        assert_eq!(check_typed_value("nae", "أي شيء", &c), "");
    }

    #[test]
    fn render_gate_critical_split() {
        let mut report = RenderReport::default();
        report.empty = vec!["num_acte".into(), "delai".into()];
        report.unresolved = vec!["${x}".into()];
        let res = validate_render(&report, None, &RenderGateOptions::default());
        assert!(!res.ok());
        assert_eq!(res.items_of("EMPTY_CRITICAL"), vec!["num_acte"]);
        assert_eq!(res.items_of("EMPTY_VALUE"), vec!["delai"]);
        assert!(res.warnings().iter().any(|i| i.code == "EMPTY_VALUE"));
        assert!(assert_exportable(&res).is_err());

        // Pre-indexing: index tokens become warnings, placeholders allowed.
        let opts = RenderGateOptions { require_index: false, require_signing_date: true, check_static_page_labels: true };
        let scan = RenderedScan {
            dollar_tokens: vec![],
            bracket_vars: vec!["[قيد الفهرسة]".into(), "[ملف رقم 12]".into()],
            paragraph_texts: vec!["نص عادي".into()],
            static_page_labels: vec![],
        };
        let res2 = validate_render(&report, Some(&scan), &opts);
        assert_eq!(res2.items_of("LEFTOVER_VARIABLE").len(), 0);
        assert_eq!(res2.items_of("EMPTY_VALUE"), vec!["num_acte", "delai"]);

        // Technical artifact leak is always an error.
        let scan3 = RenderedScan { paragraph_texts: vec!["النص المستورد من ملف".into()], ..Default::default() };
        let res3 = validate_render(&RenderReport::default(), Some(&scan3), &RenderGateOptions::default());
        assert!(!res3.ok());
        assert_eq!(res3.items_of("TECHNICAL_ARTIFACT"), vec!["النص المستورد"]);
    }

    #[test]
    fn variable_validation_rows_and_filters() {
        let c = ctx(&[]);
        let rows = vec![
            VariableRow { name: "الثمن".into(), vtype: "amount".into(), value: "1500".into() },
            VariableRow { name: "التاريخ".into(), vtype: "date_letters".into(), value: "ليس تاريخا".into() },
            VariableRow { name: "الشخص".into(), vtype: "person".into(), value: "".into() },
        ];
        let md = "# أ\nالمبلغ [الثمن|amount_letters] في [التاريخ] بواسطة [الشخص]";
        let out = validate_variables(md, &rows, &c);
        assert!(!out.ok);
        let reasons: Vec<&str> = out.errors.iter().map(|e| e.reason.as_str()).collect();
        assert!(reasons.contains(&"not-a-date"));
        assert!(reasons.contains(&"empty"));
        assert!(!reasons.contains(&"amount-filter"));
    }

    #[test]
    fn readiness_headlines() {
        // No draft at all.
        let none = draft_readiness_core(None, &[], false, false);
        assert!(!none.ok);
        assert_eq!(none.blocking[0].code, "no-draft");
        assert_eq!(none.headline, "لا توجد مسوّدة لهذا الملف — ابدأ التحرير من نموذج");

        // One blocking field (singular headline).
        let errs = vec![VariableError {
            name: "الثمن".into(),
            vtype: "amount".into(),
            reason: "empty".into(),
            message: reason_ar("empty"),
        }];
        let one = draft_readiness_core(Some("# أ\nنص [الثمن]"), &errs, false, false);
        assert!(!one.ok);
        assert_eq!(one.headline, "حقل واحد يحتاج إكمالًا");
        assert_eq!(one.blocking[0].code, "empty");

        // Two blocking fields (plural headline).
        let two_errs = vec![errs[0].clone(), errs[0].clone()];
        let two = draft_readiness_core(Some("# أ\nنص"), &two_errs, false, false);
        assert_eq!(two.headline, "2 حقول تحتاج إكمالًا");

        // Clean + approvable / stale working copy / needs upload.
        let ready = draft_readiness_core(Some("# أ\nنص كامل"), &[], false, true);
        assert!(ready.ok && ready.approvable);
        assert_eq!(ready.headline, "المسوّدة ونسخة العمل جاهزتان للاعتماد");

        let stale = draft_readiness_core(Some("# أ\nنص كامل"), &[], true, false);
        assert_eq!(stale.headline, "تغيّرت المسوّدة — أعد تحميل نسخة العمل للمراجعة قبل الاعتماد");

        let upload = draft_readiness_core(Some("# أ\nنص كامل"), &[], false, false);
        assert_eq!(upload.headline, "المسوّدة مكتملة — حمّل نسخة العمل للمراجعة قبل الاعتماد");

        // Empty document blocks as no-clauses before variable errors.
        let empty_doc = draft_readiness_core(Some(""), &[], false, false);
        assert_eq!(empty_doc.blocking[0].code, "no-clauses");
    }
}
