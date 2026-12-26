//! Declared system limits — port of `limits.py`. The catalogue is
//! data the product shows the clerk verbatim; a limit is removed only
//! when a real test supports it. Strings are pinned against the
//! original module by the Phase-1.5 verification script.

pub const DOC_VERSION: &str = "2026-12";

pub const STATUS_SUPPORTED: &str = "مدعوم";
pub const STATUS_PARTIAL: &str = "جزئي";
pub const STATUS_NOT_SUPPORTED: &str = "غير مدعوم";
pub const STATUS_UNVERIFIED: &str = "غير مُتحقَّق";

/// (status, label) in reference order.
pub const STATUS_LABELS: [(&str, &str); 4] = [
    (STATUS_SUPPORTED, "مدعوم"),
    (STATUS_PARTIAL, "جزئي — يغطي جزءًا ويجب إكمال الباقي يدويًا"),
    (STATUS_NOT_SUPPORTED, "غير مدعوم"),
    (STATUS_UNVERIFIED, "غير مُتحقَّق في هذه البيئة"),
];

pub fn status_label(status: &str) -> &'static str {
    STATUS_LABELS
        .iter()
        .find(|(s, _)| *s == status)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitEntry {
    pub key: &'static str,
    pub title: &'static str,
    pub status: &'static str,
    pub today: &'static str,
    pub remains: &'static str,
}

/// The 15 declared limits, in reference order.
pub fn limits_catalogue() -> Vec<LimitEntry> {
    let e = |key, title, status, today, remains| LimitEntry {
        key,
        title,
        status,
        today,
        remains,
    };
    vec![
        e("ocr", "قراءة الوثائق الممسوحة (OCR)", STATUS_NOT_SUPPORTED,
          "المرفقات تُحفظ كما هي ببصمتها وتُفتح للعرض فقط؛ لا استخراج نص منها.",
          "إدخال بيانات المرفقات يدويًا."),
        e("signature", "التوقيع الإلكتروني والبصمة البيومترية", STATUS_NOT_SUPPORTED,
          "الاعتماد يسجّل اسمًا إلكترونيًا وبصمة ملف، ولا يصدر توقيعًا رقميًا معتمدًا.",
          "التوقيع اليدوي على الورق وحفظ الأصل."),
        e("accounting", "المحاسبة والوصولات المالية", STATUS_NOT_SUPPORTED,
          "يُسجَّل الرسم والطابع كقيم في ملف العقد، ولا تُمسك حسابات ولا أرصدة.",
          "مسك الحسابات في برنامج مستقل."),
        e("pdfa", "أرشفة PDF/A طويلة الأجل", STATUS_PARTIAL,
          "PDF الناتج PDF عادي؛ والوصل المصمَّم يخرج بخط مضمَّن لكن بلا ادّعاء PDF/A.",
          "التحويل إلى PDF/A بأداة خارجية عند الإيداع الرسمي."),
        e("sqlcipher", "تشفير ملف القاعدة بكامله", STATUS_NOT_SUPPORTED,
          "تُختم الأعمدة الشخصية (46 عمودًا) والمرفقات، لكن بنية القاعدة (أسماء، أعداد، علاقات) تبقى ظاهرة لمن يملك الملف.",
          "حفظ جهاز المكتب في مكان مادّي آمن، وتفعيل تشفير القرص."),
        e("legal-texts", "مطابقة النصوص القانونية الرسمية", STATUS_PARTIAL,
          "المرجع هو الدراسة المرفوعة؛ لم تُقارن كل صيغة بنص الجريدة الرسمية.",
          "مراجعة قانونية لكل قالب قبل الاستعمال الرسمي."),
        e("retention", "مدد الاحتفاظ والإتلاف المجدول", STATUS_NOT_SUPPORTED,
          "لا سياسة احتفاظ ولا إتلاف تلقائي؛ الأرشيف يبقى إلى أن يُحذف يدويًا.",
          "سياسة احتفاظ مكتوبة في المكتب."),
        e("templates", "اكتمال مكتبة القوالب", STATUS_PARTIAL,
          "المكتبة الرسمية 17 قالبًا (من 26 نوعًا) مثبَّتة بايتًا ببايت ببصمات بيانها؛ و9 أنواع بلا قالب رسمي — لا يُختلق لها شيء.",
          "توفير القوالب الرسمية للأنواع التسعة المتبقية من الجهة المالكة."),
        e("preview", "دقة المعاينة والطباعة", STATUS_PARTIAL,
          "المعاينة الأمينة تحتاج LibreOffice على جهاز المكتب؛ بدونه تُعلن المعاينة ذلك.",
          "تثبيت LibreOffice على أجهزة المكتب."),
        e("assistant", "المساعد الذكي", STATUS_PARTIAL,
          "معطّل افتراضيًا، ويعمل محليًا بلا إنترنت، ويعلن حدوده؛ لا يكتب في القاعدة.",
          "لا شيء — قرار المكتب بتفعيله."),
        e("windows", "التشغيل على Windows", STATUS_PARTIAL,
          "اجتاز CI على Windows بناء PyInstaller ومثبّت Inno Setup، والتثبيت الصامت وإعادة التثبيت والإزالة؛ وتحقّق من SHA-256 وبقاء OfficeData وLicense. لم يُختبر بعد تشغيل التطبيق واستخدامه في جلسة مستخدم مكتب، ولا تهيئة مخزن الأسرار/DPAPI والنسخ الاحتياطي على جهاز مستقل. كان بناء CI غير إصداري دون توقيع Authenticode فعلي.",
          "اختبار قبول على جهاز Windows نظيف: تشغيل التطبيق كمستخدم عادي، وإكمال إعداد المكتب والترخيص، والتحقق من مخزن الأسرار/DPAPI والنسخ الاحتياطي والاستعادة، ثم التحقق من توقيع Authenticode لإصدار حقيقي."),
        e("network", "أي خدمة شبكية أو سحابية", STATUS_NOT_SUPPORTED,
          "لا يوجد خادم ولا مزامنة ولا إرسال: كل شيء داخل مجلد بيانات المكتب.",
          "نقل النسخ الاحتياطية بناقل يختاره المكتب."),
        e("word-pagination", "عرض ترقيم الصفحات الديناميكي في Microsoft Word", STATUS_UNVERIFIED,
          "حقول PAGE/NUMPAGES/IF تُبنى وتُختبر بنيويًا في OOXML، لكن عرضها الفعلي داخل Microsoft Word لم يُتحقق منه بعد باختبار قبول على Windows (صفحات 1 و2 و3 و5 و15+).",
          "اختبار قبول يدوي في Word على جهاز Windows قبل الاعتماد الرسمي للترقيم."),
        e("working-copy-disk", "تشفير ملفات نسخة العمل على القرص", STATUS_PARTIAL,
          "نسخة العمل DOCX عادي غير مشفر في Documents/Matn/نسخ العمل ليُفتح ويُحرَّر في Word؛ الخزنة المشفرة لا تغطيه.",
          "تفعيل تشفير القرص كاملًا (BitLocker) على جهاز المكتب."),
        e("file-size", "حدود حجم الملفات في مسارات الملفات", STATUS_PARTIAL,
          "المسار المدعوم يقرأ/يكتب الملفات بالمسار في Python بحد 64 MiB؛ معاملات base64 القديمة عبر JSON محدودة بـ16 MiB للطلب كله وبقيت للاختبارات فقط.",
          "لا شيء للمكتب؛ تُرفع ملفات أكبر من 64 MiB يدويًا خارج البرنامج."),
    ]
}

