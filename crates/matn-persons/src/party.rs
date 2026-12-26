//! Party (طرف) normalization and summary — pure core of
//! `party_registry.py` (`_clean_line`, `_normalize_members`,
//! `_normalize_rep`, `format_summary`).
//!
//! Parties are stored over the persons registry with an extension blob
//! (group members / representative). Group status in the reference is
//! `snapshot.kind == "group"`; the linguistic reviewer consumes the
//! same shapes.

/// Collapse whitespace runs and cap length (reference `_clean_line`).
pub fn clean_line(value: &str, limit: usize) -> String {
    let replaced: String = value
        .chars()
        .map(|c| {
            if c == '\r' || c == '\n' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    replaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberRaw {
    pub name: Option<String>,
    pub identifier: Option<String>,
    pub share: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub identifier: String,
    pub share: String,
}

/// Normalize group members; entries without a name are dropped.
pub fn normalize_members(raw: &[MemberRaw]) -> Vec<Member> {
    let mut out = Vec::new();
    for item in raw {
        let name = clean_line(item.name.as_deref().unwrap_or(""), 90);
        if name.is_empty() {
            continue;
        }
        out.push(Member {
            name,
            identifier: clean_line(item.identifier.as_deref().unwrap_or(""), 60),
            share: clean_line(item.share.as_deref().unwrap_or(""), 40),
        });
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepresentativeRaw {
    pub name: Option<String>,
    pub role: Option<String>,
    pub basis: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Representative {
    pub name: String,
    pub role: String,
    pub basis: String,
}

/// Normalize a legal representative; role defaults to «ممثّل قانوني».
pub fn normalize_rep(raw: Option<&RepresentativeRaw>) -> Option<Representative> {
    let raw = raw?;
    let name = clean_line(raw.name.as_deref().unwrap_or(""), 90);
    if name.is_empty() {
        return None;
    }
    let role = clean_line(raw.role.as_deref().unwrap_or(""), 60);
    Some(Representative {
        name,
        role: if role.is_empty() {
            "ممثّل قانوني".to_string()
        } else {
            role
        },
        basis: clean_line(raw.basis.as_deref().unwrap_or(""), 120),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartyView {
    pub name: String,
    /// individual | entity | group
    pub kind: String,
    pub identifier: String,
    pub members: Vec<Member>,
    pub representative: Option<Representative>,
}

/// One-line party summary for lists and audit details (reference
/// `format_summary`, capped at 400 chars).
pub fn format_summary(party: &PartyView) -> String {
    let mut base = party.name.clone();
    if party.kind == "group" && !party.members.is_empty() {
        let parts: Vec<String> = party
            .members
            .iter()
            .map(|m| {
                let mut label = m.name.clone();
                if !m.identifier.is_empty() {
                    label.push_str(&format!(" ({})", m.identifier));
                }
                if !m.share.is_empty() {
                    label.push_str(&format!(" [{}]", m.share));
                }
                label
            })
            .collect();
        base = format!("{base}: {}", parts.join("، "));
    } else if !party.identifier.is_empty() {
        base.push_str(&format!(" ({})", party.identifier));
    }
    if let Some(rep) = &party.representative {
        if !rep.name.is_empty() {
            let basis = if rep.basis.is_empty() {
                String::new()
            } else {
                format!(" بموجب {}", rep.basis)
            };
            let role = if rep.role.is_empty() {
                "ممثّل"
            } else {
                rep.role.as_str()
            };
            base.push_str(&format!(" — يمثّله {} ({role}{basis})", rep.name));
        }
    }
    base.chars().take(400).collect()
}

/// Snapshot kind used by the bound-roles agreement check: a party with
/// group members is a "group" snapshot (reference `_row_to_party`).
pub fn snapshot_kind(kind: &str) -> &'static str {
    if kind == "group" {
        "group"
    } else if kind == "entity" {
        "entity"
    } else {
        "individual"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden: ce.party_registry helpers on these exact inputs.
    #[test]
    fn golden_clean_and_normalize() {
        assert_eq!(clean_line("أحمد\nبن\tيوسف  و", 140), "أحمد بن يوسف و");
        assert_eq!(clean_line(&"x".repeat(200), 10), "xxxxxxxxxx");

        let members = normalize_members(&[
            MemberRaw {
                name: Some("أحمد".into()),
                identifier: Some("123".into()),
                share: Some("50%".into()),
            },
            MemberRaw {
                name: Some(String::new()),
                identifier: None,
                share: None,
            },
            MemberRaw {
                name: Some("سارة".into()),
                identifier: None,
                share: None,
            },
        ]);
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].identifier, "123");
        assert_eq!(members[1].share, "");

        let rep = normalize_rep(Some(&RepresentativeRaw {
            name: Some("محامي".into()),
            role: None,
            basis: Some("توكيل".into()),
        }))
        .unwrap();
        assert_eq!(rep.role, "ممثّل قانوني");
        assert!(normalize_rep(Some(&RepresentativeRaw::default())).is_none());
        assert!(normalize_rep(None).is_none());
    }

    #[test]
    fn golden_summaries() {
        let group = PartyView {
            name: "شركة الأمل".into(),
            kind: "group".into(),
            identifier: String::new(),
            members: vec![
                Member {
                    name: "أحمد".into(),
                    identifier: "111".into(),
                    share: "60%".into(),
                },
                Member {
                    name: "سارة".into(),
                    identifier: String::new(),
                    share: "40%".into(),
                },
            ],
            representative: Some(Representative {
                name: "خالد".into(),
                role: "مدير".into(),
                basis: "عقد التأسيس".into(),
            }),
        };
        assert_eq!(
            format_summary(&group),
            "شركة الأمل: أحمد (111) [60%]، سارة [40%] — يمثّله خالد (مدير بموجب عقد التأسيس)"
        );

        let individual = PartyView {
            name: "أحمد بن يوسف".into(),
            kind: "individual".into(),
            identifier: "123456".into(),
            members: vec![],
            representative: None,
        };
        assert_eq!(format_summary(&individual), "أحمد بن يوسف (123456)");

        let entity = PartyView {
            name: "مؤسسة النور".into(),
            kind: "entity".into(),
            identifier: "RC99".into(),
            members: vec![],
            representative: Some(Representative {
                name: "ليلى".into(),
                role: String::new(),
                basis: String::new(),
            }),
        };
        assert_eq!(
            format_summary(&entity),
            "مؤسسة النور (RC99) — يمثّله ليلى (ممثّل)"
        );
    }

    #[test]
    fn snapshot_kinds() {
        assert_eq!(snapshot_kind("group"), "group");
        assert_eq!(snapshot_kind("entity"), "entity");
        assert_eq!(snapshot_kind("individual"), "individual");
        assert_eq!(snapshot_kind("whatever"), "individual");
    }
}
