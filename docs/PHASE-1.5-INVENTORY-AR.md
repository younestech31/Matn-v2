# المرحلة 1.5 — جرد التنفيذات المتبقية وحالة النقل إلى Rust

> وثيقة عمل داخلية (2026-12-25). المرجع السلوكي: `younestech31/Matn`
> عند `f9719cb` (محرك بايثون `contract-engine/core/ce`).
> قاعدة القرار: **Rust فقط في الإنتاج** (ADR-001) — بايثون مرجع
> للسلوك والاختبارات الذهبية فقط، لا يُحمل إلى المنتج.

## 1) ما نُقل إلى Rust حتى الآن (مختبَر بقيم ذهبية من الأصل)

| مصدر بايثون | هدف Rust | الحالة |
|---|---|---|
| `letters.py` (تفقيط، تواريخ، مساحات، أرقام) | `matn-arabic::{numbers,dates,pagination}` | منقول (المرحلة 0) |
| `arabic_linguist.py` (أدوار: إعراب/مطابقة/تفقيط) | `matn-arabic::linguist` | منقول |
| `lifecycle.py` (11 حالة + بوابات) | `matn-domain::lifecycle` | منقول (المرحلة 0) |
| `numbering.py` (أنماط، مكرر، رفض التكرار) | `matn-domain::numbering` | منقول (المرحلة 0) |
| `approval.py` (إثبات/بصمة) | `matn-domain::attestation` | منقول وموسّع (بناء/تحقق كاملين) |
| `tokens.py` (`${} {} []` + مرشحات تفقيط) | `matn-tokens` | منقول (المرحلة 0) |
| `authoring.py` (بنود `#`، متغيرات `[…]` fill-once، تحذيرات) | `matn-authoring` | منقول |
| `editor_ops.py` (CRUD بنود، إعادة تسمية متغير، قواعد، فرق مهيكل) | `matn-authoring::editor_ops` | منقول (نصّ `unified` مؤجّل: تبقى الخانات المهيكلة) |
| `validation.py` (بوابات صارمة REQ-VAL) | `matn-validation` | منقول (بوابة ما بعد التصيير تعمل على `RenderedScan` مستخرج من طبقة الوثائق) |
| `services/common.py::_check_typed_value` + `VARIABLE_REASON_AR` | `matn-validation::check_typed_value` | منقول |
| `draft_service.validate_variables` | `matn-validation::validate_variables` | منقول |
| `docx_engine.RenderReport` | `matn-validation::RenderReport` | منقول (الاستخراج من DOCX يبقى مع طبقة WordCraft في المرحلة 2) |
| `persons.py` (وسوم أشخاص/شركات/مركبات، فقرات أطراف) | `matn-persons` | منقول |
| `arabic_linguist.py` (مراجع حتمي: مسافات/ترقيم/تكرار/مطابقة جماعية) | `matn-authoring::linguist_review` | منقول |
| `draft_service.draft_readiness` (نواة القرار) | `matn-validation::draft_readiness_core` | منقول (المدخلات: أخطاء متغيرات + حالة نسخة العمل + قابلية الاعتماد) |
| `library.py` (سجل 26 نوعًا + تحقق القوالب الـ17) | `matn-templates` | منقول؛ القوالب الـ17 ومانيفستها محمولة بايتًا ببايت في `assets/templates/` |
| `receipt.py` (وصل تسليم DOCX حتمي) | `matn-receipt` | منقول (ZIP مخزّن بدل مضغوط؛ نفس XML والحتمية) |
| `modele_manager.py` (نواة صافية: تلخيص/قائمة/تحقق نموذج) | `matn-authoring::modele` | منقول (التنقيذ DB لاحقًا) |
| `party_registry.py` (تطبيع أعضاء/ممثّل + ملخّص طرف) | `matn-persons::party` | منقول |
| `approval_service._readiness_checks` + `approval_queue` + `draft_service.working_copy_status` (أنوية قرار) | `matn-validation` (`readiness_checks_core`/`approval_queue_core`/`working_copy_status_core`) | منقول |
| `recipes.py` (وصفات إنتاج الوثائق الـ26) | `matn-templates::recipes` | منقول (الجدول مولّد آليًا من الأصل) |
| `export.py` (أسماء خزنة + `StoredFile` + نصوص فقرات) | `matn-domain::vault_names` | منقول (الخزنة نفسها وPDF الاحتياطي مع التخزين/المرحلة 2) |
| `db.py` + `repos.py` (كل المستودعات) + `crypto.PII_COLUMNS` | `matn-storage` | **تنفيذ rusqlite v1**: مشغّل ترحيلات + تدقيق بسلسلة وقواعد قفل + رأس ترقيم + كل مستودعات `repos.py` + تصنيف تشفير (غير مجمّع بعد — بيئة Rust) |
| `crypto.py` (ختم CE1 + حلقة مفاتيح PBKDF2 + حاويات CEB1) | `matn-storage::crypto` | منقول بتوافق بايتي (ذهبيات Python: ختم/pbkdf2/0x02/حاوية v2) |
| `numbering_service.index_acte` + `verify_numbering_chain` | `matn-services::numbering` | منقول (بوابة IndexReady + ختم سلسلة عامة + سياسة تكرار + مرآة حالة) |
| `today.py` (لوحة اليوم بأولوية الدورة) | `matn-today` | منقول (المدخلات بيانات صافية بدل استعلامات محرك) |
| `limits.py` (15 حدًّا معلنًا) | `matn-domain::limits` | منقول |
| سلسلتا الترقيم والتدقيق (hash-chain) + بصمة المسوّدة + SHA-256 | `matn-domain::{chain,fingerprint,sha256}` | منقول (SHA-256 خالص std) |
| تواريخ الإمضاء (تنظيف/حلّ القاعدة) | `matn-domain::signing` | منقول |
| `db.py` + migrations 0001–0008 | `matn-storage` (DDL + تصميم) | DDL منقول؛ المشغّل `rusqlite` في خطوة لاحقة بتوفر Toolchain |

