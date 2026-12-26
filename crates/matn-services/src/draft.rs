//! Draft authoring service — `DraftServiceMixin` text/variable flows
//! (`ce/services/draft_service.py`): modele creation, draft start,
//! save with snapshot revisions, snapshot history/restore, variables
//! (fill-once upsert), and clause exclusions.
//!
//! The working-copy generation/download flows and render previews
//! land with the rendering port; `brouillon_view` already carries
//! the working-copy status (via `approval::working_copy_status`).

use crate::approval::{draft_exclusions, resolve_signing, working_copy_status};
use crate::numbering::{require_depot, set_state_mirrored};
use matn_domain::lifecycle::State;
use matn_domain::signing::ResolvedSigning;
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::error::{Result, StorageError};
use matn_storage::json::JsonValue;
use matn_storage::repos::{actes, depots, drafts, misc};
use matn_storage::vault::Vault;
use matn_validation::WorkingCopyStatusCore;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::Path;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

const FROZEN_MSG: &str = "المسوّدة مقفولة بعد الاعتماد (REQ-VER-01) — افتح إصدارًا جديدًا أولًا";

fn actor_or<'a>(actor: &'a str) -> &'a str {
    if actor.is_empty() {
        "local"
    } else {
        actor
    }
}

fn maybe_advance_to_drafted(
    conn: &Connection,
    vault: &Vault,
    depot: &depots::DepotRow,
    actor: &str,
) -> Result<()> {
    if matches!(depot.state.as_str(), "DEPOSIT" | "READY" | "INDEXED") {
        set_state_mirrored(conn, vault, depot.id, State::Drafted.code(), actor, "تحرير")?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Unified diff (difflib with n=1), LCS-based
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize), // old idx, new idx
    Delete(usize),       // old idx
    Insert(usize),       // new idx
}