/// Counts per status, in `STATUS_LABELS` order.
pub fn limits_counts() -> Vec<(&'static str, usize)> {
    let rows = limits_catalogue();
    STATUS_LABELS
        .iter()
        .map(|(status, _)| (*status, rows.iter().filter(|r| r.status == *status).count()))
        .collect()
}

/// Generated `docs/limits.md` body — same format as `limits.as_markdown()`.
pub fn limits_as_markdown() -> String {
    let rows = limits_catalogue();
    let mut lines: Vec<String> = vec![
        "# حدود النظام المعلنة".into(),
        String::new(),
        format!(
            "إصدار الوثيقة: **{DOC_VERSION}** · البنود: **{}**",
            rows.len()
        ),
        String::new(),
        "هذا الملف **مُولَّد** من `core/ce/limits.py` ويُختبر تطابقه؛ لا تُحرّره يدويًا.".into(),
        String::new(),
        "| البند | الحالة | ما تفعله النسخة اليوم | ما يبقى على المكتب |".into(),
        "|---|---|---|---|".into(),
    ];
    for row in &rows {
        lines.push(format!(
            "| {} | **{}** | {} | {} |",
            row.title,
            status_label(row.status),
            row.today,
            row.remains
        ));
    }
    lines.push(String::new());
    lines.push("## الخلاصة".into());
    lines.push(String::new());
    for (status, count) in limits_counts() {
        lines.push(format!("- {}: **{count}**", status_label(status)));
    }
    lines.push(String::new());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_shape() {
        let rows = limits_catalogue();
        assert_eq!(rows.len(), 15);
        assert_eq!(rows[0].key, "ocr");
        assert_eq!(rows[10].key, "windows");
        let counts = limits_counts();
        let total: usize = counts.iter().map(|(_, c)| *c).sum();
        assert_eq!(total, 15);
        let md = limits_as_markdown();
        assert!(md.starts_with("# حدود النظام المعلنة"));
        assert!(md.contains("**15**"));
        assert!(md.contains("قراءة الوثائق الممسوحة (OCR)"));
        assert!(md.ends_with("\n"));
    }
}