**قاعدة التحقق الحالية:** كل دالة منقولة مصحوبة باختبارات وحدة مثبتة
بقيم ذهبية مولّدة من الأصل البايثوني نفسه (50 سلسلة تفقيط/تواريخ،
13 رسالة دورة حياة، بصمات SHA، سلاسل، قطاعات تحرير…). **لم تُترجم
بعد بـrustc** لأن بيئة التطوير الحالية بلا Rust toolchain
(انظر §4)؛ أول خطوة في بيئة قادرة: `cargo test` للمساحة كاملة.

## 2) ما لم يُنقل بعد — مرتبًا بالأولوية الهندسية

### أ) خدمات تنسيق (Engine mixins) — تُنقل مع التخزين ونواة الوثائق
هذه ليست منطقًا صافيًا؛ تستدعي المستودعات وملفات القبو. تُنقل في
المرحلة 2 فوق `matn-storage` + نواة WordCraft، بنفس تسلسل العمليات:

| خدمة | الحجم | ملاحظة النقل |
|---|---|---|
| `draft_service.py` | 1127 سطرًا | البصمة والجاهزية والتحقق نُقلت؛ يبقى التنسيق (حفظ/لقطات/استعادة/نسخة عمل) |
| `approval_service.py` | 697 | الاعتماد+التجميد+`template_sha`؛ المنطق الصافي (تواريخ إمضاء) نُقل |
| `depot_service.py` | 678 | إيداع/مرفقات/متابعة |
| `post_acte_service.py` | 553 | تسلسل ما بعد الإصدار (تسليم/أرشيف/شهر) |
| `security_service.py` | 745 | مستخدمون/أدوار/جلسات — يُعاد تصميمها على نموذج Rust (بدون بايثون) |
| `numbering_service.py` | 203 | الفهرسة وختم السلسلة؛ الصافي (`chain`) نُقل |
| `export_service.py` | 285 | تصدير موحّد DOCX/PDF فوق نواة WordCraft |
| `office_template_service.py` | 291 | قوالب المكتب + تثبيت `template_sha` |
| `rendering_service.py` | 272 | خط أنابيب التصيير + `RenderReport` (البنية منقولة) |
| `backup_service.py` | 360 | نسخ `.ceb` مشفرة مقابل ZIP عادي |
| `repos.py` | — | مستودعات SQLite؛ تُنقل فوق `rusqlite` |
| `crypto.py` | — | AES-256-GCM لملفات القبو والأعمدة المصنفة (`aes-gcm`) |

### ب) إضافات/هامشية تُرحَّل أو تُلغى بقرار صريح
- `licensing.py` (735): قرار ترخيص لاحق؛ لا يُنقل آليًا.
- `ai.py`, `recipes.py`, `receipt*.py`, `library.py`, `export.py`
  (القديم): تُراجَع حالةً حالة في المرحلة 2؛ الأصل المرجعي لها هو
  `export_service` + نواة WordCraft لا هذه الملفات.
- `modele_manager.py`: يندمج في «إدارة القوالب» (وحدة منتج) فوق
  `matn-authoring` + `matn-tokens`.
- `party_registry.py` (311): منطق سجل الأشخاص التشغيلي — الوسوم
  نُقلت (`matn-persons`)؛ تبقى عمليات CRUD مع `matn-storage`.
- `docx_import.py` / `docx_package.py` / `docx_pagination.py`:
  وظائفها (استيراد/تجميع/ترقيم) تتولاها نواة WordCraft المُبقاة؛
  بوابات التحقق منها نُقلت منطقيًا في `matn-validation`.
- `working_copies.py`, `system_secrets.py`, `security.py`:
  تُعاد كتابتها هجائيًا في Rust مع التخزين (لا نقل حرفيًا).