/// `difflib.unified_diff(old, new, lineterm="", n=1)` joined by "\n".
pub fn simple_diff(old_text: &str, new_text: &str) -> String {
    let old: Vec<&str> = old_text.lines().collect();
    let new: Vec<&str> = new_text.lines().collect();
    if old == new {
        return String::new();
    }
    // LCS lengths (DP over suffixes).
    let (n, m) = (old.len(), new.len());
    let mut lcs = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if old[i] == new[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops: Vec<DiffOp> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if old[i] == new[j] {
            ops.push(DiffOp::Equal(i, j));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            ops.push(DiffOp::Delete(i));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(j));
            j += 1;
        }
    }
    while i < n {
        ops.push(DiffOp::Delete(i));
        i += 1;
    }
    while j < m {
        ops.push(DiffOp::Insert(j));
        j += 1;
    }

    // Group into hunks with 1 line of context (difflib get_grouped_opcodes n=1):
    // trim leading/trailing equals to 1; split equal runs longer than 2.
    let mut groups: Vec<Vec<DiffOp>> = Vec::new();
    let mut group: Vec<DiffOp> = Vec::new();
    for op in &ops {
        match op {
            DiffOp::Equal(_, _) => {
                if group.is_empty() {
                    // leading context: keep at most the last equal (filled below by trim logic)
                    group.push(*op);
                } else {
                    group.push(*op);
                }
            }
            _ => group.push(*op),
        }
        // Split: if the last two ops are Equal and the run since the last
        // change exceeds 2n, close the hunk keeping n trailing equals.
        let trailing_equals = group
            .iter()
            .rev()
            .take_while(|op| matches!(op, DiffOp::Equal(_, _)))
            .count();
        let has_change = group.iter().any(|op| !matches!(op, DiffOp::Equal(_, _)));
        if has_change && trailing_equals > 2 {
            let keep_from = group.len() - trailing_equals + 1;
            let rest: Vec<DiffOp> = group.drain(keep_from..).collect();
            groups.push(std::mem::take(&mut group));
            group = rest;
        }
    }
    if group.iter().any(|op| !matches!(op, DiffOp::Equal(_, _))) {
        groups.push(group);
    }
    // Trim each group: leading equals down to 1, trailing equals down to 1.
    let groups: Vec<Vec<DiffOp>> = groups
        .into_iter()
        .map(|mut g| {
            while g.len() > 1
                && matches!(g[0], DiffOp::Equal(_, _))
                && g.iter()
                    .skip(1)
                    .any(|op| !matches!(op, DiffOp::Equal(_, _)))
            {
                // keep only the final leading equal before the first change:
                // drop leading equals while more than one precedes a change
                let first_change = g
                    .iter()
                    .position(|op| !matches!(op, DiffOp::Equal(_, _)))
                    .unwrap();
                if first_change <= 1 {
                    break;
                }
                g.remove(0);
            }
            while g.len() > 1 && matches!(g[g.len() - 1], DiffOp::Equal(_, _)) {
                let last_change = g.iter().rposition(|op| !matches!(op, DiffOp::Equal(_, _)));
                match last_change {
                    Some(pos) if g.len() - pos - 1 <= 1 => break,
                    Some(_) => {
                        g.pop();
                    }
                    None => break,
                }
            }
            g
        })
        .collect();

    fn fmt_range(start: usize, len: usize) -> String {
        // difflib _format_range_unified: 1-based; length 1 → bare start.
        if len == 1 {
            format!("{}", start + 1)
        } else if len == 0 {
            format!("{},0", start)
        } else {
            format!("{},{}", start + 1, len)
        }
    }

    let mut out: Vec<String> = vec!["--- ".to_string(), "+++ ".to_string()];
    for group in &groups {
        if group.is_empty() {
            continue;
        }
        let old_start = group.iter().find_map(|op| match op {
            DiffOp::Equal(i, _) | DiffOp::Delete(i) => Some(*i),
            DiffOp::Insert(_) => None,
        });
        let new_start = group.iter().find_map(|op| match op {
            DiffOp::Equal(_, j) | DiffOp::Insert(j) => Some(*j),
            DiffOp::Delete(_) => None,
        });
        let old_len = group
            .iter()
            .filter(|op| matches!(op, DiffOp::Equal(_, _) | DiffOp::Delete(_)))
            .count();
        let new_len = group
            .iter()
            .filter(|op| matches!(op, DiffOp::Equal(_, _) | DiffOp::Insert(_)))
            .count();
        // Empty-side ranges anchor at the insertion/deletion point:
        // difflib reports start = line before (0-based count), rendered by fmt_range as-is.
        let old_anchor = old_start.unwrap_or_else(|| {
            group
                .iter()
                .find_map(|op| match op {
                    DiffOp::Insert(j) => {
                        // number of old lines before this op
                        Some(
                            ops[..ops
                                .iter()
                                .position(|o| *o == DiffOp::Insert(*j))
                                .unwrap_or(0)]
                                .iter()
                                .filter(|op| matches!(op, DiffOp::Equal(_, _) | DiffOp::Delete(_)))
                                .count(),
                        )
                    }
                    _ => None,
                })
                .unwrap_or(0)
        });
        let new_anchor = new_start.unwrap_or_else(|| {
            group
                .iter()
                .find_map(|op| match op {
                    DiffOp::Delete(i) => Some(
                        ops[..ops
                            .iter()
                            .position(|o| *o == DiffOp::Delete(*i))
                            .unwrap_or(0)]
                            .iter()
                            .filter(|op| matches!(op, DiffOp::Equal(_, _) | DiffOp::Insert(_)))
                            .count(),
                    ),
                    _ => None,
                })
                .unwrap_or(0)
        });
        out.push(format!(
            "@@ -{} +{} @@",
            fmt_range(old_anchor, old_len),
            fmt_range(new_anchor, new_len)
        ));
        for op in group {
            match op {
                DiffOp::Equal(i, _) => out.push(format!(" {}", old[*i])),
                DiffOp::Delete(i) => out.push(format!("-{}", old[*i])),
                DiffOp::Insert(j) => out.push(format!("+{}", new[*j])),
            }
        }
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// Modeles
// ---------------------------------------------------------------------------

pub fn modele_labels(conn: &Connection) -> Result<Vec<misc::ModeleRow>> {
    // Reference returns every modele row (all()).
    let mut stmt = conn.prepare(
        "SELECT id, type_acte_id, label, markdown, direction, source, created_at FROM act_modele ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(misc::ModeleRow {
                id: row.get("id")?,
                type_acte_id: row.get::<_, Option<i64>>("type_acte_id")?.unwrap_or(0),
                label: row.get::<_, Option<String>>("label")?.unwrap_or_default(),
                markdown: row
                    .get::<_, Option<String>>("markdown")?
                    .unwrap_or_default(),
                direction: row
                    .get::<_, Option<String>>("direction")?
                    .unwrap_or_default(),
                source: row.get::<_, Option<String>>("source")?.unwrap_or_default(),
                created_at: row
                    .get::<_, Option<String>>("created_at")?
                    .unwrap_or_default(),
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn create_modele(
    conn: &Connection,
    type_label: &str,
    label: &str,
    markdown: &str,
    direction: &str,
) -> Result<i64> {
    let type_id = match misc::type_acte_by_label(conn, type_label)? {
        Some(row) => row.id,
        None => misc::type_acte_ensure(conn, type_label, "")?,
    };
    let direction = if direction.is_empty() {
        "RTL"
    } else {
        direction
    };
    let modele_id = misc::modele_create(conn, type_id, label, markdown, direction, "local")?;
    let parsed = matn_authoring::parse(markdown, false);
    for clause in &parsed.clauses {
        misc::clause_create(
            conn,
            modele_id,
            clause.position as i64,
            &clause.title,
            &clause.body,
            true,
        )?;
    }
    Ok(modele_id)
}

// ---------------------------------------------------------------------------
// Draft view
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ClauseView {
    pub position: usize,
    pub title: String,
    pub body: String,
    pub segments: Vec<matn_authoring::Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableView {
    pub name: String,
    pub vtype: String,
    pub value: String,
    pub occurrences: usize,
    pub clauses: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftView {
    pub depot: depots::DepotRow,
    pub acte: Option<actes::ActeRow>,
    pub draft: drafts::BrouillonRow,
    pub clauses: Vec<ClauseView>,
    pub variables: Vec<VariableView>,
    pub warnings: Vec<String>,
    pub excluded: Vec<i64>,
    pub working_copy: WorkingCopyStatusCore,
    pub signing: ResolvedSigning,
}

pub fn brouillon_view(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
) -> Result<DraftView> {
    let depot = require_depot(conn, depot_id)?;
    let acte = actes::by_depot(conn, depot_id)?;
    let draft = drafts::by_depot(conn, depot_id)?.ok_or_else(|| msg("لا توجد مسوّدة"))?;
    let stored: BTreeMap<String, drafts::BrouillonVariableRow> =
        drafts::variables_for(conn, draft.id)?
            .into_iter()
            .map(|v| (v.name.clone(), v))
            .collect();
    let parsed = matn_authoring::parse(&draft.markdown, false);
    let mut variables: Vec<VariableView> = Vec::new();
    for var in &parsed.variables {
        let row = stored.get(&var.name);
        variables.push(VariableView {
            name: var.name.clone(),
            vtype: row
                .map(|r| r.vtype.clone())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| var.vtype.clone()),
            value: row.map(|r| r.value.clone()).unwrap_or_default(),
            occurrences: var.occurrences,
            clauses: var.clauses.clone(),
        });
    }
    let values_by_name: BTreeMap<String, String> = variables
        .iter()
        .map(|v| (v.name.clone(), v.value.clone()))
        .collect();
    let clauses: Vec<ClauseView> = parsed
        .clauses
        .iter()
        .map(|c| ClauseView {
            position: c.position,
            title: c.title.clone(),
            body: c.body.clone(),
            segments: matn_authoring::body_segments(&c.body, Some(&values_by_name)),
        })
        .collect();
    Ok(DraftView {
        signing: resolve_signing(conn, &depot)?,
        excluded: draft_exclusions(conn, draft.id),
        working_copy: working_copy_status(conn, vault, wc_root, depot_id, "acte")?,
        warnings: parsed.warnings,
        variables,
        clauses,
        draft,
        acte,
        depot,
    })
}

fn sync_variables(conn: &Connection, brouillon_id: i64, markdown: &str) -> Result<()> {
    let parsed = matn_authoring::parse(markdown, false);
    let existing: BTreeMap<String, drafts::BrouillonVariableRow> =
        drafts::variables_for(conn, brouillon_id)?
            .into_iter()
            .map(|v| (v.name.clone(), v))
            .collect();
    for var in &parsed.variables {
        let row = existing.get(&var.name);
        let vtype = row
            .map(|r| r.vtype.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| var.vtype.clone());
        let value = row.map(|r| r.value.clone()).unwrap_or_default();
        drafts::upsert_variable(conn, brouillon_id, &var.name, &vtype, &value)?;
    }
    Ok(())
}

fn require_unfrozen(draft: &drafts::BrouillonRow) -> Result<()> {
    if draft.frozen != 0 {
        return Err(msg(FROZEN_MSG));
    }
    Ok(())
}

pub fn start_draft(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    modele_id: Option<i64>,
    markdown: Option<&str>,
    actor: &str,
) -> Result<DraftView> {
    let actor = actor_or(actor);
    let depot = require_depot(conn, depot_id)?;
    let (markdown_text, direction) = match markdown {
        Some(md) => {
            let direction = match modele_id {
                Some(mid) => misc::modele_get(conn, mid)?
                    .map(|m| m.direction)
                    .unwrap_or_else(|| "RTL".into()),
                None => "RTL".to_string(),
            };
            (md.to_string(), direction)
        }
        None => {
            let modele = match modele_id {
                Some(mid) => misc::modele_get(conn, mid)?,
                None => None,
            };
            match modele {
                Some(m) => (
                    m.markdown.clone(),
                    if m.direction.is_empty() {
                        "RTL".into()
                    } else {
                        m.direction.clone()
                    },
                ),
                None => return Err(msg("اختر نموذجًا أو ألصق نصًا")),
            }
        }
    };
    let draft =
        drafts::ensure_by_depot(conn, depot_id, modele_id, &markdown_text, &direction, None)?;
    sync_variables(conn, draft.id, &markdown_text)?;
    if drafts::revisions_for(conn, draft.id)?.is_empty() {
        drafts::append_revision(conn, draft.id, actor, &markdown_text, "", "بداية التحرير")?;
    }
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "draft.start",
        "brouillon",
        &draft.id.to_string(),
        &format!(
            "modele={}",
            modele_id
                .map(|n| n.to_string())
                .unwrap_or_else(|| "None".into())
        ),
        "REQ-DATA-01",
    )?;
    maybe_advance_to_drafted(conn, vault, &depot, actor)?;
    brouillon_view(conn, vault, wc_root, depot_id)
}

pub fn save_draft(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    markdown: &str,
    actor: &str,
    reason: &str,
) -> Result<DraftView> {
    let actor = actor_or(actor);
    let depot = require_depot(conn, depot_id)?;
    let draft = drafts::by_depot(conn, depot_id)?.ok_or_else(|| msg("لا توجد مسوّدة"))?;
    require_unfrozen(&draft)?;
    let old_markdown = draft.markdown.clone();
    drafts::save_markdown(conn, draft.id, markdown)?;
    sync_variables(conn, draft.id, markdown)?;
    let diff = simple_diff(&old_markdown, markdown);
    drafts::append_revision(
        conn,
        draft.id,
        actor,
        markdown,
        &diff,
        if reason.is_empty() { "حفظ" } else { reason },
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "draft.save",
        "brouillon",
        &draft.id.to_string(),
        &format!(
            "chars={} diff_lines={}",
            markdown.chars().count(),
            diff.lines().count()
        ),
        "REQ-AUD-01",
    )?;
    maybe_advance_to_drafted(conn, vault, &depot, actor)?;
    brouillon_view(conn, vault, wc_root, depot_id)
}

// ---------------------------------------------------------------------------
// Snapshot history
// ---------------------------------------------------------------------------

fn snapshot_rows_sorted(conn: &Connection, draft_id: i64) -> Result<Vec<drafts::RevisionRow>> {
    let mut rows = drafts::revisions_for(conn, draft_id)?;
    rows.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    Ok(rows)
}

fn require_draft_row(conn: &Connection, depot_id: i64) -> Result<drafts::BrouillonRow> {
    require_depot(conn, depot_id)?;
    drafts::by_depot(conn, depot_id)?.ok_or_else(|| msg(matn_validation::reason_ar("no-draft")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub revision: usize,
    pub actor: String,
    pub created_at: String,
    pub reason: String,
    pub chars: usize,
    pub diff_lines: usize,
    pub current: bool,
}

pub fn snapshot_history(
    conn: &Connection,
    depot_id: i64,
    limit: usize,
) -> Result<Vec<SnapshotMeta>> {
    let draft = require_draft_row(conn, depot_id)?;
    let rows = snapshot_rows_sorted(conn, draft.id)?;
    let total = rows.len();
    let mut out: Vec<SnapshotMeta> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| SnapshotMeta {
            revision: idx + 1,
            actor: row.actor.clone(),
            created_at: row.created_at.clone(),
            reason: row.reason.clone(),
            chars: row.snapshot_md.chars().count(),
            diff_lines: row.diff.lines().count(),
            current: idx + 1 == total,
        })
        .collect();
    out.reverse();
    out.truncate(limit);
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotView {
    pub revision: usize,
    pub actor: String,
    pub created_at: String,
    pub reason: String,
    pub markdown: String,
    pub diff: String,
}

pub fn snapshot_view(conn: &Connection, depot_id: i64, revision: usize) -> Result<SnapshotView> {
    let draft = require_draft_row(conn, depot_id)?;
    let rows = snapshot_rows_sorted(conn, draft.id)?;
    if revision == 0 || revision > rows.len() {
        return Err(msg(format!(
            "لا يوجد إصدار رقم {revision} (المتاح: 1..{})",
            rows.len()
        )));
    }
    let row = &rows[revision - 1];
    Ok(SnapshotView {
        revision,
        actor: row.actor.clone(),
        created_at: row.created_at.clone(),
        reason: row.reason.clone(),
        markdown: row.snapshot_md.clone(),
        diff: row.diff.clone(),
    })
}

pub fn restore_snapshot(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    revision: usize,
    actor: &str,
) -> Result<DraftView> {
    let actor = actor_or(actor);
    let draft = require_draft_row(conn, depot_id)?;
    require_unfrozen(&draft)?;
    let snapshot = snapshot_view(conn, depot_id, revision)?;
    let diff = simple_diff(&draft.markdown, &snapshot.markdown);
    drafts::save_markdown(conn, draft.id, &snapshot.markdown)?;
    sync_variables(conn, draft.id, &snapshot.markdown)?;
    drafts::append_revision(
        conn,
        draft.id,
        actor,
        &snapshot.markdown,
        &diff,
        &format!("استعادة الإصدار {revision}"),
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "draft.restore",
        "brouillon",
        &draft.id.to_string(),
        &format!("revision={revision}"),
        "REQ-AUD-01",
    )?;
    brouillon_view(conn, vault, wc_root, depot_id)
}

// ---------------------------------------------------------------------------
// Variables & exclusions
// ---------------------------------------------------------------------------

pub fn set_variable(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    name: &str,
    value: &str,
    vtype: Option<&str>,
    actor: &str,
) -> Result<()> {
    let actor = actor_or(actor);
    let draft = require_draft_row(conn, depot_id)?;
    require_unfrozen(&draft)?;
    let existing: BTreeMap<String, drafts::BrouillonVariableRow> =
        drafts::variables_for(conn, draft.id)?
            .into_iter()
            .map(|v| (v.name.clone(), v))
            .collect();
    let resolved_type: String = match vtype {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => existing
            .get(name)
            .map(|r| r.vtype.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| matn_authoring::guess_type(name).to_string()),
    };
    drafts::upsert_variable(conn, draft.id, name, &resolved_type, value)?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "variable.set",
        "brouillon",
        &draft.id.to_string(),
        &format!("{name}({resolved_type})"),
        "REQ-VAR-01",
    )?;
    Ok(())
}

pub fn variable_values(conn: &Connection, depot_id: i64) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    if let Some(draft) = drafts::by_depot(conn, depot_id)? {
        for v in drafts::variables_for(conn, draft.id)? {
            out.insert(v.name, v.value);
        }
    }
    Ok(out)
}

pub fn set_exclusions(conn: &Connection, depot_id: i64, positions: &[i64]) -> Result<()> {
    let draft = require_draft_row(conn, depot_id)?;
    require_unfrozen(&draft)?;
    let mut sorted: Vec<i64> = positions.to_vec();
    sorted.sort_unstable();
    let value = JsonValue::Array(
        sorted
            .iter()
            .map(|p| JsonValue::Number(*p as f64))
            .collect(),
    );
    misc::setting_set_json(conn, &format!("draft.excluded.{}", draft.id), &value)
}

pub fn exclusions(conn: &Connection, depot_id: i64) -> Result<Vec<i64>> {
    match drafts::by_depot(conn, depot_id)? {
        None => Ok(Vec::new()),
        Some(d) => Ok(draft_exclusions(conn, d.id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matn_storage::open_memory;
    use std::path::PathBuf;

    fn wc_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("matn-draft-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn vault_for(root: &Path) -> Vault {
        Vault::plain(root.join("vault")).unwrap()
    }

    fn seed_depot(conn: &Connection) -> i64 {
        conn.execute(
            "INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع عقار')",
            [],
        )
        .unwrap();
        depots::create(
            conn,
            &depots::DepotRow {
                id: 0,
                ref_no: 1,
                year: 2026,
                received_at: "2026-03-01".into(),
                party1: "أحمد".into(),
                party2: "محمد".into(),
                phone1: String::new(),
                phone2: String::new(),
                type_acte_id: 1,
                declared_value: 1000.0,
                priority: 0,
                assigned_to: String::new(),
                note: String::new(),
                complete: 0,
                signature_at: String::new(),
                state: "DEPOSIT".into(),
                created_at: "2026-03-01T00:00:00Z".into(),
                is_approved: 0,
                approved_at: String::new(),
                is_indexed: 0,
                indexed_at: String::new(),
                signing_date_rule: String::new(),
            },
        )
        .unwrap()
    }

    #[test]
    fn simple_diff_goldens() {
        assert_eq!(
            simple_diff("# الحضور\nحضر [البائع] واتفقا.", "# الحضور\nحضر [البائع] واتفقا على تعديل.\nسطر جديد"),
            "--- \n+++ \n@@ -1,2 +1,3 @@\n # الحضور\n-حضر [البائع] واتفقا.\n+حضر [البائع] واتفقا على تعديل.\n+سطر جديد"
        );
        assert_eq!(
            simple_diff("a\nb\nc\nd\ne\nf\ng", "a\nB\nc\nd\ne\nF\ng"),
            "--- \n+++ \n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -5,3 +5,3 @@\n e\n-f\n+F\n g"
        );
        assert_eq!(
            simple_diff("", "x\ny"),
            "--- \n+++ \n@@ -0,0 +1,2 @@\n+x\n+y"
        );
        assert_eq!(
            simple_diff("x\ny", ""),
            "--- \n+++ \n@@ -1,2 +0,0 @@\n-x\n-y"
        );
        assert_eq!(
            simple_diff("a", "a\nb"),
            "--- \n+++ \n@@ -1 +1,2 @@\n a\n+b"
        );
        assert_eq!(
            simple_diff("b", "a\nb"),
            "--- \n+++ \n@@ -1 +1,2 @@\n+a\n b"
        );
        assert_eq!(
            simple_diff("only", "changed"),
            "--- \n+++ \n@@ -1 +1 @@\n-only\n+changed"
        );
        assert_eq!(
            simple_diff("a\nb\nc", "a\nX\nY\nc"),
            "--- \n+++ \n@@ -1,3 +1,4 @@\n a\n-b\n+X\n+Y\n c"
        );
        assert_eq!(simple_diff("same\ntext", "same\ntext"), "");
    }

    #[test]
    fn draft_flow_variables_snapshots() {
        let conn = open_memory().unwrap();
        let root = wc_root("flow");
        let vault = vault_for(&root);
        let depot_id = seed_depot(&conn);

        // Start from pasted markdown (no modele).
        let view = start_draft(
            &conn,
            &vault,
            &root,
            depot_id,
            None,
            Some("# الحضور\nحضر [البائع] وباع [العقار]."),
            "local",
        )
        .unwrap();
        assert_eq!(view.draft.revision_no, 1);
        assert_eq!(view.variables.len(), 2);
        assert_eq!(view.clauses.len(), 1);
        assert_eq!(view.depot.state, "DRAFTED");
        assert_eq!(view.excluded, Vec::<i64>::new());

        // Fill-once variable set + values map.
        set_variable(
            &conn,
            &vault,
            depot_id,
            "البائع",
            "أحمد بن يوسف",
            None,
            "local",
        )
        .unwrap();
        let values = variable_values(&conn, depot_id).unwrap();
        assert_eq!(
            values.get("البائع").map(|s| s.as_str()),
            Some("أحمد بن يوسف")
        );
        assert_eq!(values.get("العقار").map(|s| s.as_str()), Some(""));

        // Exclusions roundtrip (sorted).
        set_exclusions(&conn, depot_id, &[3, 1]).unwrap();
        assert_eq!(exclusions(&conn, depot_id).unwrap(), vec![1, 3]);

        // Save → snapshot #2 with a unified diff; history newest-first.
        let view = save_draft(
            &conn,
            &vault,
            &root,
            depot_id,
            "# الحضور\nحضر [البائع] وتسلّم [العقار].",
            "local",
            "",
        )
        .unwrap();
        assert!(view.draft.markdown.contains("تسلّم"));
        let history = snapshot_history(&conn, depot_id, 50).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].revision, 2);
        assert!(history[0].current);
        assert!(!history[1].current);
        assert!(
            history[0].diff_lines >= 4,
            "diff lines: {}",
            history[0].diff_lines
        );
        let snap1 = snapshot_view(&conn, depot_id, 1).unwrap();
        assert!(snap1.markdown.contains("وباع"));
        assert!(snapshot_view(&conn, depot_id, 99).is_err());

        // Restore forwards as a NEW snapshot (history never rewritten).
        let view = restore_snapshot(&conn, &vault, &root, depot_id, 1, "local").unwrap();
        assert!(view.draft.markdown.contains("وباع"));
        assert_eq!(snapshot_history(&conn, depot_id, 50).unwrap().len(), 3);

        // Frozen draft refuses save/set/restore (service-level Arabic message).
        drafts::freeze(&conn, view.draft.id).unwrap();
        assert!(save_draft(&conn, &vault, &root, depot_id, "# x", "local", "").is_err());
        assert!(set_variable(&conn, &vault, depot_id, "البائع", "آخر", None, "local").is_err());
        assert!(restore_snapshot(&conn, &vault, &root, depot_id, 1, "local").is_err());
        assert!(set_exclusions(&conn, depot_id, &[1]).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn modele_start_and_create() {
        let conn = open_memory().unwrap();
        let root = wc_root("modele");
        let vault = vault_for(&root);
        let depot_id = seed_depot(&conn);
        let modele_id = create_modele(
            &conn,
            "بيع عقار",
            "نموذج البيع",
            "# بند أول\nنص [المبلغ].",
            "RTL",
        )
        .unwrap();
        let clauses = misc::clauses_for_modele(&conn, modele_id).unwrap();
        assert_eq!(clauses.len(), 1);
        assert_eq!(clauses[0].include_default, 1);

        // No modele + no markdown → must choose.
        assert!(start_draft(&conn, &vault, &root, depot_id, None, None, "local").is_err());
        let view = start_draft(
            &conn,
            &vault,
            &root,
            depot_id,
            Some(modele_id),
            None,
            "local",
        )
        .unwrap();
        assert!(view.draft.markdown.contains("نص [المبلغ]"));
        assert_eq!(view.draft.modele_id, Some(modele_id));
        assert_eq!(view.variables.len(), 1);
        assert!(modele_labels(&conn)
            .unwrap()
            .iter()
            .any(|m| m.id == modele_id));

        let _ = std::fs::remove_dir_all(&root);
    }
}
