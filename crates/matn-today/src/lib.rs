//! لوحة اليوم — port of `today.py`: what needs work now, prioritized
//! along the real contract lifecycle, not mere counts.
//!
//! The reference reads live Engine queries; this port takes the same
//! facts as plain inputs (storage adapter supplies them in Phase 1.5+),
//! keeping the ordering/reason logic identical and unit-testable.

use matn_domain::lifecycle::State;
use std::collections::{BTreeMap, BTreeSet};

/// Default follow-up policy (settings keys `followup.stale_days` /
/// `followup.reminder_days`, from `services/common.py`).
pub const DEFAULT_STALE_DAYS: i64 = 3;
pub const DEFAULT_REMINDER_DAYS: i64 = 7;
pub const FOLLOWUP_KINDS: [&str; 5] = ["call", "sms", "letter", "visit", "note"];
pub const FOLLOWUP_OUTCOMES: [&str; 5] = ["answered", "no_answer", "promised", "sent", "other"];
pub const FOLLOWUP_LABELS_AR: [(&str, &str); 5] = [
    ("call", "مكالمة هاتفية"),
    ("sms", "رسالة نصية"),
    ("letter", "إشعار مكتوب"),
    ("visit", "حضور شخصي"),
    ("note", "ملاحظة"),
];
pub const FOLLOWUP_OUTCOME_LABELS_AR: [(&str, &str); 5] = [
    ("answered", "تمّ الرد"),
    ("no_answer", "لا رد"),
    ("promised", "وعد بإحضار الوثائق"),
    ("sent", "أُرسل الإشعار"),
    ("other", "غير ذلك"),
];

/// Final document kinds delivered to the party (`EXPORT_KINDS`).
pub const EXPORT_KINDS: [&str; 8] = [
    "acte",
    "copie",
    "extrait",
    "attestation_vente",
    "publication",
    "fiscale",
    "hypotheque",
    "boal",
];

pub fn priority_of(kind: &str) -> i32 {
    match kind {
        "approve" => 1,
        "index" => 2,
        "missing" => 3,
        "draft" => 4,
        "deliver" => 5,
        "archive" => 6,
        _ => 99,
    }
}

pub const ACTION_LABELS: [(&str, &str); 6] = [
    ("approve", "اعتماد النسخة الموقّعة"),
    ("index", "فهرسة العقد المعتمد في السجل"),
    ("missing", "متابعة المرفقات الاختيارية"),
    ("draft", "استكمال الصياغة وتحميل نسخة العمل"),
    ("deliver", "تسجيل تسليم الوثيقة"),
    ("archive", "إنشاء حزمة الأرشيف"),
];

pub fn action_label(kind: &str) -> &'static str {
    ACTION_LABELS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, v)| *v)
        .unwrap_or("")
}

