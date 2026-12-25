//! مَتْن workspace — the product-shaped definition layer.
//!
//! WordCraft's ribbon is Word's ribbon (13 tabs in
//! `crates/engine/src/ribbon.rs`: File/Home/Insert/Draw/Design/Layout/
//! References/Mailings/Review/View/Developer/Citations/Help). Matn does
//! **not** rename those tabs. Instead the workspace is organized around
//! the notary's job, in six tabs:
//!
//! العقد · التحرير · الإدراج · تخطيط العقد · المراجعة · الاعتماد والإصدار
//!
//! Every command below is either an existing WordCraft engine command id
//! (verified against `CommandSpec::new("…")` in the upstream checkout) or
//! a new `matn.*` command owned by this product layer. This crate is pure
//! data so the Phase-2 egui shell renders exactly this definition.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabId {
    Contract,
    Editing,
    Insert,
    ContractLayout,
    Review,
    Approval,
}

impl TabId {
    pub fn label_ar(self) -> &'static str {
        match self {
            TabId::Contract => "العقد",
            TabId::Editing => "التحرير",
            TabId::Insert => "الإدراج",
            TabId::ContractLayout => "تخطيط العقد",
            TabId::Review => "المراجعة",
            TabId::Approval => "الاعتماد والإصدار",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDef {
    pub id: &'static str,
    pub label_ar: &'static str,
    /// True when this is a new `matn.*` command (not a WordCraft engine id).
    pub matn_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDef {
    pub title_ar: &'static str,
    pub commands: Vec<CommandDef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabDef {
    pub id: TabId,
    pub label_ar: &'static str,
    pub groups: Vec<GroupDef>,
}

fn existing(id: &'static str, label_ar: &'static str) -> CommandDef {
    CommandDef {
        id,
        label_ar,
        matn_new: false,
    }
}

fn matn(id: &'static str, label_ar: &'static str) -> CommandDef {
    CommandDef {
        id,
        label_ar,
        matn_new: true,
    }
}

/// Quick Access Toolbar defaults (same three familiar actions as upstream).
pub fn quick_access_commands() -> [&'static str; 3] {
    ["file.save", "edit.undo", "edit.redo"]
}

/// The six Matn tabs, in display order.
pub fn matn_tabs() -> Vec<TabDef> {
    vec![
        TabDef {
            id: TabId::Contract,
            label_ar: "العقد",
            groups: vec![
                GroupDef {
                    title_ar: "إنشاء العقد",
                    commands: vec![
                        existing("file.newFromTemplate", "جديد من قالب"),
                        matn("matn.contract.newDeposit", "إيداع جديد"),
                        matn("matn.contract.type", "نوع العقد"),
                        matn("matn.contract.parties", "الأطراف"),
                    ],
                },
                GroupDef {
                    title_ar: "بيانات العقد",
                    commands: vec![
                        matn("matn.contract.data", "بيانات العقد"),
                        matn("matn.contract.variables", "المتغيرات"),
                    ],
                },
                GroupDef {
                    title_ar: "القوالب",
                    commands: vec![
                        existing("file.listTemplates", "قوالب المكتب"),
                        existing("file.saveTemplate", "حفظ كقالب"),
                        matn("matn.template.manage", "إدارة القوالب"),
                    ],
                },
            ],
        },
        TabDef {
            id: TabId::Editing,
            label_ar: "التحرير",
            groups: vec![
                GroupDef {
                    title_ar: "الحافظة",
                    commands: vec![
                        existing("edit.cut", "قص"),
                        existing("edit.copy", "نسخ"),
                        existing("edit.paste", "لصق"),
                        existing("edit.undo", "تراجع"),
                        existing("edit.redo", "إعادة"),
                    ],
                },
                GroupDef {
                    title_ar: "الخط",
                    commands: vec![
                        existing("format.bold", "عريض"),
                        existing("format.italic", "مائل"),
                        existing("format.underline", "تسطير"),
                        existing("format.font", "الخط"),
                        existing("format.fontDialog", "حوار الخط"),
                    ],
                },
                GroupDef {
                    title_ar: "الفقرة والأنماط",
                    commands: vec![
                        existing("para.alignRight", "محاذاة لليمين"),
                        existing("para.alignCenter", "توسيط"),
                        existing("para.alignLeft", "محاذاة لليسار"),
                        existing("para.align", "ضبط الفقرة"),
                        existing("styles.apply", "تطبيق نمط"),
                        existing("styles.list", "أنماط العقد"),
                    ],
                },
            ],
        },
        TabDef {
            id: TabId::Insert,
            label_ar: "الإدراج",
            groups: vec![
                GroupDef {
                    title_ar: "البنود والمتغيرات",
                    commands: vec![
                        matn("matn.clause.insert", "إدراج بند"),
                        matn("matn.variable.insert", "إدراج متغير"),
                        matn("matn.variable.tafqeet", "تفقيط (كلمات + أرقام)"),
                    ],
                },
                GroupDef {
                    title_ar: "الجداول والصور",
                    commands: vec![
                        existing("insert.table", "جدول"),
                        existing("insert.picture", "صورة"),
                    ],
                },
                GroupDef {
                    title_ar: "الحقول وترقيم الصفحات",
                    commands: vec![
                        existing("insert.field", "حقل"),
                        existing("insert.pageField", "رقم الصفحة"),
                        matn("matn.page.label", "الصفحة الأولى والأخيرة"),
                    ],
                },
            ],
        },
        TabDef {
            id: TabId::ContractLayout,
            label_ar: "تخطيط العقد",
            groups: vec![
                GroupDef {
                    title_ar: "الصفحة",
                    commands: vec![
                        existing("layout.margins", "الهوامش"),
                        existing("layout.pageSetup", "إعداد الصفحة"),
                        existing("layout.size", "حجم الصفحة"),
                        existing("layout.orientation", "الاتجاه"),
                        existing("layout.columns", "الأعمدة"),
                    ],
                },
                GroupDef {
                    title_ar: "الرؤوس والتذييلات",
                    commands: vec![
                        existing("insert.header", "إدراج رأس"),
                        existing("insert.footer", "إدراج تذييل"),
                        existing("insert.editHeader", "تحرير الرأس"),
                        existing("insert.editFooter", "تحرير التذييل"),
                        existing("layout.differentFirstPage", "صفحة أولى مختلفة"),
                    ],
                },
            ],
        },
        TabDef {
            id: TabId::Review,
            label_ar: "المراجعة",
            groups: vec![
                GroupDef {
                    title_ar: "البحث والتدقيق",
                    commands: vec![
                        existing("edit.find", "بحث"),
                        existing("edit.findReplace", "بحث واستبدال"),
                        existing("review.issues", "مشاكل التدقيق"),
                        existing("review.proofing", "تدقيق اللغة"),
                        existing("review.comments", "التعليقات"),
                        existing("review.changes", "تتبّع التغييرات"),
                    ],
                },
                GroupDef {
                    title_ar: "التحقق من النواقص",
                    commands: vec![
                        matn("matn.review.gates", "بوابات دورة الحياة"),
                        matn("matn.review.missing", "النواقص والمتغيرات"),
                        existing("review.compare", "مقارنة الإصدارات"),
                    ],
                },
            ],
        },
        TabDef {
            id: TabId::Approval,
            label_ar: "الاعتماد والإصدار",
            groups: vec![
                GroupDef {
                    title_ar: "الاعتماد والتجميد",
                    commands: vec![
                        matn("matn.approval.approve", "اعتماد وتجميد"),
                        matn("matn.approval.newRevision", "فتح إصدار جديد"),
                    ],
                },
                GroupDef {
                    title_ar: "التصدير والأرشفة",
                    commands: vec![
                        existing("file.save", "حفظ"),
                        existing("file.saveAs", "حفظ باسم"),
                        existing("file.exportPdf", "تصدير PDF"),
                        existing("file.print", "طباعة"),
                        matn("matn.depot.index", "فهرسة في السجل"),
                        matn("matn.backup.create", "نسخ احتياطي"),
                    ],
                },
            ],
        },
    ]
}

// ---------------------------------------------------------------------------
// Contract outline (بنية العقد) — the side-pane structure of a deed.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SectionKind {
    Preamble,
    Designation,
    Price,
    PaymentTerms,
    Clauses,
    General,
}

impl SectionKind {
    pub fn label_ar(self) -> &'static str {
        match self {
            SectionKind::Preamble => "الديباجة",
            SectionKind::Designation => "التعيين",
            SectionKind::Price => "الثمن",
            SectionKind::PaymentTerms => "كيفيات الدفع",
            SectionKind::Clauses => "الأحكام",
            SectionKind::General => "أحكام عامة",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineSection {
    pub kind: SectionKind,
    pub title_ar: &'static str,
    pub required: bool,
}

/// Default deed outline shown in the structure pane.
pub fn default_contract_outline() -> Vec<OutlineSection> {
    vec![
        OutlineSection {
            kind: SectionKind::Preamble,
            title_ar: "الديباجة",
            required: true,
        },
        OutlineSection {
            kind: SectionKind::Designation,
            title_ar: "التعيين",
            required: true,
        },
        OutlineSection {
            kind: SectionKind::Price,
            title_ar: "الثمن",
            required: true,
        },
        OutlineSection {
            kind: SectionKind::PaymentTerms,
            title_ar: "كيفيات الدفع",
            required: false,
        },
        OutlineSection {
            kind: SectionKind::Clauses,
            title_ar: "الأحكام والبنود",
            required: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_matn_tabs_in_order() {
        let tabs = matn_tabs();
        let labels: Vec<&str> = tabs.iter().map(|t| t.label_ar).collect();
        assert_eq!(
            labels,
            vec![
                "العقد",
                "التحرير",
                "الإدراج",
                "تخطيط العقد",
                "المراجعة",
                "الاعتماد والإصدار"
            ]
        );
        // None of Word's tab names is reused as a Matn tab.
        for word_tab in [
            "Home",
            "Insert",
            "Draw",
            "Design",
            "Layout",
            "References",
            "Mailings",
            "Review",
            "View",
            "Developer",
            "Citations",
            "Help",
        ] {
            assert!(
                !labels.contains(&word_tab),
                "tab {word_tab} must not appear"
            );
        }
    }

    #[test]
    fn every_command_well_formed() {
        for tab in matn_tabs() {
            assert!(
                tab.groups.len() >= 2,
                "tab {} needs ≥2 groups",
                tab.label_ar
            );
            for group in &tab.groups {
                assert!(!group.commands.is_empty(), "group {} empty", group.title_ar);
                for cmd in &group.commands {
                    assert!(cmd.id.contains('.'), "command id {} malformed", cmd.id);
                    if cmd.matn_new {
                        assert!(
                            cmd.id.starts_with("matn."),
                            "new command {} must be matn.*",
                            cmd.id
                        );
                    } else {
                        assert!(
                            !cmd.id.starts_with("matn."),
                            "existing command {} mis-tagged",
                            cmd.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn familiar_editing_and_approval_present() {
        let tabs = matn_tabs();
        let all: Vec<&CommandDef> = tabs
            .iter()
            .flat_map(|t| t.groups.iter().flat_map(|g| g.commands.iter()))
            .collect();
        let has = |id: &str| all.iter().any(|c| c.id == id);
        for id in [
            "format.bold",
            "edit.undo",
            "edit.copy",
            "insert.table",
            "file.exportPdf",
            "file.print",
        ] {
            assert!(has(id), "missing familiar command {id}");
        }
        assert!(has("matn.approval.approve"));
        assert!(has("matn.variable.tafqeet"));
        assert!(has("matn.page.label"));
        assert_eq!(
            quick_access_commands(),
            ["file.save", "edit.undo", "edit.redo"]
        );
    }

    #[test]
    fn outline_starts_with_preamble() {
        let outline = default_contract_outline();
        let titles: Vec<&str> = outline.iter().map(|s| s.title_ar).collect();
        assert_eq!(titles[0], "الديباجة");
        assert!(titles.contains(&"التعيين"));
        assert!(titles.contains(&"الثمن"));
        assert!(titles.contains(&"كيفيات الدفع"));
        assert!(outline.iter().filter(|s| s.required).count() >= 3);
    }
}