### ج) واجهة Bridge القديمة (`server.js` + `ce_methods.json`، 115 طريقة)
تُلغى بالكامل (ADR-001): لا QWebChannel ولا HTTP محلي. تُستبدل
باستدعاءات Rust مباشرة من واجهة egui إلى المحرك داخل نفس العملية.

## 3) بنية الناتج (طبقات)

```
apps/matn-desktop (egui/eframe/wgpu)      ← المرحلة 2: شريط مَتْن جديد من الصفر
apps/matn (CLI أدوات/فحص)               ← موجود (مرحلة 0)
crates/matn-domain    ← دورة حياة، ترقيم، إثبات، سلاسل، بصمة، حدود معلنة، SHA-256
crates/matn-authoring ← بنود/متغيرات/عمليات تحرير/قواعد
crates/matn-validation← بوابات REQ-VAL + تحقق أنواع المتغيرات
crates/matn-persons   ← سجل أشخاص → وسوم وفقرات أطراف
crates/matn-today     ← لوحة اليوم
crates/matn-tokens    ← رموز القوالب ومرشحات التفقيط
crates/matn-arabic    ← التفقيط والتواريخ والترقيم واللغويات
crates/matn-workspace ← أساسيات مساحة العمل (مرحلة 0)
crates/matn-storage   ← SQLite (DDL منقول؛ rusqlite لاحقًا)
crates/matn-templates ← سجل القوالب الرسمية (26 نوعًا/17 قالبًا محمولًا)
crates/matn-receipt   ← وصل تسليم DOCX حتمي
vendor/wordcraft      ← نواة الوثائق (مورّدة عند 18b29644…؛ craft-libs بالسكربت)
```

## 4) القيود الحالية والخطوات التالية بالترتيب

1. **بيئة Rust:** لا `rustc/cargo` في بيئة التطوير الحالية وشبكتها
   مغلقة عن rustup/crates.io. في بيئة Rust ≥ 1.95:
   `cargo test --workspace` ثم إصلاح أي أخطاء ترجمة تظهر
   (خاصة: مراجعة `linguist.rs` و`editor_ops.rs` أول مرة).
2. **توريد WordCraft — تم (2026-12-25):** `vendor/wordcraft` عند
   `18b29644…` (40MB، انظر `vendor/wordcraft/VENDOR.md` للاستثناءات).
   `vendor/craft-libs`: الإغلاق أُعيد حسابه عند المراجعة المثبّتة
   `c09cc994…` — **252 حزمة / 124.7MiB خامًا / 96.9MiB مجردًا** (تبعيات
   عادية فقط، بلا dev) — والإجراء الكامل مكتوب في
   `scripts/vendor-craft-libs.sh` (يشمل فوركات `[patch]`؛ فورك egui
   يبقى git لمرحلة لاحقة). خطوة البناء الأول للأصل دون تعديل تبقى
   لأول بيئة Rust.
3. ✅ **`matn-storage` التنفيذي:** `rusqlite` (bundled) + مشغّل
   ترحيلات + مستودعات مطابقة `repos.py` كاملة (مسوّدات بإصدارات،
   إيداعات ووثائقها، أفعال بسلسلة ترقيم، أشخاص/مركبات، اعتمادات،
   ملفات مولّدة، نسخة عمل، مكتب/إعدادات) + تصنيف `PII_COLUMNS`.
   تشفير AES-256-GCM منقول (`matn-storage::crypto`: `CE1`/`CEB1`،
   PBKDF2-HMAC-SHA256، حلقة مفاتيح بالإعدادات، فكّ 0x02 الاحتياطي)
   بذهبيات توافق بايثون مقاسَة.
4. **خدمات التنسيق** (`matn-services`) بالترتيب: ✅ ترقيم/فهرسة
   (`index_acte` بسلسلة عامة + تحقق كامل) ← اعتماد ← مسوّدة ←
   تصدير ← ما بعد الإصدار ← أمان/نسخ احتياطي.
5. **المرحلة 2:** هيكل egui + إنقاذ غراء اللوحة (caret/selection/
   clipboard/IME/RTL) من `ui-egui` + شريط مَتْن جديد كليًا.

## 5) بوابات قبول مَتْن الخاصة (لا اعتماد على تقييم WordCraft الذاتي)

قبل أي استعمال رسمي، يجب اجتياز تصعيدات مَتْن الخاصة بعقود حقيقية:
تفقيط مبالغ ومساحات بأحجام دفترية، دورة حياة كاملة
(إيداع→اعتماد→فهرسة→تصدير→شهر→تسليم→أرشفة) على ملفات اختبار،
بوابات التحقق تمنع أي `${…}` أو `[…]` متبقٍّ في DOCX الناتج،
وسلسلتا الترقيم/التدقيق تتحققان من أول سجل إلى آخره، وبصمة
المسوّدة تتغير مع أي تعديل وتنعدم معه استقرارُ الاعتماد.