// ---------------------------------------------------------------------------
// Dates (days-from-civil, Howard Hinnant's algorithm)
// ---------------------------------------------------------------------------

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_iso_day(text: &str) -> Option<(i64, i64, i64)> {
    let head: String = text.chars().take(10).collect();
    let parts: Vec<&str> = head.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

/// Whole days between two ISO dates (date part only); 0 when unparseable,
/// mirroring the reference's try/except around `date.fromisoformat`.
pub fn age_days(received_at: &str, today_iso: &str) -> i64 {
    let (Some((y1, m1, d1)), Some((y2, m2, d2))) =
        (parse_iso_day(received_at), parse_iso_day(today_iso))
    else {
        return 0;
    };
    days_from_civil(y2, m2, d2) - days_from_civil(y1, m1, d1)
}

// ---------------------------------------------------------------------------
// Inputs / outputs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DepotInfo {
    pub id: i64,
    pub ref_no: String,
    pub received_at: String,
    pub party1: String,
    pub party2: String,
    pub state: String,
    pub is_approved: bool,
    pub is_indexed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalQueueRow {
    pub depot_id: i64,
    pub approvable: bool,
    pub needs_working_copy: bool,
    pub blocking: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TodayInput {
    pub depots: Vec<DepotInfo>,
    pub approval_rows: Vec<ApprovalQueueRow>,
    /// Optional-document names still missing, keyed by depot id.
    pub missing_by_depot: BTreeMap<i64, Vec<String>>,
    /// Acte id per depot (None = no acte yet).
    pub acte_by_depot: BTreeMap<i64, i64>,
    /// Count of official-mode exported files (EXPORT_KINDS, non-PDF) per depot.
    pub exported_count_by_depot: BTreeMap<i64, usize>,
    /// Acte ids with at least one registered delivery.
    pub delivered_actes: BTreeSet<i64>,
    /// Acte ids with an archive package.
    pub archived_actes: BTreeSet<i64>,
    pub stale_days: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayItem {
    pub depot_id: i64,
    pub ref_no: String,
    pub party1: String,
    pub party2: String,
    pub state: String,
    pub state_label: String,
    pub kind: String,
    pub action: String,
    pub reason: String,
    pub age_days: i64,
    pub stale: bool,
    pub priority: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodaySummary {
    pub items: Vec<TodayItem>,
    pub total: usize,
    pub counts: BTreeMap<String, usize>,
}

fn state_label(state: &str) -> String {
    match State::from_code(state) {
        Some(s) => s.label_ar().to_string(),
        None => state.to_string(),
    }
}

pub fn build(input: &TodayInput, limit: usize, today_iso: &str) -> Vec<TodayItem> {
    let stale_days = if input.stale_days == 0 {
        DEFAULT_STALE_DAYS
    } else {
        input.stale_days
    };
    let mut items: Vec<TodayItem> = Vec::new();
    let by_id: BTreeMap<i64, &DepotInfo> = input.depots.iter().map(|d| (d.id, d)).collect();

    let mut add = |depot: &DepotInfo, kind: &str, reason: String, items: &mut Vec<TodayItem>| {
        let age = age_days(&depot.received_at, today_iso);
        items.push(TodayItem {
            depot_id: depot.id,
            ref_no: depot.ref_no.clone(),
            party1: depot.party1.clone(),
            party2: depot.party2.clone(),
            state: depot.state.clone(),
            state_label: state_label(&depot.state),
            kind: kind.to_string(),
            action: action_label(kind).to_string(),
            reason,
            age_days: age,
            stale: age > stale_days,
            priority: priority_of(kind),
        });
    };

    // 1) Drafts under edition / ready for approval.
    for row in &input.approval_rows {
        let Some(depot) = by_id.get(&row.depot_id) else {
            continue;
        };
        if row.approvable {
            add(
                depot,
                "approve",
                "نسخة العمل متطابقة وجاهزة للاعتماد والتجميد".into(),
                &mut items,
            );
        } else if row.needs_working_copy {
            add(
                depot,
                "draft",
                "المسوّدة مكتملة — حمّل نسخة العمل للمراجعة قبل الاعتماد".into(),
                &mut items,
            );
        } else {
            let first_two = row
                .blocking
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("، ");
            add(depot, "draft", format!("موقوف: {first_two}"), &mut items);
        }
    }

    // 2) Approved awaiting indexing + optional-attachment reminders at DEPOSIT.
    for depot in &input.depots {
        let missing = input.missing_by_depot.get(&depot.id);
        if depot.is_approved && !depot.is_indexed {
            add(
                depot,
                "index",
                "معتمد — جاهز للترقيم في الفهرس".into(),
                &mut items,
            );
            continue;
        }
        let missing_nonempty = missing.map(|m| !m.is_empty()).unwrap_or(false);
        if (depot.state == State::Deposit.code() || depot.state == State::Ready.code())
            && missing_nonempty
        {
            let missing = missing.unwrap();
            let shown = missing
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("، ");
            add(
                depot,
                "missing",
                format!("{} وثيقة اختيارية غير مرفقة: {shown}", missing.len()),
                &mut items,
            );
        }
    }

    // 3) Exported without delivery, delivered without archive.
    for depot in &input.depots {
        let Some(acte_id) = input.acte_by_depot.get(&depot.id) else {
            continue;
        };
        let exported = input
            .exported_count_by_depot
            .get(&depot.id)
            .copied()
            .unwrap_or(0);
        let delivered = input.delivered_actes.contains(acte_id);
        if exported > 0 && !delivered {
            add(
                depot,
                "deliver",
                format!("{exported} ملفًا رسميًا جاهزًا للتسليم"),
                &mut items,
            );
        }
        if delivered && !input.archived_actes.contains(acte_id) {
            add(
                depot,
                "archive",
                "تسليم مسجَّل بلا حزمة أرشيف".into(),
                &mut items,
            );
        }
    }

    items.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| b.age_days.cmp(&a.age_days))
            .then_with(|| a.depot_id.cmp(&b.depot_id))
    });
    items.truncate(limit);
    items
}

/// Full list + per-kind counts (dashboard strip); `limit` slices display items.
pub fn summary(input: &TodayInput, limit: usize, today_iso: &str) -> TodaySummary {
    let all = build(input, 1000, today_iso);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in &all {
        *counts.entry(item.kind.clone()).or_default() += 1;
    }
    let total = all.len();
    let mut shown = all;
    shown.truncate(limit);
    TodaySummary {
        items: shown,
        total,
        counts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depot(id: i64, state: &str, received: &str) -> DepotInfo {
        DepotInfo {
            id,
            ref_no: format!("DEP-{id}"),
            received_at: received.into(),
            party1: "أحمد".into(),
            party2: String::new(),
            state: state.into(),
            is_approved: false,
            is_indexed: false,
        }
    }

    #[test]
    fn priorities_order_and_stale() {
        let mut input = TodayInput {
            stale_days: 3,
            ..Default::default()
        };
        input.depots = vec![
            depot(1, "DEPOSIT", "2026-12-20"),
            depot(2, "DRAFTED", "2026-12-24"),
            depot(3, "APPROVED", "2026-12-01"),
        ];
        input.approval_rows = vec![ApprovalQueueRow {
            depot_id: 2,
            approvable: true,
            needs_working_copy: false,
            blocking: vec![],
        }];
        input
            .missing_by_depot
            .insert(1, vec!["بطاقة الهوية".into(), "رخصة".into(), "صورة".into()]);
        input.depots[2].is_approved = true;

        let items = build(&input, 8, "2026-12-25");
        let kinds: Vec<&str> = items.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(kinds, vec!["approve", "index", "missing"]);
        assert_eq!(items[0].action, "اعتماد النسخة الموقّعة");
        assert!(items[1].age_days == 24 && items[1].stale);
        assert!(items[2].reason.starts_with("3 وثيقة اختيارية"));
        assert!(items[2].reason.contains("بطاقة الهوية"));

        let sum = summary(&input, 2, "2026-12-25");
        assert_eq!(sum.total, 3);
        assert_eq!(sum.items.len(), 2);
        assert_eq!(sum.counts.get("approve"), Some(&1));
    }

    #[test]
    fn deliver_and_archive() {
        let mut input = TodayInput {
            stale_days: 3,
            ..Default::default()
        };
        input.depots = vec![
            depot(5, "EXPORTED", "2026-12-24"),
            depot(6, "DELIVERED", "2026-12-24"),
        ];
        input.acte_by_depot.insert(5, 50);
        input.acte_by_depot.insert(6, 60);
        input.exported_count_by_depot.insert(5, 2);
        input.delivered_actes.insert(60);
        let items = build(&input, 8, "2026-12-25");
        let kinds: Vec<&str> = items.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(kinds, vec!["deliver", "archive"]);
        assert!(items[0].reason.starts_with("2 ملفًا رسميًا"));
    }

    #[test]
    fn age_math() {
        assert_eq!(age_days("2026-12-20", "2026-12-25"), 5);
        assert_eq!(age_days("2026-02-28", "2026-03-01"), 1);
        assert_eq!(age_days("2024-02-28", "2024-03-01"), 2); // leap year
        assert_eq!(age_days("", "2026-12-25"), 0);
        assert_eq!(age_days("garbage", "2026-12-25"), 0);
    }
}
