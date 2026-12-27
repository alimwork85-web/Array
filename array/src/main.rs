#![windows_subsystem = "windows"]

mod grouping;
mod i18n;
mod icons;
mod naming;
mod normalizer;
mod organizer;
mod rtl;
mod safety;
mod scene;
#[cfg(test)]
mod shadow;
mod storage;
mod theme;
mod video;

use chrono::{DateTime, Local};
use eframe::egui::{self, RichText};

use i18n::{ar, count, tr, Noun};
use icons::Icon;
use organizer::{Journal, Options, OrganizerEngine, Plan, RunResult, Summary};
use naming::NamingGroup;
use safety::SafetyChecker;
use rfd::FileDialog;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use storage::{Storage, UndoLog};
use theme::{pal, t, Kind, Speak};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> eframe::Result<()> {
    let icon = load_app_icon();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Array")
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([900.0, 620.0])
            .with_drag_and_drop(true)
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };

    eframe::run_native(
        "Array",
        options,
        Box::new(|cc| {
            theme::install_fonts(&cc.egui_ctx);
            Ok(Box::new(ArrayApp::new(&cc.egui_ctx, Storage::default_location())))
        }),
    )
}

/// أيقونة النافذة وشريط المهام من نفس ملف assets/app.ico المضمّن في ملف EXE
fn load_app_icon() -> egui::IconData {
    match image::load_from_memory_with_format(include_bytes!("../assets/app.ico"), image::ImageFormat::Ico) {
        Ok(img) => {
            let rgba = img.into_rgba8();
            let (width, height) = rgba.dimensions();
            egui::IconData { rgba: rgba.into_raw(), width, height }
        }
        Err(_) => egui::IconData::default(),
    }
}

/// شعار التطبيق داخل الواجهة (نفس الأيقونة بحجم 256)
fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(include_bytes!("../assets/app-256.png")).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture("logo", color, egui::TextureOptions::LINEAR))
}

/// عمل جارٍ في الخلفية حتى لا تتجمد النافذة مع المجلدات الكبيرة
enum Job {
    Planning(Receiver<Result<Plan, String>>),
    /// تنظيم أو تراجع، مع عدّاد الملفات المنجزة لشريط التقدم
    Moving {
        restoring: bool,
        rx: Receiver<Result<String, String>>,
        progress: Arc<AtomicUsize>,
        total: usize,
        folder: PathBuf,
        /// بداية المشهد، ومفاتيح الفئات التي تظهر مجلداتها فيه
        started: Instant,
        scene: Vec<&'static str>,
    },
    /// نقل مكررات المراجعة إلى السلة: الفحص والنقل في الخلفية
    Trashing(Receiver<Result<String, String>>),
}

fn spawn_job<T: Send + 'static>(ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    rx
}

/// سجل التراجع جاهزًا للتنفيذ: لو نُقل مجلد التنظيم بعد الترتيب تُبنى مساراته إلى مكانه الحالي
fn undo_log_for(storage: &Storage, folder: Option<&Path>) -> Result<Option<UndoLog>, String> {
    let Some(log) = storage.load_undo()? else {
        return Ok(None);
    };
    // يُستعمل المكان المختار فقط إذا كان يحمل بيان المجلد نفسه، فلا تُخمَّن المسارات
    let moved_to = folder.filter(|p| !log.source.exists() && Journal::load(p).is_some_and(|j| j.source == log.source));
    Ok(Some(match moved_to {
        Some(current) => log.rebased(current),
        None => log,
    }))
}

/// (سجلات التراجع، عدد ما يمكن إرجاعه، مجلد التراجع): سجل AppData أولًا ثم بيان المجلد المختار
fn undo_state(storage: &Storage, selected: Option<&Path>) -> Result<(usize, usize, Option<PathBuf>), String> {
    if let Some(log) = undo_log_for(storage, selected)? {
        let movable = log.moves.iter().filter(|m| m.to.exists()).count();
        return Ok((log.moves.len(), movable, Some(log.source)));
    }
    let Some((folder, journal)) = selected
        .filter(|p| OrganizerEngine::has_journal(p))
        .and_then(|p| Journal::load(p).map(|j| (p, j)))
    else {
        return Ok((0, 0, None));
    };
    let movable = journal.restorable(folder);
    Ok((movable, movable, Some(folder.to_path_buf())))
}

/// تراجع: بيان المجلد أولًا (يعمل بلا سجل AppData)، وإن كان تالفًا أو بائتًا فسجل AppData.
fn undo_folder(folder: &Path, storage: &Storage, counter: &AtomicUsize) -> Result<RunResult, String> {
    let has_journal = OrganizerEngine::has_journal(folder);
    if let Some(result) = has_journal.then(|| OrganizerEngine::undo_from_journal(folder, counter)).flatten() {
        // بيان بائت (لا مدخل done فيه) يُنجز صفرًا: لا يُمسح السجل الصحيح، ويُجرَّب بعده
        if !result.done.is_empty() || !result.failed.is_empty() {
            if result.failed.is_empty() {
                storage.clear_undo()?;
            }
            return Ok(result);
        }
    }
    let Some(log) = undo_log_for(storage, Some(folder))? else {
        return Err(if has_journal {
            tr("The record in this folder is damaged.", "البيان في هذا المجلد تالف.").to_string()
        } else {
            tr("There is nothing to undo.", "لا يوجد ما يمكن التراجع عنه.").to_string()
        });
    };
    let result = OrganizerEngine::undo(&log.moves, &log.source, &log.created_dirs, counter);
    // الملفات التي لم تُرجع تبقى في السجل لإعادة المحاولة
    if result.failed.is_empty() {
        storage.clear_undo()?;
    } else {
        storage.save_undo(&UndoLog { source: log.source.clone(), moves: result.failed.clone(), created_dirs: log.created_dirs.clone() })?;
    }
    Ok(result)
}

/// قراءة نتيجة العمل إن انتهى؛ توقف الخيط بشكل غير متوقع يُعامل كخطأ
fn poll<T>(rx: &Receiver<Result<T, String>>) -> Option<Result<T, String>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Disconnected) => Some(Err(tr("The operation stopped unexpectedly.", "توقفت العملية بشكل غير متوقع.").to_string())),
        Err(TryRecvError::Empty) => None,
    }
}

/// المجلد المختار نفسه في ملخص المعاينة
const THIS_FOLDER: &str = "\u{1}this-folder";

/// خطة جاهزة للعرض. النصوص تُحفظ بترتيبها المنطقي وتُجهّز للرسم عند العرض
/// ما تعرضه شاشة النتيجة: نُقل، أُعيد تسميته، مكررات، وتُرك مع السبب
#[derive(Clone, Copy, Default)]
struct RunStats {
    moved: usize,
    renamed: usize,
    duplicates: usize,
    left: usize,
}

struct Preview {
    plan: Plan,
    /// (اسم المجلد، عدد الملفات، موجود أم جديد، عدد مجلدات الفنانين)
    destinations: Vec<(String, usize, bool, usize)>,
    /// (المكان الحالي، المكان الجديد)
    rows: Vec<(String, String)>,
    /// مجلدات برامج ومشاريع تُركت كما هي، مع السبب
    skipped: Vec<String>,
}

impl Preview {
    fn new(plan: Plan) -> Self {
        let relative = |path: &Path, base: &Path| path.strip_prefix(base).unwrap_or(path).display().to_string();

        // عدد الملفات لكل مجلد وجهة، وعدد مجلدات الفنانين داخل مجلد الموسيقى
        let mut per_folder: BTreeMap<String, usize> = BTreeMap::new();
        let mut artist_folders: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for m in &plan.moves {
            let parts: Vec<String> = m
                .to
                .strip_prefix(&plan.source)
                .unwrap_or(&m.to)
                .components()
                .filter_map(|c| match c {
                    Component::Normal(n) => Some(n.to_string_lossy().to_string()),
                    _ => None,
                })
                .collect();
            // ملف يبقى في المجلد المختار نفسه (يُعاد تسميته فقط)
            let folder = if parts.len() > 1 { parts[0].clone() } else { THIS_FOLDER.to_string() };
            *per_folder.entry(folder.clone()).or_default() += 1;
            if parts.len() > 2 {
                artist_folders.entry(folder).or_default().insert(parts[1].clone());
            }
        }
        let mut destinations: Vec<(String, usize, bool, usize)> = per_folder
            .into_iter()
            .map(|(folder, n)| {
                let existing = folder == THIS_FOLDER || !plan.new_dirs.contains(&plan.source.join(&folder));
                let artists = artist_folders.get(&folder).map_or(0, |s| s.len());
                (folder, n, existing, artists)
            })
            .collect();
        destinations.sort_by(|a, b| b.1.cmp(&a.1));

        let rows = plan
            .moves
            .iter()
            .map(|m| (relative(&m.from, &plan.source), relative(&m.to, &plan.source)))
            .collect();

        let skipped = plan.skipped.iter().map(|(dir, reason)| format!("{}  —  {}", relative(dir, &plan.source), reason)).collect();

        Self { plan, destinations, rows, skipped }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Organize,
    History,
    Settings,
    About,
}

/// نتيجة آخر عملية لعرضها في بطاقة النتيجة
struct Outcome {
    message: String,
    folder: PathBuf,
    ok: bool,
}

struct ArrayApp {
    storage: Storage,
    options: Options,
    logo: Option<egui::TextureHandle>,
    page: Page,
    selected_path: Option<PathBuf>,
    status_message: String,
    job: Option<Job>,
    preview: Option<Preview>,
    outcome: Option<Outcome>,
    /// عدد الملفات التي يمكن إرجاعها (None إذا لا يوجد ما يُتراجع عنه)
    undo_count: Option<usize>,
    /// عدد السجلات في ملف التراجع (لشريط التقدم)
    undo_entries: usize,
    undo_source: Option<PathBuf>,
    confirm_undo: bool,
    show_skipped: bool,
    /// الجدول التفصيلي بدل بطاقات الملخص
    show_all: bool,
    /// إحصاءات آخر تنفيذ (شاشة النتيجة)
    last_stats: Option<RunStats>,
    /// السمة المطبّقة حالياً (None قبل أول إطار)
    dark: Option<bool>,
    /// فحص «مكررات للمراجعة» لزر النقل إلى سلة المحذوفات
    review_scan: Option<organizer::DuplicateScan>,
    /// مجلد الفحص الحالي: فحص مجلد سابق لا يُعرض على نتيجة مجلد آخر
    review_scan_for: Option<PathBuf>,
    /// فحص جارٍ في الخلفية (المجلد، مستقبِل النتيجة)
    review_job: Option<(PathBuf, Receiver<Result<organizer::DuplicateScan, String>>)>,
    /// مجلد العملية التي فُتح تأكيد نقل مكرراتها
    trash_folder: Option<PathBuf>,
    confirm_trash: bool,
    /// متى فُتحت المراجعة (None: فحص جديد لم تُعرض نتيجته بعد). إعادة الفحص لا تغيّره فلا يتكرر دخول البطاقات
    review_since: Option<f64>,
}

fn ready_message() -> String {
    tr("Choose a folder to start.", "اختر مجلداً للبدء.").to_string()
}

impl ArrayApp {
    fn new(ctx: &egui::Context, storage: Storage) -> Self {
        let loaded = storage.load_settings();
        let options = loaded.as_ref().map(|o| o.clone()).unwrap_or_default();
        i18n::set_arabic(options.language != "en");
        let status_message = match loaded {
            Ok(_) => ready_message(),
            Err(err) => format!("⚠ {}", err),
        };
        let mut app = Self {
            storage,
            options,
            logo: load_logo(ctx),
            page: Page::Organize,
            selected_path: None,
            status_message,
            job: None,
            preview: None,
            outcome: None,
            undo_count: None,
            undo_entries: 0,
            undo_source: None,
            confirm_undo: false,
            show_skipped: false,
            show_all: false,
            last_stats: None,
            dark: None,
            review_scan: None,
            review_scan_for: None,
            review_job: None,
            trash_folder: None,
            confirm_trash: false,
            review_since: None,
        };
        app.refresh_undo();
        app
    }

    fn refresh_undo(&mut self) {
        // بعد تنظيم توقف في المنتصف يحتوي السجل ملفات لم تُنقل، فلا تُحسب
        match undo_state(&self.storage, self.selected_path.as_deref()) {
            Ok((entries, movable, source)) => {
                self.undo_entries = entries;
                self.undo_count = Some(movable).filter(|&n| n > 0);
                self.undo_source = source;
            }
            Err(err) => {
                self.status_message = format!("⚠ {}", err);
                self.undo_entries = 0;
                self.undo_count = None;
                self.undo_source = None;
            }
        }
    }

    fn busy(&self) -> bool {
        self.job.is_some() || self.preview.is_some() || self.confirm_undo
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        match job {
            Job::Planning(rx) => match poll(rx) {
                None => return,
                // إن أُوقفت كل الفئات تبقى المراجعة معروضة، ففيها المفاتيح التي تعيدها
                Some(Ok(plan)) if plan.moves.is_empty() && plan.left.is_empty() && self.preview.is_none() => {
                    let mut message = if plan.kept_in_folders > 0 {
                        if ar() {
                            format!("لا شيء للترتيب: الملفات المتفرقة في مكانها، و{} في مجلداتك تبقى كما هي.", count(plan.kept_in_folders, Noun::File))
                        } else {
                            format!(
                                "Nothing to organize: the loose files are already in place and {} in your existing folders are left as they are.",
                                count(plan.kept_in_folders, Noun::File)
                            )
                        }
                    } else if plan.in_place > 0 {
                        if ar() {
                            format!("هذا المجلد مرتّب أصلاً ({} في مكانها الصحيح).", count(plan.in_place, Noun::File))
                        } else {
                            format!("This folder is already organized ({} in the right place).", count(plan.in_place, Noun::File))
                        }
                    } else {
                        tr("No files to organize in this folder.", "لا توجد ملفات للترتيب في هذا المجلد.").to_string()
                    };
                    if !plan.skipped.is_empty() {
                        message.push_str(&if ar() {
                            format!(" وتُرك {} دون لمس.", count(plan.skipped.len(), Noun::ProtectedFolder))
                        } else {
                            format!(" {} left untouched.", count(plan.skipped.len(), Noun::ProtectedFolder))
                        });
                    }
                    self.status_message = message.clone();
                    self.outcome = Some(Outcome { message, folder: plan.source.clone(), ok: true });
                }
                Some(Ok(plan)) => {
                    self.status_message = tr("Review where each file will go, then confirm.", "راجع إلى أين سيذهب كل ملف، ثم أكّد.").to_string();
                    self.show_skipped = false;
                    self.show_all = false;
                    self.preview = Some(Preview::new(plan));
                }
                Some(Err(err)) => {
                    self.preview = None;
                    self.status_message = format!("❌ {}", err);
                    let folder = self.selected_path.clone().unwrap_or_default();
                    self.outcome = Some(Outcome { message: err, folder, ok: false });
                }
            },
            Job::Trashing(rx) => match poll(rx) {
                None => return,
                Some(Ok(msg)) => {
                    self.status_message = msg;
                    // المكررات تغيّرت: الفحص السابق لم يبق صحيحًا
                    self.review_scan = None;
                    self.review_scan_for = None;
                }
                Some(Err(err)) => self.status_message = format!("❌ {}", err),
            },
            Job::Moving { rx, folder, .. } => {
                let folder = folder.clone();
                match poll(rx) {
                    None => return,
                    Some(Ok(msg)) => {
                        self.status_message = msg.lines().next().unwrap_or_default().to_string();
                        self.outcome = Some(Outcome { message: msg, folder, ok: true });
                    }
                    Some(Err(err)) => {
                        self.status_message = format!("❌ {}", err);
                        self.outcome = Some(Outcome { message: err, folder, ok: false });
                    }
                }
            }
        }
        self.job = None;
        self.refresh_undo();
    }

    /// فحص «مكررات للمراجعة» في الخلفية: على خيط الواجهة يجمّد النافذة (~0.2s لكل 600 ملف)
    fn request_review_scan(&mut self, ctx: &egui::Context, folder: &Path) {
        // جارٍ لهذا المجلد أو منجز له: لا فحص جديد في كل إطار
        if self.review_job.as_ref().is_some_and(|(f, _)| f == folder) {
            return;
        }
        if self.review_scan_for.as_deref() == Some(folder) && self.review_scan.is_some() {
            return;
        }
        let scan_dir = folder.to_path_buf();
        let rx = spawn_job(ctx, move || Ok(OrganizerEngine::scan_review(&scan_dir)));
        self.review_job = Some((folder.to_path_buf(), rx));
    }

    fn poll_review_scan(&mut self) {
        let Some((folder, rx)) = &self.review_job else { return };
        let Some(result) = poll(rx) else { return };
        let folder = folder.clone();
        self.review_job = None;
        match result {
            Ok(scan) => {
                self.review_scan = Some(scan);
                self.review_scan_for = Some(folder);
            }
            Err(err) => {
                self.review_scan = None;
                self.review_scan_for = Some(folder);
                self.status_message = format!("⚠ {}", err);
            }
        }
    }

    /// الفحص الجاهز لهذا المجلد فقط
    fn review_scan_of(&self, folder: &Path) -> Option<&organizer::DuplicateScan> {
        if self.review_scan_for.as_deref() != Some(folder) {
            return None;
        }
        self.review_scan.as_ref()
    }

    /// قراءة الإعدادات من جديد لأن المستخدم قد يكون عدّلها في Notepad
    fn reload_settings(&mut self) {
        match self.storage.load_settings() {
            Ok(options) => self.options = options,
            Err(err) => self.status_message = format!("⚠ {}", err),
        }
    }

    fn select_folder(&mut self, path: PathBuf) {
        self.selected_path = Some(path);
        // مجلد فيه بيان تنظيم سابق: زر التراجع متاح حتى لو حُذف سجل AppData
        self.refresh_undo();
        self.outcome = None;
        self.status_message = tr("Ready. Press Preview to see where each file will go.", "جاهز. اضغط معاينة لترى أين سيذهب كل ملف.").to_string();
    }

    fn start_planning(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.reload_settings();
        self.outcome = None;
        let options = self.options.clone();
        self.job = Some(Job::Planning(spawn_job(ctx, move || {
            OrganizerEngine::plan_with(&path, &options)
        })));
        self.status_message = format!("⏳ {}", tr("Scanning files…", "جارٍ فحص الملفات…"));
    }

    fn start_organizing(&mut self, ctx: &egui::Context, plan: Plan) {
        // الإحصاءات من الخطة نفسها قبل نقل أي ملف
        let mut stats = RunStats { duplicates: plan.duplicates, left: plan.left.len(), ..RunStats::default() };
        for m in &plan.moves {
            // الملف قد يُنقل ويُعاد تسميته في العملية نفسها، فيُحسب في الاثنين
            if m.from.parent() != m.to.parent() {
                stats.moved += 1;
            }
            if m.from.file_name() != m.to.file_name() {
                stats.renamed += 1;
            }
        }
        self.last_stats = Some(stats);
        let scene = scene_folders(&plan);
        let progress = Arc::new(AtomicUsize::new(0));
        let total = plan.moves.len();
        let folder = plan.source.clone();
        let storage = self.storage.clone();
        let counter = progress.clone();
        let rx = spawn_job(ctx, move || {
            // السجل يُحفظ قبل نقل أي ملف؛ إن تعذّر حفظه لا يُنقل شيء
            storage
                .save_undo(&UndoLog { source: plan.source.clone(), moves: plan.moves.clone(), created_dirs: plan.new_dirs.clone() })
                .map_err(|e| format!("{} {}", e, tr("Nothing was moved.", "لم يُنقل أي ملف.")))?;
            let result = OrganizerEngine::execute(&plan, &counter);
            // السجل يحتفظ فقط بما نُقل فعلاً
            let saved = if result.done.is_empty() {
                storage.clear_undo()
            } else {
                storage.save_undo(&UndoLog { source: plan.source.clone(), moves: result.done.clone(), created_dirs: plan.new_dirs.clone() })
            };

            let done = count(result.done.len(), Noun::File);
            let mut msg = if ar() {
                format!("✔ رُتّب {} في {}", done, folder_name(&plan.source))
            } else {
                format!("✔ Organized {} in {}", done, folder_name(&plan.source))
            };
            if !result.failed.is_empty() {
                let failed = count(result.failed.len(), Noun::File);
                msg.push_str(&if ar() {
                    format!("\n⚠ تعذّر نقل {} (مفتوح في برنامج آخر، أو بلا صلاحية، أو ظهر ملف بنفس الاسم) فبقي في مكانه.", failed)
                } else {
                    format!("\n⚠ {} could not be moved (in use, access denied, or a file with the same name appeared) and were left in place.", failed)
                });
            }
            if let Some(warning) = &result.warning {
                msg.push_str(&if ar() {
                    format!("\n⚠ رُتّبت الملفات لكن تعذّر كتابة بيانها داخل المجلد ({}). التراجع متاح من سجل البرنامج.", warning)
                } else {
                    format!("\n⚠ Files were organized, but their record inside the folder could not be written ({}). Undo is still available from the app's log.", warning)
                });
            }
            if let Err(e) = saved {
                msg.push_str(&format!("\n⚠ {}", e));
            }
            Ok(msg)
        });
        self.job = Some(Job::Moving { restoring: false, rx, progress, total, folder, started: Instant::now(), scene });
        self.status_message = format!("⏳ {}", tr("Organizing… please wait", "جارٍ الترتيب… لحظات"));
    }

    fn start_undo(&mut self, ctx: &egui::Context) {
        let progress = Arc::new(AtomicUsize::new(0));
        let total = self.undo_entries;
        let folder = self.undo_source.clone().unwrap_or_default();
        let job_folder = folder.clone();
        let storage = self.storage.clone();
        let counter = progress.clone();
        let rx = spawn_job(ctx, move || {
            let result = undo_folder(&folder, &storage, &counter)?;

            let done = count(result.done.len(), Noun::File);
            let mut msg = if ar() {
                format!("↩ أُعيد {} إلى أماكنها الأصلية في {}", done, folder_name(&folder))
            } else {
                format!("↩ Restored {} to their original places in {}", done, folder_name(&folder))
            };
            if !result.failed.is_empty() {
                let failed = count(result.failed.len(), Noun::File);
                msg.push_str(&if ar() {
                    format!("\n⚠ تعذّرت إعادة {} (نُقل أو أُعيدت تسميته أو مفتوح أو يوجد ملف جديد بنفس الاسم). اضغط تراجع مرة أخرى لإعادة المحاولة.", failed)
                } else {
                    format!("\n⚠ {} could not be restored (moved, renamed, in use, or a new file has the same name). Press Undo again to retry them.", failed)
                });
            }
            if let Some(warning) = &result.warning {
                msg.push_str(&if ar() {
                    format!("\n⚠ أُعيدت الملفات لكن تعذّر تحديث بيان المجلد ({}).", warning)
                } else {
                    format!("\n⚠ Files were restored, but the folder's record could not be updated ({}).", warning)
                });
            }
            Ok(msg)
        });
        self.last_stats = None;
        // التراجع يغيّر الملفات: خطة المعاينة المفتوحة لم تعد صحيحة
        self.preview = None;
        self.job = Some(Job::Moving { restoring: true, rx, progress, total, folder: job_folder, started: Instant::now(), scene: SCENE_FOLDERS.to_vec() });
        self.page = Page::Organize;
        self.status_message = format!("⏳ {}", tr("Restoring files… please wait", "جارٍ إعادة الملفات… لحظات"));
    }

    fn set_option(&mut self, change: impl Fn(&mut Options)) {
        // قراءة الملف ثم تعديل هذا الخيار فقط، حتى لا تضيع تعديلات المستخدم على الكلمات
        match self.storage.load_settings() {
            Ok(mut options) => {
                change(&mut options);
                if let Err(err) = self.storage.save_settings(&options) {
                    self.status_message = format!("⚠ {}", err);
                }
                self.options = options;
            }
            Err(err) => {
                change(&mut self.options);
                self.status_message = format!("⚠ {} {}", err, tr("This choice is used for now but not saved.", "يُستخدم هذا الاختيار الآن لكنه لم يُحفظ."));
            }
        }
    }

    fn set_language(&mut self, arabic: bool) {
        let value = if arabic { "ar" } else { "en" }.to_string();
        self.set_option(move |o| o.language = value.clone());
        i18n::set_arabic(arabic);
        // الرسائل السابقة كُتبت باللغة القديمة
        self.status_message = ready_message();
        self.outcome = None;
    }

    fn open_settings_file(&mut self) {
        let path = self.storage.settings_path();
        if !path.exists() {
            if let Err(err) = self.storage.save_settings(&self.options) {
                self.status_message = format!("⚠ {}", err);
                return;
            }
        }
        self.status_message = match std::process::Command::new("notepad").arg(&path).spawn() {
            Ok(_) => tr("Edit the lists in Notepad and save. They are used from the next preview.", "عدّل القوائم في Notepad واحفظ. تُستخدم من المعاينة التالية.").to_string(),
            Err(err) => format!("⚠ {} {}: {}", tr("Could not open", "تعذّر فتح"), path.display(), err),
        };
    }

    fn open_in_explorer(&mut self, path: &Path) {
        if let Err(err) = std::process::Command::new("explorer").arg(path).spawn() {
            self.status_message = format!("⚠ {} {}: {}", tr("Could not open", "تعذّر فتح"), path.display(), err);
        }
    }

    // ---------------- الواجهة ----------------

    fn sidebar(&mut self, ctx: &egui::Context) {
        let p = pal();
        let panel = if ar() { egui::SidePanel::right("nav") } else { egui::SidePanel::left("nav") };
        panel
            .exact_width(228.0)
            .resizable(false)
            // الهوامش داخل إطار ثانٍ: egui يجعل عرض المحتوى نفسه 228 فيتجاوز الإطار حافة النافذة اليمنى
            .frame(egui::Frame::none().fill(p.sidebar))
            .show(ctx, |ui| {
                page_a11y(ui, |ui| egui::Frame::none().inner_margin(egui::Margin::symmetric(14, 22)).show(ui, |ui| self.sidebar_contents(ui)));
            });
    }

    fn sidebar_contents(&mut self, ui: &mut egui::Ui) {
        let p = pal();
        theme::row(ui, |ui| {
            ui.add_space(4.0);
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(logo.id(), [42.0, 42.0])));
            }
            theme::column(ui, |ui| {
                ui.label(theme::strong(t("Array", "نضيد"), 21.0)).speak();
                ui.label(theme::muted(t("File organizer", "منظّم الملفات")).small()).speak();
            });
        });
        ui.add_space(34.0);

        // أثناء العمل على الملفات تبقى صفحة التنظيم ظاهرة؛ المعاينة لا تمنع التنقل
        let busy = self.job.is_some() || self.confirm_undo;
        for (page, icon, en, arabic) in [
            (Page::Organize, Icon::Organize, "Organize", "التنظيم"),
            (Page::History, Icon::History, "History", "السجل"),
            (Page::Settings, Icon::Settings, "Settings", "الإعدادات"),
            (Page::About, Icon::About, "About", "حول"),
        ] {
            if theme::nav_item(ui, icon, tr(en, arabic), self.page == page, !busy || page == Page::Organize).clicked() {
                self.go_to(ui.ctx(), page);
            }
            ui.add_space(2.0);
        }

        ui.with_layout(egui::Layout::bottom_up(if ar() { egui::Align::Max } else { egui::Align::Min }), |ui| {
            ui.label(theme::muted(t(&format!("Version {}", VERSION), &format!("الإصدار {}", VERSION))).small()).speak();
            theme::icon_text(ui, Icon::Lock, theme::muted(t("Works offline on this PC", "يعمل دون إنترنت على جهازك")).small(), p.muted);
        });
    }

    fn go_to(&mut self, ctx: &egui::Context, page: Page) {
        // الإعدادات أو الملفات قد تغيّرت في صفحة أخرى: العودة إلى المعاينة تعيد الفحص فلا تُنفَّذ خطة قديمة
        if page == Page::Organize && self.page != Page::Organize {
            if let Some(preview) = self.preview.take() {
                self.start_planning(ctx, preview.plan.source);
            }
        }
        self.page = page;
    }

    fn page_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.add_space(4.0);
        ui.label(theme::strong(theme::show(title), 28.0)).speak();
        theme::para(ui, subtitle, 15.0, pal().muted, false);
        ui.add_space(16.0);
    }

    fn organize_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.preview.is_some() {
            self.preview_view(ui, ctx);
            return;
        }
        if self.job.is_some() {
            let title = if matches!(self.job, Some(Job::Moving { restoring: true, .. })) { tr("Restoring", "جارٍ الإرجاع") } else { tr("Organizing", "جارٍ الترتيب") };
            Self::page_header(ui, title, tr("Working on it — you can keep using your computer.", "العمل جارٍ — يمكنك متابعة استخدام جهازك."));
            self.progress_view(ui);
            return;
        }

        Self::page_header(
            ui,
            tr("Organize a folder", "رتّب مجلداً"),
            tr(
                "Sort loose photos, music, videos and documents into tidy folders. Nothing moves until you confirm.",
                "يرتّب الصور والموسيقى والفيديو والمستندات المتفرقة في مجلدات مرتبة. لا يتحرك أي ملف قبل موافقتك.",
            ),
        );
        let p = pal();

        let view_height = (ui.available_height() - 60.0).max(120.0);
        theme::page_scroll(ui, "organize_body", view_height, |ui| {
            theme::column(ui, |ui| {
                if let Some(outcome) = self.outcome.take() {
                    if self.outcome_view(ui, &outcome) {
                        self.outcome = Some(outcome);
                    }
                    ui.add_space(14.0);
                }

                // الخطوة 1: المجلد
                theme::card(ui, |ui| {
                    theme::step_title(ui, "1", &t("Choose a folder", "اختر مجلداً"));
                    ui.add_space(10.0);
                    let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
                    egui::Frame::none()
                        .fill(if hovering { p.selected } else { p.inset })
                        .stroke(egui::Stroke::new(if hovering { 2.0_f32 } else { 1.0_f32 }, if hovering { p.accent } else { p.border }))
                        .rounding(theme::RADIUS)
                        .inner_margin(egui::Margin::same(20))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            match self.selected_path.clone() {
                                Some(path) => {
                                    theme::column(ui, |ui| {
                                        theme::row(ui, |ui| {
                                            icons::show(ui, Icon::Folder, 34.0, p.accent);
                                            ui.label(theme::strong(rtl::for_display(&folder_name(&path)), 18.0)).speak();
                                        });
                                        ui.label(theme::muted(rtl::for_display(&path.display().to_string())).small()).speak();
                                        ui.add_space(10.0);
                                        theme::row(ui, |ui| {
                                            if theme::button(ui, Kind::Secondary, Some(Icon::Folder), tr("Change folder", "تغيير المجلد"), true).clicked() {
                                                if let Some(picked) = FileDialog::new().pick_folder() {
                                                    self.select_folder(picked);
                                                }
                                            }
                                            if theme::button(ui, Kind::Ghost, Some(Icon::External), tr("Open in Explorer", "فتح في المستكشف"), true).clicked() {
                                                self.open_in_explorer(&path);
                                            }
                                        });
                                    });
                                }
                                None => {
                                    ui.vertical_centered(|ui| {
                                        icons::show(ui, Icon::Drop, 40.0, if hovering { p.accent } else { p.muted });
                                        ui.add_space(4.0);
                                        let title = if hovering {
                                            t("Release to choose this folder", "أفلِت لاختيار هذا المجلد")
                                        } else {
                                            t("Drop a folder here", "اسحب مجلداً وأفلته هنا")
                                        };
                                        ui.label(theme::strong(title, 17.0)).speak();
                                        ui.label(theme::muted(t("or", "أو"))).speak();
                                        if theme::button(ui, Kind::Secondary, Some(Icon::Folder), tr("Browse…", "استعراض…"), true).clicked() {
                                            if let Some(picked) = FileDialog::new().pick_folder() {
                                                self.select_folder(picked);
                                            }
                                        }
                                    });
                                }
                            }
                        });
                });
                ui.add_space(14.0);

                // الخطوة 2: الخيارات
                theme::card(ui, |ui| {
                    theme::step_title(ui, "2", &t("How to organize", "طريقة الترتيب"));
                    ui.add_space(10.0);
                    self.option_toggles(ui, true);
                });
                ui.add_space(8.0);
            });
        });

        // الخطوة 3: زر المعاينة مثبّت أسفل الصفحة فيبقى ظاهراً دائماً
        ui.add_space(12.0);
        theme::row(ui, |ui| {
            let can_start = self.selected_path.is_some();
            if theme::button(ui, Kind::Primary, Some(Icon::Search), tr("Preview changes", "معاينة التغييرات"), can_start).clicked() {
                if let Some(path) = self.selected_path.clone() {
                    self.review_since = None;
                    self.start_planning(ctx, path);
                }
            }
            ui.add_space(6.0);
            let hint = if can_start {
                t("You will see every change before anything moves.", "سترى كل تغيير قبل أن يتحرك أي ملف.")
            } else {
                t("Choose a folder first.", "اختر مجلداً أولاً.")
            };
            ui.label(theme::muted(hint)).speak();
        });
    }

    /// مفاتيح الخيارات الثلاثة (في صفحة التنظيم بشرح مفصّل، وفي الإعدادات مختصرة)
    fn option_toggles(&mut self, ui: &mut egui::Ui, detailed: bool) {
        let mut keep = self.options.keep_existing_folders;
        let help = if detailed {
            tr(
                "Files already inside subfolders are not moved or renamed. Turn off to empty and rebuild all subfolders.",
                "الملفات الموجودة داخل المجلدات الفرعية لا تُنقل ولا يُعاد تسميتها. أوقفه لتفريغ كل المجلدات الفرعية وإعادة بنائها.",
            )
        } else {
            tr("Only loose files are organized.", "تُرتَّب الملفات المتفرقة فقط.")
        };
        if theme::toggle_row(ui, true, &mut keep, tr("Keep my existing folders as they are", "أبقِ مجلداتي الحالية كما هي"), help) {
            self.set_option(|o| o.keep_existing_folders = keep);
        }
        ui.add_space(8.0);
        let mut by_year = self.options.videos_by_year;
        let help = if detailed {
            tr(
                "The year comes from the name or the video itself. A video with the same name as a photo (Live Photo) stays next to it.",
                "السنة من اسم المقطع أو من بيانات الفيديو نفسه. والفيديو الذي يحمل اسم صورة (صورة حية) يبقى بجانبها.",
            )
        } else {
            tr("Live Photo videos stay next to their photo.", "مقاطع الصور الحية تبقى بجانب صورتها.")
        };
        if theme::toggle_row(ui, true, &mut by_year, tr("Sort loose videos into year folders", "رتّب الفيديو المتفرق في مجلدات السنوات"), help) {
            self.set_option(|o| o.videos_by_year = by_year);
        }
        ui.add_space(8.0);
        let mut rename = self.options.rename_files;
        let help = if detailed {
            tr(
                "Removes codes like [AUD-…] and (1), fixes garbled text, and names files like 4749d951.mp3 from their context.",
                "يحذف الأكواد مثل [AUD-…] و(1)، ويصلح النص المشوّه، ويعطي الملفات مثل 4749d951.mp3 أسماء من سياقها.",
            )
        } else {
            tr("Off: files keep their original names.", "عند إيقافه تبقى الأسماء الأصلية.")
        };
        if theme::toggle_row(ui, true, &mut rename, tr("Clean up file names", "تحسين أسماء الملفات"), help) {
            self.set_option(|o| o.rename_files = rename);
        }
    }

    /// بطاقة نتيجة آخر عملية. ترجع false عند إغلاقها
    fn outcome_view(&mut self, ui: &mut egui::Ui, outcome: &Outcome) -> bool {
        let p = pal();
        let mut keep = true;
        theme::card(ui, |ui| {
            let (icon, color) = if outcome.ok { (Icon::Check, p.success) } else { (Icon::Warning, p.danger) };
            theme::row(ui, |ui| {
                // دائرة خلف الأيقونة بلون النتيجة
                let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 20.0, color.gamma_multiply(0.18));
                let icon_rect = rect.shrink(9.0);
                if outcome.ok {
                    // رسم العلامة تدريجيًا بالقص من أولها إلى آخرها في 350ms عند أول ظهور
                    let id = ui.make_persistent_id(("outcome_check", outcome.message.as_str()));
                    let t = theme::animated_value(ui.ctx(), id, 1.0, 0.35, 0.0);
                    let edge = egui::lerp(icon_rect.left()..=icon_rect.right(), t);
                    let clip = egui::Rect::from_min_max(icon_rect.min, egui::pos2(edge, icon_rect.bottom()));
                    icons::paint(&ui.painter().with_clip_rect(clip), icon_rect, icon, color, 0.0);
                } else {
                    icons::paint(ui.painter(), icon_rect, icon, color, 0.0);
                }
                let first = outcome.message.lines().next().unwrap_or_default();
                // الرمز في بداية السطر يظهر مرة واحدة في الأيقونة
                let first = first.trim_start_matches(['✔', '↩', '⚠', '❌']).trim_start();
                theme::para(ui, first, 16.0, p.text, true);
            });
            if outcome.folder.exists() {
                ui.label(theme::muted(rtl::for_display(&outcome.folder.display().to_string())).small()).speak();
            }
            if let Some(stats) = self.last_stats {
                ui.add_space(8.0);
                theme::row(ui, |ui| {
                    let width = ((ui.available_width() - 3.0 * 30.0 - 2.0 * 10.0) / 3.0).max(90.0);
                    theme::stat(ui, width, Icon::ArrowRight, stats.moved, tr("moved", "نُقل"), p.accent);
                    theme::stat(ui, width, Icon::Edit, stats.renamed, tr("renamed", "أُعيد تسميته"), p.text);
                    theme::stat(ui, width, Icon::Document, stats.duplicates, tr("to the review folder", "إلى المكررات"), p.muted);
                });
                if stats.left > 0 {
                    let note = format!(
                        "{} {}",
                        count(stats.left, Noun::File),
                        tr("stayed: their category is switched off.", "بقيت: فئتها موقوفة.")
                    );
                    ui.label(theme::muted(rtl::for_display(&note))).speak();
                }
            }
            // مكررات «مكررات للمراجعة»: تُعرض للتخلص منها فقط إن كان لكل واحدة توأم خارجها
            if outcome.folder.join(organizer::DUPLICATES_FOLDER).is_dir() {
                // الفحص في الخلفية: تظهر البطاقة فورًا ويأتي زر السلة في إطار لاحق
                self.request_review_scan(ui.ctx(), &outcome.folder);
                if let Some(scan) = self.review_scan_of(&outcome.folder) {
                    if !scan.orphans.is_empty() {
                        ui.add_space(8.0);
                        let note = format!(
                            "{} — {}",
                            count(scan.orphans.len(), Noun::File),
                            tr("no original outside — left untouched", "لا أصل لها — لم تُلمس")
                        );
                        ui.label(theme::muted(rtl::for_display(&note))).speak();
                    }
                    if !scan.movable.is_empty() {
                        ui.add_space(8.0);
                        let label = if ar() {
                            format!("انقل {} من المكررات ({}) إلى سلة المحذوفات", scan.movable.len(), size_label(scan.size))
                        } else {
                            let n = scan.movable.len();
                            format!("Move {n} duplicate{} ({}) to the Recycle Bin", if n == 1 { "" } else { "s" }, size_label(scan.size))
                        };
                        if theme::button(ui, Kind::Secondary, Some(Icon::Document), &label, true).clicked() {
                            // يُعاد الفحص في الخلفية لحظة التنفيذ، لا هنا على خيط الواجهة
                            self.trash_folder = Some(outcome.folder.clone());
                            self.confirm_trash = true;
                        }
                    }
                }
            }
            for line in outcome.message.lines().skip(1) {
                let line = line.trim_start_matches(['✔', '↩', '⚠', '❌']).trim_start();
                theme::row(ui, |ui| {
                    icons::show(ui, Icon::Warning, 16.0, p.amber);
                    theme::para(ui, line, 15.0, p.amber, false);
                });
            }
            ui.add_space(10.0);
            theme::row(ui, |ui| {
                if outcome.folder.exists() && theme::button(ui, Kind::Secondary, Some(Icon::External), tr("Open folder", "فتح المجلد"), true).clicked() {
                    self.open_in_explorer(&outcome.folder.clone());
                }
                if let Some(n) = self.undo_count {
                    let label = format!("{} ({})", tr("Undo", "تراجع"), count(n, Noun::File));
                    if theme::button(ui, Kind::Secondary, Some(Icon::Undo), &label, true).clicked() {
                        self.confirm_undo = true;
                    }
                }
                if theme::button(ui, Kind::Ghost, Some(Icon::Folder), tr("Organize another folder", "رتّب مجلداً آخر"), true).clicked() {
                    self.selected_path = None;
                    keep = false;
                }
                if theme::button(ui, Kind::Ghost, Some(Icon::Close), tr("Close", "إغلاق"), true).clicked() {
                    keep = false;
                }
            });
        });
        keep
    }

    fn progress_view(&self, ui: &mut egui::Ui) {
        let p = pal();
        theme::card(ui, |ui| match &self.job {
            Some(Job::Planning(..)) => {
                theme::row(ui, |ui| {
                    icons::spinner(ui, 22.0, p.accent);
                    ui.label(theme::strong(t("Scanning files…", "جارٍ فحص الملفات…"), 17.0)).speak();
                });
            }
            Some(Job::Trashing(..)) => {
                theme::row(ui, |ui| {
                    icons::spinner(ui, 22.0, p.accent);
                    ui.label(theme::strong(t("Moving duplicates to the Recycle Bin…", "جارٍ نقل المكررات إلى سلة المحذوفات…"), 17.0)).speak();
                });
            }
            Some(Job::Moving { restoring, progress, total, started, scene, .. }) => {
                let done = progress.load(Ordering::Relaxed);
                let fraction = if *total == 0 { 1.0 } else { done as f32 / *total as f32 };
                let label = if *restoring { t("Restoring…", "جارٍ الإرجاع…") } else { t("Organizing…", "جارٍ الترتيب…") };
                theme::row(ui, |ui| {
                    icons::spinner(ui, 22.0, p.accent);
                    ui.label(theme::strong(label, 17.0)).speak();
                });
                ui.add_space(8.0);
                // الشريط ينزلق إلى النسبة، والعدد المكتوب والمقروء هو الحقيقي دائمًا
                let shown = theme::animated_value(ui.ctx(), egui::Id::new(("job_bar", started)), fraction, 0.25, 0.0);
                let bar = ui.add(egui::ProgressBar::new(shown).fill(p.primary));
                let text = format!("{done} / {total}");
                // العدد أبيض فوق الجزء الممتلئ وبلون النص خارجه، فيُقرأ في السمتين
                let edge = bar.rect.left() + (bar.rect.width() * shown).max(bar.rect.height());
                let (full, empty) = bar.rect.split_left_right_at_x(edge);
                for (part, color) in [(full, egui::Color32::WHITE), (empty, p.text)] {
                    let at = bar.rect.left_center() + egui::vec2(10.0, 0.0);
                    ui.painter().with_clip_rect(part.intersect(ui.clip_rect())).text(at, egui::Align2::LEFT_CENTER, &text, egui::FontId::proportional(15.0), color);
                }
                ui.ctx().accesskit_node_builder(bar.id, |b| {
                    b.set_label(text);
                    b.set_numeric_value((fraction as f64 * 100.0).floor());
                });
                ui.add_space(14.0);
                let folders: Vec<(Icon, String)> = scene.iter().map(|key| (category_key_icon(key), category_title(key))).collect();
                scene::show(ui, &folders, started.elapsed().as_secs_f32(), fraction, *restoring);
            }
            None => {}
        });
    }

    fn preview_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(preview) = &self.preview else { return };
        let now = ctx.input(|i| i.time);
        let opened = (now - *self.review_since.get_or_insert(now)) as f32;
        let p = pal();
        let mut decision: Option<bool> = None;
        let mut toggle_skipped = false;
        let plan = &preview.plan;

        Self::page_header(
            ui,
            tr("Review the changes", "راجع التغييرات"),
            tr(
                "Nothing has moved yet. Check the list, then organize — you can undo it later.",
                "لم يتحرك أي ملف بعد. راجع القائمة ثم رتّب — ويمكنك التراجع لاحقاً.",
            ),
        );

        // المحتوى يُمرَّر، وأزرار القرار مثبّتة أسفله فتبقى ظاهرة دائماً
        let mut toggled = None;
        let view_height = (ui.available_height() - 60.0).max(120.0);
        theme::page_scroll(ui, "preview_body", view_height, |ui| {
            theme::column(ui, |ui| {
                // الأرقام الأساسية
                theme::row(ui, |ui| {
                    // عرض كل مربع = (المتاح - هوامش الإطار 3×28 - المسافتان بينها) ÷ 3، فيملأ الصف العرض كله
                    let width = ((ui.available_width() - 3.0 * 28.0 - 2.0 * ui.spacing().item_spacing.x) / 3.0).max(100.0);
                    theme::stat(ui, width, Icon::ArrowRight, plan.moves.len(), tr("to move or rename", "للنقل أو إعادة التسمية"), p.accent);
                    theme::stat(ui, width, Icon::Check, plan.kept_in_folders + plan.in_place, tr("stay where they are", "تبقى في مكانها"), p.text);
                    theme::stat(ui, width, Icon::Shield, plan.skipped.len(), tr("protected folders", "مجلدات محمية"), p.success);
                });
                ui.add_space(12.0);

                // نسخ مكررة: لا حذف، تذهب إلى «مكررات للمراجعة»
                if plan.duplicates > 0 {
                    let note = if ar() {
                        format!(
                            "{} إلى «مكررات للمراجعة» — لا حذف، ويمكن التراجع.",
                            count(plan.duplicates, Noun::File)
                        )
                    } else {
                        format!(
                            "{} go to the review folder — nothing is deleted, and you can undo.",
                            count(plan.duplicates, Noun::File)
                        )
                    };
                    ui.label(theme::muted(rtl::for_display(&note))).speak();
                    ui.add_space(6.0);
                }

                // مجلد سحابي: النقل فيه يعني رفعاً وتنزيلاً
                if let Some(provider) = SafetyChecker::cloud_provider(&plan.source) {
                    let warning = if ar() {
                        format!(
                            "⚠ هذا المجلد داخل {provider}: النقل فيه يعني رفعاً وتنزيلاً. العمليات المتوقعة: {}.",
                            count(plan.moves.len(), Noun::File)
                        )
                    } else {
                        format!(
                            "⚠ This folder is inside {provider}: moving files there means uploading and downloading. Expected operations: {}.",
                            count(plan.moves.len(), Noun::File)
                        )
                    };
                    ui.label(theme::muted(rtl::for_display(&warning))).speak();
                    ui.add_space(6.0);
                }

                // إلى أين تذهب الملفات
                let mut chips: Vec<(Icon, String)> = Vec::new();
                for (folder, n, existing, artists) in &preview.destinations {
                    let name = if folder == THIS_FOLDER { tr("This folder", "هذا المجلد").to_string() } else { folder.clone() };
                    // الاسم معزول حتى لا يلتصق به الرقم بعده فيُقرأ اسم إنجليزي مع أرقامه بالمقلوب في العربية
                    let mut tail = format!("  ·  {n}");
                    if *artists > 0 {
                        tail.push_str(&format!("  ·  {} {}", count(*artists, Noun::Folder), tr("inside", "بالداخل")));
                    } else if !existing {
                        tail.push_str(&format!("  ·  {}", tr("new", "جديد")));
                    }
                    // في الإنجليزية يُجهَّز الاسم وحده؛ لو مرّ السطر كله باتجاه الاسم العربي لانقلب ترتيبه
                    let shown = if ar() { rtl::rtl_line(&format!("\u{2068}{name}\u{2069}{tail}")) } else { format!("{}{tail}", rtl::for_display(&name)) };
                    chips.push((category_icon(folder), shown));
                }
                // يُوزَّع على سطور فلا يبقى سطر أخير بشارة واحدة
                theme::chip_grid(ui, &chips);
                ui.add_space(4.0);
                if !preview.skipped.is_empty() {
                    let label = if ar() {
                        format!("{} لن يُلمس", count(preview.skipped.len(), Noun::ProtectedFolder))
                    } else {
                        format!("{} will not be touched", count(preview.skipped.len(), Noun::ProtectedFolder))
                    };
                    let response = theme::row(ui, |ui| {
                        icons::show(ui, Icon::Shield, 16.0, p.success);
                        ui.add(egui::Label::new(RichText::new(theme::show(&label)).color(p.success)).sense(egui::Sense::click())).speak()
                    })
                    .inner;
                    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        toggle_skipped = true;
                    }
                    if self.show_skipped {
                        egui::ScrollArea::vertical().id_source("skipped_list").max_height(90.0).show(ui, |ui| {
                            theme::column(ui, |ui| {
                                for line in &preview.skipped {
                                    ui.label(RichText::new(rtl::for_display(line)).small()).speak();
                                }
                            });
                        });
                    }
                }
                ui.add_space(10.0);

                // ملخص: بطاقة لكل فئة ولكل مجموعة تسمية وللمكررات
                if !preview.plan.left.is_empty() {
                    let note = format!(
                        "{} {}",
                        count(preview.plan.left.len(), Noun::File),
                        tr("stay where they are: their category is switched off.", "تبقى في مكانها: فئتها موقوفة.")
                    );
                    ui.label(theme::muted(rtl::for_display(&note))).speak();
                    ui.add_space(6.0);
                }
                let show_all;
                (show_all, toggled) = if self.show_all { (false, None) } else { summary_cards(ui, &preview.plan, &self.options, opened) };
                if show_all {
                    self.show_all = true;
                }
                ui.add_space(8.0);

                if self.show_all {
                // الجدول
                let row_height = ui.text_style_height(&egui::TextStyle::Body) + 12.0;
                theme::card(ui, |ui| {
                    let column = ((ui.available_width() - 100.0) / 2.0).max(60.0);
                    theme::row(ui, |ui| {
                        table_cell(ui, column, 20.0, &t("CURRENT LOCATION", "المكان الحالي"), p.muted, true);
                        ui.add_space(20.0);
                        table_cell(ui, column, 20.0, &t("NEW LOCATION", "المكان الجديد"), p.muted, true);
                    });
                    ui.add(egui::Separator::default().spacing(10.0));
                    // تُرسم الصفوف الظاهرة فقط، وتمرير الصفحة يحرّكها (لا تمرير داخل تمرير)
                    let pitch = row_height + ui.spacing().item_spacing.y;
                    let width = ui.available_width();
                    let (_, area) = ui.allocate_space(egui::vec2(width, pitch * preview.rows.len() as f32));
                    let clip = ui.clip_rect();
                    let first = ((clip.top() - area.top()) / pitch).max(0.0) as usize;
                    let end = (((clip.bottom() - area.top()) / pitch).max(0.0).ceil() as usize).min(preview.rows.len());
                    for i in first..end {
                        let (from, to) = &preview.rows[i];
                        let rect = egui::Rect::from_min_size(area.min + egui::vec2(0.0, i as f32 * pitch), egui::vec2(width, row_height));
                        if i % 2 == 1 {
                            ui.painter().rect_filled(rect, 6.0, p.stripe);
                        }
                        let mut row_ui = ui.child_ui_with_id_source(rect, *ui.layout(), i, None);
                        theme::row(&mut row_ui, |ui| {
                            table_cell(ui, column, row_height, from, p.muted, false);
                            icons::show(ui, Icon::ArrowRight, 16.0, p.accent);
                            table_cell(ui, column, row_height, to, p.text, false);
                        });
                    }
                });
                }
            });
        });
        ui.add_space(12.0);
        theme::row(ui, |ui| {
            let label = format!("{} {}", tr("Organize", "رتّب"), count(preview.rows.len(), Noun::File));
            if theme::button(ui, Kind::Primary, Some(Icon::Check), &label, !preview.rows.is_empty()).clicked() {
                decision = Some(true);
            }
            if theme::button(ui, Kind::Secondary, None, tr("Back", "رجوع"), true).clicked() {
                decision = Some(false);
            }
            let view_label = if self.show_all { tr("Summary", "الملخص") } else { tr("Show all", "عرض الكل") };
            if theme::button(ui, Kind::Ghost, Some(Icon::History), view_label, true).clicked() {
                self.show_all = !self.show_all;
            }
        });

        if toggle_skipped {
            self.show_skipped = !self.show_skipped;
        }
        // مفتاح تغيّر من بطاقة: يُحفظ ويُعاد حساب الخطة قبل أي تنفيذ
        if let Some((kind, on)) = toggled {
            match kind {
                CardKind::Category(key) => self.options.set_category(key, on),
                CardKind::Naming(group) => self.options.set_naming_group(group, on),
                CardKind::Duplicates => self.options.move_duplicates = on,
            }
            if let Err(err) = self.storage.save_settings(&self.options) {
                self.status_message = format!("⚠ {err}");
            }
            // تبقى البطاقات معروضة حتى تصل الخطة الجديدة، فلا تومض شاشة الفحص بينهما
            if let Some(path) = self.selected_path.clone() {
                self.start_planning(ctx, path);
            }
            return;
        }
        match decision {
            // أثناء إعادة الفحص الخطة المعروضة قديمة: لا تُنفَّذ
            Some(true) if self.job.is_some() => {}
            Some(true) => {
                if let Some(preview) = self.preview.take() {
                    self.start_organizing(ctx, preview.plan);
                }
            }
            Some(false) => {
                self.job = None;
                self.preview = None;
                self.status_message = tr("Cancelled. No files were moved.", "أُلغي. لم يُنقل أي ملف.").to_string();
            }
            None => {}
        }
    }

    fn history_page(&mut self, ui: &mut egui::Ui) {
        let p = pal();
        Self::page_header(ui, tr("History", "السجل"), tr("Undo the last organize and put every file back where it was.", "تراجع عن آخر ترتيب وأعِد كل ملف إلى مكانه."));
        let last = self.undo_source.clone().zip(self.undo_count);
        theme::card(ui, |ui| match last {
            Some((source, n)) => {
                theme::section_title(ui, Icon::History, &t("Last organize", "آخر ترتيب"));
                ui.add_space(8.0);
                theme::icon_text(ui, Icon::Folder, theme::strong(rtl::for_display(&folder_name(&source)), 15.0), p.muted);
                ui.label(theme::muted(rtl::for_display(&source.display().to_string())).small()).speak();
                if let Some(when) = self.storage.undo_saved_at() {
                    let local: DateTime<Local> = when.into();
                    theme::icon_text(ui, Icon::Clock, theme::muted(local.format("%Y-%m-%d  %H:%M").to_string()), p.muted);
                }
                let back = if ar() { format!("يمكن إرجاع {}", count(n, Noun::File)) } else { format!("{} can be moved back", count(n, Noun::File)) };
                theme::icon_text(ui, Icon::Undo, theme::muted(theme::show(&back)), p.muted);
                ui.add_space(12.0);
                theme::row(ui, |ui| {
                    if theme::button(ui, Kind::Primary, Some(Icon::Undo), tr("Undo last organize", "تراجع عن آخر ترتيب"), true).clicked() {
                        self.confirm_undo = true;
                    }
                    if theme::button(ui, Kind::Secondary, Some(Icon::External), tr("Open folder", "فتح المجلد"), true).clicked() {
                        self.open_in_explorer(&source);
                    }
                });
                ui.add_space(6.0);
                theme::para(ui, tr("Files you changed or replaced since then are left alone.", "الملفات التي غيّرتها أو استبدلتها بعد ذلك تبقى كما هي."), 13.0, p.muted, false);
            }
            None => {
                ui.vertical_centered(|ui| {
                    ui.add_space(10.0);
                    icons::show(ui, Icon::History, 40.0, p.muted);
                    ui.label(theme::strong(t("Nothing to undo", "لا يوجد ما يُتراجع عنه"), 17.0)).speak();
                    ui.label(theme::muted(t(
                        "After you organize a folder, you can put everything back from here.",
                        "بعد ترتيب أي مجلد، يمكنك إعادة كل شيء من هنا.",
                    ))).speak();
                    ui.add_space(10.0);
                });
            }
        });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        Self::page_header(ui, tr("Settings", "الإعدادات"), tr("Saved automatically and used from the next preview.", "تُحفظ تلقائياً وتُستخدم من المعاينة التالية."));
        theme::page_scroll(ui, "settings_body", ui.available_height(), |ui| {
            theme::column(ui, |ui| {
                theme::card(ui, |ui| {
                    theme::section_title(ui, Icon::About, &t("Language", "اللغة"));
                    ui.add_space(8.0);
                    let mut selected = if ar() { 0 } else { 1 };
                    if theme::segmented(ui, &["العربية", "English"], &mut selected) {
                        self.set_language(selected == 0);
                    }
                });
                ui.add_space(14.0);

                theme::card(ui, |ui| {
                    theme::section_title(ui, Icon::Settings, &t("Appearance", "المظهر"));
                    ui.add_space(8.0);
                    let mut selected = match self.options.appearance.as_str() {
                        "light" => 1,
                        "dark" => 2,
                        _ => 0,
                    };
                    let names = [tr("System", "حسب النظام"), tr("Light", "فاتح"), tr("Dark", "داكن")];
                    if theme::segmented(ui, &names, &mut selected) {
                        let value = ["system", "light", "dark"][selected].to_string();
                        self.set_option(move |o| o.appearance = value.clone());
                    }
                });
                ui.add_space(14.0);

                theme::card(ui, |ui| {
                    theme::section_title(ui, Icon::Organize, &t("Organizing", "الترتيب"));
                    ui.add_space(8.0);
                    self.option_toggles(ui, false);
                });
                ui.add_space(14.0);

                theme::card(ui, |ui| {
                    theme::section_title(ui, Icon::Music, &t("Music grouping", "تجميع الموسيقى"));
                    theme::para(
                        ui,
                        tr("Words that mark a speaker in a file name, and names of AI music tools.", "كلمات تدل على صاحب المقطع في اسم الملف، وأسماء أدوات صنع الموسيقى بالذكاء الاصطناعي."),
                        15.0,
                        pal().muted,
                        false,
                    );
                    ui.add_space(8.0);
                    let speakers = format!("{}  {}", tr("Speaker words:", "كلمات أصحاب المقاطع:"), self.options.speaker_keywords.join("، "));
                    let ai_tools = format!("{}  {}", tr("AI tools:", "أدوات الذكاء الاصطناعي:"), self.options.ai_markers.join(", "));
                    ui.label(RichText::new(theme::show(&speakers)).small()).speak();
                    ui.label(RichText::new(theme::show(&ai_tools)).small()).speak();
                    ui.add_space(8.0);
                    if theme::button(ui, Kind::Secondary, Some(Icon::Edit), tr("Edit lists in Notepad", "تعديل القوائم في Notepad"), true).clicked() {
                        self.open_settings_file();
                    }
                });
                ui.add_space(14.0);

                theme::card(ui, |ui| {
                    theme::section_title(ui, Icon::Lock, &t("Data on this PC", "البيانات على جهازك"));
                    theme::para(
                        ui,
                        tr("Settings and the undo record are kept in:", "الإعدادات وسجل التراجع محفوظة في:"),
                        13.0,
                        pal().muted,
                        false,
                    );
                    ui.label(theme::muted(self.storage.dir().display().to_string()).small());
                    ui.add_space(8.0);
                    if theme::button(ui, Kind::Secondary, Some(Icon::External), tr("Open data folder", "فتح مجلد البيانات"), true).clicked() {
                        let dir = self.storage.dir().to_path_buf();
                        let _ = std::fs::create_dir_all(&dir);
                        self.open_in_explorer(&dir);
                    }
                });
            });
        });
    }

    fn about_page(&mut self, ui: &mut egui::Ui) {
        let p = pal();
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(logo.id(), [112.0, 112.0])));
            }
            ui.add_space(6.0);
            ui.label(theme::strong(t("Array", "نضيد"), 32.0)).speak();
            ui.label(theme::muted(t(&format!("Version {}", VERSION), &format!("الإصدار {}", VERSION)))).speak();
            ui.label(theme::muted(t("Developed and published by Ali Alhumedi", "تطوير ونشر: Ali Alhumedi"))).speak();
            ui.add_space(14.0);
            for (en, arabic) in [
                ("Gathers scattered files and puts them in tidy folders —", "يجمع الملفات المبعثرة ويضعها في مجلدات مرتبة —"),
                ("recitations and songs into each artist's folder —", "التلاوات والأغاني في مجلد كل قارئ وفنان —"),
                ("without touching what you already organized.", "دون أن يمس ما رتّبته أنت."),
            ] {
                ui.label(t(en, arabic)).speak();
            }
            ui.add_space(18.0);
            // سطر بأيقونة في المنتصف: عرضه يُحسب ثم تُترك مسافة مساوية على الجانبين
            let note = t("Everything runs on this computer. Nothing is uploaded.", "كل شيء يعمل على هذا الجهاز. لا يُرفع أي شيء.");
            let width = ui.painter().layout_no_wrap(note.clone(), egui::FontId::proportional(15.0), p.success).size().x + 26.0;
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                if ar() {
                    ui.label(RichText::new(note.clone()).color(p.success)).speak();
                    icons::show(ui, Icon::Lock, 16.0, p.success);
                } else {
                    icons::show(ui, Icon::Lock, 16.0, p.success);
                    ui.label(RichText::new(note.clone()).color(p.success)).speak();
                }
            });
            ui.add_space(14.0);
            if theme::button(ui, Kind::Ghost, Some(Icon::About), tr("Show the welcome screen", "عرض شاشة الترحيب"), true).clicked() {
                self.set_option(|o| o.welcome_seen = false);
            }
            ui.add_space(14.0);
            // رخصة OFL تشترط أن يصل نصها مع الخط المضمّن في البرنامج
            ui.label(theme::muted(t("Font: IBM Plex Sans Arabic © 2017 IBM Corp.", "الخط: IBM Plex Sans Arabic © 2017 IBM Corp."))).speak();
            let open_id = ui.id().with("font_license_open");
            let mut open = ui.ctx().data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
            if theme::button(ui, Kind::Ghost, Some(Icon::Document), tr("Font license (SIL OFL 1.1)", "رخصة الخط (SIL OFL 1.1)"), true).clicked() {
                open = !open;
                ui.ctx().data_mut(|d| d.insert_temp(open_id, open));
            }
            if open {
                // نص الرخصة إنجليزي، فيُعرض من اليسار في كتلة بعرض ثابت وسط الصفحة
                let w = ui.available_width().min(640.0);
                ui.allocate_ui_with_layout(egui::vec2(w, 220.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.set_width(w);
                        ui.label(RichText::new(include_str!("../assets/fonts/OFL-IBMPlexSansArabic.txt")).small().color(p.muted));
                    });
                });
            }
            ui.add_space(14.0);
        });
    }

    /// شاشة الترحيب في أول تشغيل: اختيار اللغة والخطوات الثلاث
    fn welcome_screen(&mut self, ui: &mut egui::Ui) {
        let p = pal();
        theme::page_scroll(ui, "welcome_body", ui.available_height(), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                if let Some(logo) = &self.logo {
                    ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(logo.id(), [96.0, 96.0])));
                }
                ui.add_space(8.0);
                ui.label(theme::strong(t("Welcome to Array", "أهلاً بك في نضيد"), 30.0)).speak();
                ui.label(theme::muted(t(
                    "Tidy up scattered files in three steps — safely, on this PC.",
                    "رتّب ملفاتك المبعثرة في ثلاث خطوات — بأمان وعلى جهازك.",
                ))).speak();
                ui.add_space(14.0);
                let mut selected = if ar() { 0 } else { 1 };
                if theme::segmented(ui, &["العربية", "English"], &mut selected) {
                    self.set_language(selected == 0);
                }
                ui.add_space(22.0);
            });

            // البطاقات الثلاث متجاورة، والأولى عند بداية السطر
            let steps = [
                (Icon::Folder, tr("Choose a folder", "اختر مجلداً"), tr("Pick it with Browse or drag it onto the window.", "اختره بزر الاستعراض أو اسحبه إلى النافذة.")),
                (
                    Icon::Search,
                    tr("Review the preview", "راجع المعاينة"),
                    tr("See where every file will go. Nothing moves yet.", "ترى أين سيذهب كل ملف. لا يتحرك شيء بعد."),
                ),
                (
                    Icon::Check,
                    tr("Organize — and undo anytime", "رتّب — وتراجع متى شئت"),
                    tr("Confirm to organize. The History page puts everything back.", "أكّد للترتيب. وصفحة السجل تعيد كل شيء كما كان."),
                ),
            ];
            let gap = 16.0;
            // النافذة الضيقة لا تتسع لثلاث بطاقات بعرضها الأدنى، فتُرصّ بطاقة تحت بطاقة
            let stacked = ui.available_width() < 3.0 * (180.0 + 42.0) + 2.0 * gap;
            let per_row = if stacked { 1 } else { 3 };
            let card_width = if stacked {
                (ui.available_width().min(520.0) - 42.0).max(120.0)
            } else {
                ((ui.available_width().min(980.0) - 2.0 * gap) / 3.0 - 42.0).max(180.0)
            };
            let total = per_row as f32 * (card_width + 42.0) + (per_row - 1) as f32 * gap;
            // البطاقات بارتفاع واحد: ارتفاع أطول محتوى في الإطار السابق
            let tallest_id = ui.id().with("welcome_card_height");
            let tallest = ui.ctx().data(|d| d.get_temp::<f32>(tallest_id)).unwrap_or(0.0);
            let mut measured = 0.0_f32;
            for chunk in steps.chunks(per_row) {
                theme::row(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
                    for &(icon, title, body) in chunk {
                        egui::Frame::none()
                            .fill(p.surface)
                            .stroke(egui::Stroke::new(1.0_f32, p.border))
                            .rounding(14.0)
                            .inner_margin(egui::Margin::same(20))
                            .show(ui, |ui| {
                                ui.set_width(card_width);
                                ui.set_min_height(tallest);
                                let content = theme::column(ui, |ui| {
                                    theme::row(ui, |ui| {
                                        let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                                        ui.painter().circle_filled(rect.center(), 20.0, p.selected);
                                        icons::paint(ui.painter(), rect.shrink(10.0), icon, p.accent, 0.0);
                                    });
                                    ui.add_space(6.0);
                                    ui.label(theme::strong(theme::show(title), 16.0)).speak();
                                    theme::para(ui, body, 14.0, p.muted, false);
                                });
                                measured = measured.max(content.response.rect.height());
                            });
                    }
                });
                if stacked {
                    ui.add_space(gap);
                }
            }
            if measured != tallest {
                ui.ctx().data_mut(|d| d.insert_temp(tallest_id, measured));
                ui.ctx().request_repaint();
            }

            ui.add_space(22.0);
            ui.vertical_centered(|ui| {
                let note = t(
                    "Your existing folders stay as they are, and everything runs offline.",
                    "مجلداتك الحالية تبقى كما هي، وكل شيء يعمل دون إنترنت.",
                );
                ui.label(theme::muted(note)).speak();
                ui.add_space(14.0);
                if theme::button(ui, Kind::Primary, Some(Icon::ArrowRight), tr("Get started", "ابدأ"), true).clicked() {
                    self.set_option(|o| o.welcome_seen = true);
                    self.go_to(ui.ctx(), Page::Organize);
                }
                ui.add_space(20.0);
            });
        });
    }

    fn dialog(&mut self, ctx: &egui::Context, id: &str, title: &str, body: &str, note: &str) -> Option<bool> {
        let p = pal();
        let mut answer = None;

        // بداية الظهور: تُحفظ عند أول إطار تُفتح فيه النافذة، وتُعاد إن غابت النافذة ولو إطاراً واحداً
        let key = egui::Id::new(("dialog-open", id));
        let (now, frame) = (ctx.input(|i| i.time), ctx.cumulative_frame_nr());
        let start = ctx.memory_mut(|m| {
            let slot = m.data.get_temp_mut_or_insert_with(key, || (now, frame));
            if slot.1 + 1 < frame {
                slot.0 = now;
            }
            slot.1 = frame;
            slot.0
        });
        // 180ms بمنحنى ease-out، وفوري إذا أُغلقت الحركة في ويندوز
        let duration = if ctx.style().animation_time > 0.0 { 0.18 } else { 0.0 };
        let t = if duration > 0.0 { ((now - start) / duration).clamp(0.0, 1.0) as f32 } else { 1.0 };
        let t = 1.0 - (1.0 - t).powi(3);
        if t < 1.0 {
            ctx.request_repaint();
        }

        // خلفية معتمة تحت النافذة: تبرزها وتمنع الضغط على ما خلفها
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new(("dialog-scrim", id)))
            // فوق اللوحات (طبقة الخلفية) وتحت نافذة التأكيد؛ egui 0.34 حذف الطبقة PanelResizeLine التي كانت بينهما
            .order(egui::Order::Background)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(screen, 0.0, egui::Color32::from_black_alpha((102.0 * t) as u8));
            });

        // تكبير من 0.96 إلى 1 حول مركز الشاشة (النافذة في المركز)
        let scale = 0.96 + 0.04 * t;
        let center = screen.center().to_vec2();
        ctx.set_transform_layer(
            egui::LayerId::new(egui::Order::Middle, egui::Id::new(id)),
            egui::emath::TSTransform::new(center * (1.0 - scale), scale),
        );

        egui::Window::new(id)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size([440.0, 0.0])
            .frame(egui::Frame::window(&ctx.style()).inner_margin(egui::Margin::same(24)))
            // وسط النافذة كلها؛ anchor يوسّط داخل ما تتركه اللوحات فتنحرف النافذة بعيدًا عن الشريط الجانبي
            .pivot(egui::Align2::CENTER_CENTER)
            .fixed_pos(screen.center())
            .show(ctx, |ui| {
                theme::column(ui, |ui| {
                    ui.label(theme::strong(theme::show(title), 18.0)).speak();
                    ui.add_space(6.0);
                    theme::para(ui, body, 15.0, p.text, false);
                    theme::para(ui, note, 13.0, p.muted, false);
                    ui.add_space(12.0);
                    theme::row(ui, |ui| {
                        if theme::button(ui, Kind::Primary, None, title, true).clicked() {
                            answer = Some(true);
                        }
                        if theme::button(ui, Kind::Secondary, None, tr("Cancel", "إلغاء"), true).clicked() {
                            answer = Some(false);
                        }
                    });
                });
            });
        answer
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.confirm_undo {
            let n = count(self.undo_count.unwrap_or(0), Noun::File);
            let body = if ar() {
                format!("هل تريد إعادة {} إلى أماكنها قبل آخر ترتيب؟", n)
            } else {
                format!("Move {} back to where they were before the last organize?", n)
            };
            let note = tr("Files that were changed or replaced since then are left alone.", "الملفات التي تغيّرت أو استُبدلت بعد ذلك تبقى كما هي.");
            match self.dialog(ctx, "undo", tr("Undo last organize", "تراجع عن آخر ترتيب"), &body, note) {
                Some(true) => {
                    self.confirm_undo = false;
                    self.start_undo(ctx);
                }
                Some(false) => self.confirm_undo = false,
                None => {}
            }
        }
        if self.confirm_trash {
            let (n, size) = self
                .trash_folder
                .as_deref()
                .and_then(|f| self.review_scan_of(f))
                .map(|s| (s.movable.len(), s.size))
                .unwrap_or((0, 0));
            let body = if ar() {
                format!("هل تريد نقل {n} من المكررات ({}) إلى سلة المحذوفات؟", size_label(size))
            } else {
                format!("Move {n} duplicate{} ({}) to the Recycle Bin?", if n == 1 { "" } else { "s" }, size_label(size))
            };
            let note = tr(
                "You can restore them from the Recycle Bin. Files with no original outside the review folder are not touched.",
                "يمكنك استرجاعها من سلة المحذوفات. الملفات التي لا أصل لها خارج مجلد المراجعة لا تُلمس.",
            );
            match self.dialog(ctx, "trash", tr("Move duplicates to the Recycle Bin", "نقل المكررات إلى سلة المحذوفات"), &body, note) {
                Some(true) => {
                    self.confirm_trash = false;
                    self.trash_review_duplicates(ctx);
                }
                Some(false) => self.confirm_trash = false,
                None => {}
            }
        }
    }

    /// نقل مكررات المراجعة إلى السلة: الفحص والنقل في الخلفية، فلا تتجمد النافذة
    fn trash_review_duplicates(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.trash_folder.clone() else { return };
        self.review_scan = None;
        self.review_scan_for = None;
        self.status_message = format!(
            "⏳ {}", tr("Moving duplicates to the Recycle Bin…", "جارٍ نقل المكررات إلى سلة المحذوفات…")
        );
        let rx = spawn_job(ctx, move || {
            // الفحص لحظة التنفيذ لا من نتيجة سابقة، ولا يُنقل إلا ما له توأم
            let scan = OrganizerEngine::scan_review(&folder);
            if scan.movable.is_empty() {
                return Ok(tr(
                    "Nothing to move: no duplicate has an original outside the review folder.",
                    "لا شيء يُنقل: لا توأم لأي مكرر خارج مجلد المراجعة.",
                )
                .to_string());
            }
            let (moved, error) = OrganizerEngine::trash_files(&scan.movable);
            Ok(match (moved, error) {
                (n, None) => {
                    if ar() {
                        format!("نُقل {n} إلى سلة المحذوفات — يمكنك استرجاعها من السلة.")
                    } else {
                        format!("{n} moved to the Recycle Bin — you can restore them from there.")
                    }
                }
                (0, Some(err)) => format!("⚠ {err}"),
                (n, Some(err)) => {
                    if ar() {
                        format!("نُقل {n} إلى السلة، وفشل الباقي: {err}")
                    } else {
                        format!("Moved {n} to the Recycle Bin; the rest failed: {err}")
                    }
                }
            })
        });
        self.job = Some(Job::Trashing(rx));
    }
}

/// حجم مقروء بالأرقام الغربية دائماً: "12.3 MB"، ومعزول الاتجاه حتى لا يقلبه
/// النص العربي إلى "MB 12.3"
fn size_label(bytes: u64) -> String {
    let text = if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    };
    format!("\u{2066}{text}\u{2069}")
}

/// أيقونة مجلد الوجهة في المعاينة حسب نوعه
/// مفتاح بطاقة في الملخص
#[derive(Clone, Copy, Debug)]
enum CardKind {
    Category(&'static str),
    Naming(NamingGroup),
    Duplicates,
}

struct CardInput {
    icon: Icon,
    title: String,
    summary: Summary,
    enabled: bool,
    kind: CardKind,
}

/// ظهور البطاقة `index` من `total` (0..1) بعد `opened` ثانية: التتابع كله 300ms مهما كان عددها
fn card_entrance(opened: f32, index: usize, total: usize) -> f32 {
    let delay = 0.15 * index as f32 / total.saturating_sub(1).max(1) as f32;
    1.0 - (1.0 - ((opened - delay) / 0.15).clamp(0.0, 1.0)).powi(3)
}

/// بطاقات الملخص: العدد، وخمسة أمثلة «قبل ← بعد»، ومفتاح، وزر عرض الكل.
/// `opened`: ثواني منذ فتح المراجعة، تدخل البطاقات تباعًا في أولها.
/// تُرجع (هل ضُغط «عرض الكل»؟، وأي مفتاح تغيّر إلى أي حالة)
fn summary_cards(ui: &mut egui::Ui, plan: &Plan, options: &Options, opened: f32) -> (bool, Option<(CardKind, bool)>) {
    let p = pal();
    let mut cards: Vec<CardInput> = Vec::new();
    // الموقوفة تبقى في موضعها بين الفئات، خافتةً ومعها مفتاحها
    let mut categories: Vec<_> = plan.categories.iter().chain(&plan.left_categories).collect();
    categories.sort_by_key(|(key, _)| CATEGORY_ORDER.iter().position(|k| k == key).unwrap_or(CATEGORY_ORDER.len()));
    for (key, summary) in categories {
        cards.push(CardInput {
            icon: category_key_icon(key),
            title: category_title(key),
            summary: summary.clone(),
            enabled: options.category_enabled(key),
            kind: CardKind::Category(key),
        });
    }
    // مجموعة تسمية موقوفة لا تعدّها الخطة، فتظهر بطاقتها بلا عدد ليُعاد تشغيلها
    let mut groups: Vec<(NamingGroup, Summary)> = plan.naming_groups.clone();
    if options.rename_files {
        groups.extend(NAMING_GROUPS.into_iter().filter(|g| !options.naming_enabled(*g)).map(|g| (g, Summary::default())));
    }
    groups.sort_by_key(|(g, _)| format!("{g:?}"));
    for (group, summary) in &groups {
        let (icon, title) = naming_group_card(*group);
        cards.push(CardInput {
            icon,
            title,
            summary: summary.clone(),
            enabled: options.naming_enabled(*group),
            kind: CardKind::Naming(*group),
        });
    }
    if plan.duplicates > 0 || !options.move_duplicates {
        let review = plan.source.join(organizer::DUPLICATES_FOLDER);
        let examples = plan
            .moves
            .iter()
            .filter(|m| m.to.starts_with(&review))
            .take(5)
            .map(|m| {
                (
                    m.from.file_name().unwrap_or_default().to_string_lossy().to_string(),
                    m.to.strip_prefix(&plan.source).unwrap_or(&m.to).display().to_string(),
                )
            })
            .collect();
        cards.push(CardInput {
            icon: Icon::Document,
            title: tr("Duplicates", "المكررات").to_string(),
            summary: Summary { count: plan.duplicates, examples },
            enabled: options.move_duplicates,
            kind: CardKind::Duplicates,
        });
    }

    let mut show_all = false;
    let mut toggled: Option<(CardKind, bool)> = None;
    // عمودان يملآن العرض تمامًا بينهما فراغ واحد، فتحاذي حافتاهما مربعات الإحصاء فوقهما
    let gap = 16.0;
    let width = ((ui.available_width() - gap) / 2.0).max(230.0);
    let ui_moves = ui.style().animation_time > 0.0;
    {
        {
            // البطاقتان تبدآن من أعلى السطر نفسه؛ theme::row يوسّط عموديًا فتنزل القصيرة
            let top_row = if ar() { egui::Layout::right_to_left(egui::Align::Min) } else { egui::Layout::left_to_right(egui::Align::Min) };
            // الظهور متدرّج لكل بطاقة، والصعود للصف كله ويُخصم من الفراغ تحته فلا تتحرك الصفوف التالية
            let enter = |index: usize| {
                if ui_moves { card_entrance(opened, index, cards.len()) } else { 1.0 }
            };
            if enter(cards.len().saturating_sub(1)) < 1.0 {
                ui.ctx().request_repaint();
            }
            for (row, pair) in cards.chunks(2).enumerate() {
                let rise = 8.0 * (1.0 - enter(row * 2));
                ui.add_space(rise);
                ui.with_layout(top_row, |ui| {
                    let spacing = ui.spacing().item_spacing.x;
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (i, card) in pair.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(gap);
                        }
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = spacing;
                                let shown = enter(row * 2 + i);
                                if shown < 1.0 {
                                    ui.set_opacity(shown);
                                }
                                theme::card(ui, |ui| {
                                    // الإطار يضيف 20 من كل جانب
                                    ui.set_width((width - 40.0).max(180.0));
                                    // المستثناة تخفت محتواها، ويبقى مفتاحها وزرها واضحين
                                    let dim_id = egui::Id::new(("card_dim", format!("{:?}", card.kind)));
                                    let full = if card.enabled { 1.0 } else { 0.5 };
                                    let dim = theme::animated_value(ui.ctx(), dim_id, full, 0.2, full);
                                    theme::column(ui, |ui| {
                                        if dim < 1.0 {
                                            ui.set_opacity(shown * dim);
                                        }
                                        theme::row(ui, |ui| {
                                            icons::show(ui, card.icon, 18.0, p.accent);
                                            ui.label(theme::strong(rtl::for_display(&card.title), 15.0)).speak();
                                            if card.summary.count > 0 {
                                                ui.label(theme::strong(card.summary.count.to_string(), 15.0).color(p.accent));
                                            }
                                        });
                                        ui.add_space(6.0);
                                        if card.summary.count == 0 {
                                            let note = match card.kind {
                                                CardKind::Duplicates => t("Copies stay where they are.", "تبقى النسخ في مكانها."),
                                                _ => t("These names stay as they are.", "تبقى هذه الأسماء كما هي."),
                                            };
                                            ui.label(theme::muted(note).small()).speak();
                                        }
                                        for (old, new) in &card.summary.examples {
                                            // كل اسم يُجهَّز للعرض وحده، فلا يخلط اتجاه الاسم العربي ترتيب السطر كله.
                                            // القديم في بداية السطر والسهم نحو الجديد: يمين ← يسار في العربية
                                            if new.is_empty() {
                                                // فئة موقوفة: الملف باقٍ في مكانه
                                                ui.add(egui::Label::new(theme::muted(rtl::for_display(old)).small()).truncate()).speak_as(old);
                                                continue;
                                            }
                                            let spoken = format!("{old}  →  {new}");
                                            let (old, new) = (rtl::for_display(old), rtl::for_display(new));
                                            let line = if ar() { format!("{new}  ←  {old}") } else { format!("{old}  →  {new}") };
                                            ui.add(
                                                egui::Label::new(RichText::new(line).small().color(p.muted))
                                                .truncate(),
                                            )
                                            .speak_as(&spoken);
                                        }
                                    });
                                    ui.add_space(8.0);
                                    let mut on = card.enabled;
                                    let state = if on { tr("Included", "مشمول") } else { tr("Skipped", "مستثنى") };
                                    if theme::toggle_row(ui, true, &mut on, state, "") {
                                        toggled = Some((card.kind, on));
                                    }
                                    ui.add_space(4.0);
                                    if theme::button(ui, Kind::Ghost, Some(Icon::ArrowRight), tr("Show all", "عرض الكل"), true).clicked() {
                                        show_all = true;
                                    }
                                });
                            },
                        );
                    }
                });
                ui.add_space(gap - rise);
            }
        }
    }
    (show_all, toggled)
}

const CATEGORY_ORDER: [&str; 7] = ["Pictures", "Videos", "Music", "Documents", "Archives", "Installers", "Recordings"];
const NAMING_GROUPS: [NamingGroup; 6] =
    [NamingGroup::Junk, NamingGroup::Whatsapp, NamingGroup::Screenshot, NamingGroup::Camera, NamingGroup::Recording, NamingGroup::Document];

/// مجلدات المشهد حين لا توجد خطة (التراجع)
const SCENE_FOLDERS: [&str; 4] = ["Pictures", "Videos", "Music", "Documents"];

/// مجلدات مشهد الترتيب: أكبر أربع فئات في الخطة
fn scene_folders(plan: &Plan) -> Vec<&'static str> {
    let mut found: Vec<_> = plan.categories.iter().filter(|(_, s)| s.count > 0).map(|(key, s)| (*key, s.count)).collect();
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found.truncate(SCENE_FOLDERS.len());
    if found.is_empty() { SCENE_FOLDERS.to_vec() } else { found.into_iter().map(|(key, _)| key).collect() }
}

fn category_key_icon(key: &str) -> Icon {
    match key {
        "Pictures" => Icon::Photo,
        "Videos" => Icon::Video,
        "Music" => Icon::Music,
        "Documents" => Icon::Document,
        "Archives" => Icon::Archive,
        "Installers" => Icon::Organize,
        "Recordings" => Icon::Clock,
        _ => Icon::Folder,
    }
}

fn category_title(key: &str) -> String {
    match key {
        "Pictures" => tr("Pictures", "الصور").to_string(),
        "Videos" => tr("Videos", "الفيديو").to_string(),
        "Music" => tr("Music", "الصوتيات").to_string(),
        "Documents" => tr("Documents", "المستندات").to_string(),
        "Archives" => tr("Archives", "المضغوطات").to_string(),
        "Installers" => tr("Installers", "المثبّتات").to_string(),
        "Recordings" => tr("Recordings", "التسجيلات").to_string(),
        _ => tr("Other", "أخرى").to_string(),
    }
}

fn naming_group_card(group: NamingGroup) -> (Icon, String) {
    match group {
        NamingGroup::Junk => (Icon::Edit, tr("Vague names", "أسماء رديئة").to_string()),
        NamingGroup::Whatsapp => (Icon::Photo, tr("WhatsApp media", "وسائط واتساب").to_string()),
        NamingGroup::Screenshot => (Icon::Photo, tr("Screenshots", "لقطات الشاشة").to_string()),
        NamingGroup::Camera => (Icon::Photo, tr("Camera names", "أسماء الكاميرا").to_string()),
        NamingGroup::Recording => (Icon::Music, tr("Recordings", "تسجيلات صوتية").to_string()),
        NamingGroup::Document => (Icon::Document, tr("Document titles", "عناوين المستندات").to_string()),
    }
}

fn category_icon(folder: &str) -> Icon {
    let lower = normalizer::normalize_arabic(&folder.to_lowercase());
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["music", "موسيق", "اغاني", "صوتيات", "منوعات", "ذكاء"]) {
        Icon::Music
    } else if has(&["picture", "photo", "image", "صور"]) {
        Icon::Photo
    } else if has(&["video", "movie", "فيديو", "افلام"]) {
        Icon::Video
    } else if has(&["document", "docs", "مستندات", "وثائق"]) {
        Icon::Document
    } else if has(&["archive", "ارشيف", "مضغوط"]) {
        Icon::Archive
    } else {
        Icon::Folder
    }
}

/// اسم المجلد وحده (المسار الكامل يظهر بخط أصغر تحته)
fn folder_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
}

/// خلية بعرض ثابت. النص بترتيبه المنطقي؛ إن كان أطول من الخلية يُقص من نهايته المنطقية
/// ثم يُجهّز للعرض، فتظهر "…" في الجهة الصحيحة لكل لغة. ready = النص جاهز للرسم أصلاً
fn table_cell(ui: &mut egui::Ui, width: f32, height: f32, text: &str, color: egui::Color32, ready: bool) {
    let font = egui::FontId::proportional(if ready { 13.0 } else { 15.0 });
    let display = |s: &str| if ready { s.to_string() } else { rtl::for_display(s) };
    let measure = |s: &str| ui.fonts_mut(|f| f.layout_no_wrap(s.to_string(), font.clone(), color).size().x);
    let mut shown = display(text);
    let mut truncated = false;
    if !ready && measure(&shown) > width {
        let chars: Vec<char> = text.chars().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let candidate: String = chars[..mid].iter().collect::<String>() + "…";
            if measure(&display(&candidate)) <= width {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        shown = display(&(chars[..lo].iter().collect::<String>() + "…"));
        truncated = true;
    }
    let layout = if ar() { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
    ui.allocate_ui_with_layout(egui::vec2(width, height), layout, |ui| {
        ui.set_min_width(width);
        let response = ui.add(egui::Label::new(RichText::new(shown).font(font.clone()).color(color)).wrap_mode(egui::TextWrapMode::Extend));
        let response = if ready { response.speak() } else { response.speak_as(text) };
        if truncated {
            response.on_hover_text(display(text));
        }
    });
}

impl eframe::App for ArrayApp {
    /// أسهم لوحة المفاتيح وPage Up/Down وHome/End تمرّر الصفحة الظاهرة (لا حقول نص في البرنامج)
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // صورة الحروف في egui بعرض 8192 افتراضيًا ومعظمها فارغ، ونصفها يكفي ويوفّر نحو 6 MB
        input.max_texture_side = input.max_texture_side.map(|side| side.min(4096));
        if self.confirm_undo || self.confirm_trash {
            return;
        }
        let page = ctx.screen_rect().height() * 0.7;
        // يُسحب المفتاح من egui حتى لا ينقل التركيز بدل التمرير
        input.events.retain(|event| {
            let egui::Event::Key { key, pressed, modifiers, .. } = event else { return true };
            if modifiers.any() {
                return true;
            }
            let delta = match key {
                egui::Key::ArrowDown => 60.0,
                egui::Key::ArrowUp => -60.0,
                egui::Key::PageDown => page,
                egui::Key::PageUp => -page,
                egui::Key::End => f32::INFINITY,
                egui::Key::Home => f32::NEG_INFINITY,
                _ => return true,
            };
            if *pressed {
                theme::scroll_page_by(ctx, delta);
            }
            false
        });
    }

    // egui 0.34 يطلب ui في كل تطبيق، والواجهة كلها ما زالت في update التي يستدعيها eframe قبلها
    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {}

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // السمة: تتبع ويندوز أو اختيار المستخدم
        let dark = match self.options.appearance.as_str() {
            "light" => false,
            "dark" => true,
            _ => ctx.system_theme().map_or(true, |t| t == egui::Theme::Dark),
        };
        if self.dark != Some(dark) {
            theme::apply(ctx, dark);
            self.dark = Some(dark);
        }
        #[cfg(windows)]
        theme::title_bar(dark);
        let p = pal();

        self.poll_job();
        self.poll_review_scan();
        if self.job.is_some() {
            // تحديث شريط التقدم أثناء العمل
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        // شاشة الترحيب في أول تشغيل
        if !self.options.welcome_seen {
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(p.bg).inner_margin(egui::Margin::symmetric(32, 24)))
                .show(ctx, |ui| self.welcome_screen(ui));
            return;
        }

        // سحب مجلد وإفلاته على النافذة
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(dir) = dropped.into_iter().find(|p| p.is_dir()) {
            if !self.busy() {
                self.page = Page::Organize;
                self.select_folder(dir);
            }
        }

        // الصفحة كلها تحت عقدة وصول واحدة تُخفى عن قارئ الشاشة ما دامت نافذة تأكيد مفتوحة
        let page_node = page_node();
        let modal = self.confirm_undo || self.confirm_trash;
        ctx.accesskit_node_builder(page_node, |b| {
            if modal {
                b.set_hidden();
            }
        });
        self.page_panels(ctx);

        self.dialogs(ctx);
    }
}

impl ArrayApp {
    /// مرحلة صفحة التنظيم: 0 الاختيار، 1 عمل جارٍ، 2 المراجعة، 3 النتيجة.
    /// إعادة الفحص من المراجعة (خيار تغيّر أو عودة من صفحة) تبقى «مراجعة» فلا يتكرر التلاشي
    fn stage(&self) -> u8 {
        match &self.job {
            _ if self.page != Page::Organize => 0,
            _ if self.preview.is_some() => 2,
            Some(Job::Planning(..)) if self.review_since.is_some() => 2,
            Some(_) => 1,
            None if self.outcome.is_some() => 3,
            None => 0,
        }
    }

    fn page_panels(&mut self, ctx: &egui::Context) {
        let p = pal();
        self.sidebar(ctx);

        egui::TopBottomPanel::bottom("status")
            .frame(egui::Frame::none().fill(p.sidebar).inner_margin(egui::Margin::symmetric(18, 7)))
            .show(ctx, |ui| page_a11y(ui, |ui| {
                // الرمز في بداية الرسالة يُعرض بأيقونة من مجموعة التطبيق
                let status = self.status_message.lines().next().unwrap_or_default();
                let (icon, color, text) = match status.chars().next() {
                    Some('✔') => (Some(Icon::Check), p.success, &status['✔'.len_utf8()..]),
                    Some('↩') => (Some(Icon::Undo), p.accent, &status['↩'.len_utf8()..]),
                    Some('⚠') => (Some(Icon::Warning), p.amber, &status['⚠'.len_utf8()..]),
                    Some('❌') => (Some(Icon::Warning), p.danger, &status['❌'.len_utf8()..]),
                    Some('⏳') => (Some(Icon::Clock), p.accent, &status['⏳'.len_utf8()..]),
                    _ => (None, p.muted, status),
                };
                theme::row(ui, |ui| {
                    if let Some(icon) = icon {
                        icons::show(ui, icon, 14.0, color);
                    }
                    let status = egui::Label::new(theme::muted(theme::show(text.trim_start())).small());
                    ui.add(if ar() { status } else { status.truncate() }).speak();
                });
            }));

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg).inner_margin(egui::Margin::symmetric(32, 24)))
            .show(ctx, |ui| page_a11y(ui, |ui| {
                // عند تغيّر الصفحة أو مرحلة التنظيم: تظهر الجديدة بتلاشٍ وصعود 8px خلال 200ms (فوري إذا أُغلقت الحركة في ويندوز)
                let now = ctx.input(|i| i.time);
                let key = egui::Id::new("page-shown");
                let page = (self.page as u8, self.stage());
                let start = ctx.memory_mut(|m| {
                    let slot = m.data.get_temp_mut_or_insert_with(key, || (page, f64::MIN));
                    if slot.0 != page {
                        *slot = (page, now);
                    }
                    slot.1
                });
                let duration = if ctx.style().animation_time > 0.0 { 0.2 } else { 0.0 };
                let t = if duration > 0.0 { ((now - start) / duration).clamp(0.0, 1.0) as f32 } else { 1.0 };
                let t = 1.0 - (1.0 - t).powi(3);
                if t < 1.0 {
                    ctx.request_repaint();
                    ui.set_opacity(t);
                    ui.add_space(8.0 * (1.0 - t));
                }
                theme::column(ui, |ui| match self.page {
                    Page::Organize => self.organize_page(ui, ctx),
                    Page::History => theme::page_scroll(ui, "history_page", ui.available_height(), |ui| {
                        theme::column(ui, |ui| self.history_page(ui));
                    }),
                    Page::Settings => self.settings_page(ui),
                    Page::About => theme::page_scroll(ui, "about_page", ui.available_height(), |ui| {
                        theme::column(ui, |ui| self.about_page(ui));
                    }),
                });
            }));
    }
}

/// عقدة الوصول التي تضم الصفحة كلها، وتُخفى عن قارئ الشاشة ما دامت نافذة تأكيد مفتوحة
fn page_node() -> egui::Id {
    egui::Id::new("page-a11y")
}

/// محتوى لوحة من لوحات الصفحة تحت عقدة page_node. egui 0.34 حذف with_accessibility_parent،
/// فيُضبط الأب لكل لوحة عبر UiBuilder::accessibility_parent
fn page_a11y<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.scope_builder(egui::UiBuilder::new().accessibility_parent(page_node()), add).inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::organizer::PlannedMove;
    use crate::organizer::tests::temp_tree;
    use std::fs;

    /// ملف نُقل إلى `docs/` + سجل AppData صحيح + بيان مجلد بائت أو تالف
    fn undo_setup(name: &str) -> (PathBuf, Storage) {
        let root = temp_tree(&format!("undo_{name}"), &["a.txt"]);
        let moved = PlannedMove { from: root.join("a.txt"), to: root.join("docs/a.txt") };
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::rename(&moved.from, &moved.to).unwrap();
        let storage = Storage::at(root.join(".appdata"));
        let log = UndoLog { source: root.clone(), moves: vec![moved.clone()], created_dirs: vec![root.join("docs")] };
        storage.save_undo(&log).unwrap();
        if name == "stale" {
            Journal::new(&root, &[moved], &[root.join("docs")]).save().unwrap();
        } else {
            fs::create_dir_all(root.join(".array")).unwrap();
            fs::write(Journal::path(&root), "تالف {").unwrap();
        }
        (root, storage)
    }

    fn assert_undone(root: &Path, storage: &Storage) {
        assert!(root.join("a.txt").is_file(), "الملف لم يُرجع");
        assert!(!root.join("docs/a.txt").exists());
        assert!(storage.load_undo().unwrap().is_none(), "سجل AppData لم يُمسح بعد نجاح التراجع");
    }

    /// اختبار دخاني على مسار المستخدم نفسه: اختيار مجلد → معاينة → تنظيم → تراجع.
    /// يقود دوال الواجهة الحقيقية (planning/execute/undo + poll_job) بلا نافذة.
    #[test]
    fn interface_smoke_test_organize_then_undo() {
        let root = temp_tree("ui_smoke", &["1.pdf", "a/2.pdf", "clip.mp4", "sea.jpg"]);
        let before = tree(&root);
        let ctx = egui::Context::default();
        let mut app = ArrayApp::new(&ctx, Storage::at(temp_tree("ui_smoke_appdata", &[])));

        app.select_folder(root.clone());
        app.start_planning(&ctx, root.clone());
        wait_for_job(&mut app);

        let plan = app.preview.take().expect("لم تُعرض المعاينة").plan;
        let moves = plan.moves.len();
        assert!(moves > 0);
        assert_eq!(app.undo_count, None, "زر التراجع ظاهر قبل التنظيم");

        app.start_organizing(&ctx, plan);
        wait_for_job(&mut app);
        assert_eq!(app.outcome.as_ref().map(|o| o.ok), Some(true), "{}", app.status_message);
        assert_ne!(tree(&root), before, "لم يتحرك أي ملف");
        assert_eq!(app.undo_count, Some(moves), "زر التراجع لم يظهر بعد التنظيم");

        app.start_undo(&ctx);
        wait_for_job(&mut app);
        assert_eq!(app.outcome.as_ref().map(|o| o.ok), Some(true), "{}", app.status_message);
        assert_eq!(tree(&root), before, "التراجع لم يعيد الشجرة كما كانت");
        assert_eq!(app.undo_count, None, "زر التراجع بقي بعد نجاحه");
        fs::remove_dir_all(&root).unwrap();
    }

    /// صفحة المراجعة في أصغر نافذة ببطاقات كثيرة: أزرار القرار داخل النافذة والقائمة الجانبية تعمل
    #[test]
    fn preview_buttons_stay_visible_and_sidebar_works() {
        let root = temp_tree("ui_preview", &["1.pdf", "clip.mp4", "sea.jpg", "a.mp3", "b.zip", "c.txt"]);
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply(&ctx, true);
        ctx.enable_accesskit();
        let mut app = ArrayApp::new(&ctx, Storage::at(temp_tree("ui_preview_appdata", &[])));
        app.select_folder(root.clone());
        app.start_planning(&ctx, root.clone());
        wait_for_job(&mut app);
        let files = app.preview.as_ref().unwrap().rows.len();
        let decide = format!("{} {}", tr("Organize", "رتّب"), count(files, Noun::File));
        let back = tr("Back", "رجوع");

        let screen = egui::vec2(900.0, 620.0);
        for show_all in [false, true] {
            app.show_all = show_all;
            let mut nodes = Vec::new();
            for _ in 0..4 {
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() };
                let out = ctx.run(input, |ctx| app.page_panels(ctx));
                nodes = out.platform_output.accesskit_update.unwrap().nodes;
            }
            for label in [decide.as_str(), back] {
                let bounds = nodes
                    .iter()
                    .filter(|(_, n)| n.role() == egui::accesskit::Role::Button)
                    .find(|(_, n)| n.label() == Some(label))
                    .and_then(|(_, n)| n.bounds())
                    .unwrap_or_else(|| panic!("لا يوجد زر: {label}"));
                assert!(bounds.y1 <= screen.y as f64 - 24.0, "الزر {label} خارج النافذة: {bounds:?}");
            }
        }

        // التمرير يصل إلى آخر بطاقة: آخر مفتاح يدخل الشاشة فوق شريط الأزرار
        app.show_all = false;
        let mut last = f64::MAX;
        for frame in 0..60 {
            let pos = egui::pos2(300.0, 350.0);
            let mut input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() };
            input.events.push(egui::Event::PointerMoved(pos));
            if frame < 30 {
                input.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -200.0), phase: egui::TouchPhase::Move, modifiers: Default::default() });
            }
            let out = ctx.run(input, |ctx| app.page_panels(ctx));
            let toggles = out.platform_output.accesskit_update.unwrap().nodes;
            last = toggles
                .iter()
                .filter(|(_, n)| n.label() == Some(tr("Included", "مشمول")))
                .filter_map(|(_, n)| n.bounds())
                .map(|b| b.y1)
                .fold(f64::MIN, f64::max);
        }
        assert!(last > 0.0 && last < screen.y as f64 - 90.0, "آخر بطاقة لا يصل إليها التمرير: {last}");

        // التنقل متاح، والرجوع إلى التنظيم يعيد الفحص فلا تُنفَّذ خطة قديمة
        app.go_to(&ctx, Page::Settings);
        assert!(app.page == Page::Settings && app.preview.is_some());
        fs::remove_file(root.join("1.pdf")).unwrap();
        app.go_to(&ctx, Page::Organize);
        assert!(app.preview.is_none());
        wait_for_job(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().rows.len(), files - 1);

        // التراجع يغيّر الملفات: تُغلق المعاينة القديمة
        app.start_undo(&ctx);
        assert!(app.preview.is_none());
        wait_for_job(&mut app);
        fs::remove_dir_all(&root).unwrap();
    }

    /// إيقاف فئة من أول لحظة في المراجعة: النقرة تعمل، والمراجعة تبقى معروضة بلا تلاشٍ ولا دخول جديد،
    /// والخطة القديمة لا تُنفَّذ قبل وصول الجديدة
    #[test]
    fn toggling_a_category_keeps_the_review_on_screen() {
        let root = temp_tree("ui_toggle", &["1.pdf", "clip.mp4", "sea.jpg", "a.mp3"]);
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply(&ctx, true);
        ctx.enable_accesskit();
        let mut app = ArrayApp::new(&ctx, Storage::at(temp_tree("ui_toggle_appdata", &[])));
        app.select_folder(root.clone());
        let mut time = 0.0;
        let mut frame = |app: &mut ArrayApp, events: Vec<egui::Event>| {
            time += 0.016;
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 620.0)));
            let out = ctx.run(egui::RawInput { screen_rect, time: Some(time), events, ..Default::default() }, |ctx| app.page_panels(ctx));
            out.platform_output.accesskit_update.unwrap().nodes
        };
        let center = |nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)], label: &str| {
            let b = nodes.iter().filter(|(_, n)| n.label() == Some(label) && n.role() != egui::accesskit::Role::Label).filter_map(|(_, n)| n.bounds()).min_by(|a, b| a.y0.total_cmp(&b.y0)).unwrap_or_else(|| panic!("لا يوجد: {label}"));
            egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32)
        };
        let click = |pos| {
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            [vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]]
        };
        let shown = || ctx.memory_mut(|m| m.data.get_temp::<((u8, u8), f64)>(egui::Id::new("page-shown")));

        frame(&mut app, vec![]);
        app.start_planning(&ctx, root.clone());
        frame(&mut app, vec![]);
        assert_eq!(app.stage(), 1);
        wait_for_job(&mut app);
        let nodes = frame(&mut app, vec![]);
        assert_eq!(app.stage(), 2);
        let (entered, faded) = (app.review_since, shown());

        for events in click(center(&nodes, tr("Included", "مشمول"))) {
            frame(&mut app, events);
        }
        assert!(app.preview.is_some() && matches!(app.job, Some(Job::Planning(..))), "النقرة أثناء الدخول لم تعمل");
        let decide = format!("{} {}", tr("Organize", "رتّب"), count(4, Noun::File));
        let nodes = frame(&mut app, vec![]);
        for events in click(center(&nodes, &decide)) {
            frame(&mut app, events);
        }
        assert!(app.preview.is_some() && matches!(app.job, Some(Job::Planning(..))), "نُفِّذت خطة قديمة");
        wait_for_job(&mut app);
        frame(&mut app, vec![]);
        assert_eq!(app.preview.as_ref().unwrap().rows.len(), 3);
        assert!(app.stage() == 2 && app.review_since == entered && shown() == faded, "تكرر الدخول أو التلاشي");

        // بطاقة الفئة الموقوفة باقية بمفتاحها، وإيقاف كل شيء لا يُخرج من المراجعة
        let skipped = tr("Skipped", "مستثنى");
        for key in CATEGORY_ORDER {
            app.options.set_category(key, false);
        }
        app.storage.save_settings(&app.options).unwrap();
        app.start_planning(&ctx, root.clone());
        wait_for_job(&mut app);
        let nodes = frame(&mut app, vec![]);
        assert!(app.preview.as_ref().unwrap().rows.is_empty());
        for events in click(center(&nodes, &format!("{} {}", tr("Organize", "رتّب"), count(0, Noun::File)))) {
            frame(&mut app, events);
        }
        assert!(app.job.is_none() && app.preview.is_some(), "نُفِّذت خطة فارغة");
        for events in click(center(&nodes, skipped)) {
            frame(&mut app, events);
        }
        wait_for_job(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().rows.len(), 1, "المفتاح لم يُعد الفئة");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn card_entrance_ends_in_300ms_for_any_number_of_cards() {
        for total in [1, 2, 7, 15] {
            assert_eq!(card_entrance(0.0, 0, total), 0.0);
            assert!((0..total).all(|i| card_entrance(0.301, i, total) == 1.0));
            assert!((1..total).all(|i| card_entrance(0.1, i, total) <= card_entrance(0.1, i - 1, total)));
        }
    }

    /// كل صفحة تتمرر بالأسهم، وبإصبعين على لوحة اللمس أينما كان المؤشر، وبالسحب
    #[test]
    fn every_page_scrolls_with_keys_touchpad_and_drag() {
        let root = temp_tree("ui_scroll", &["1.pdf", "clip.mp4", "sea.jpg", "a.mp3", "b.zip", "c.txt"]);
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply(&ctx, true);
        let mut app = ArrayApp::new(&ctx, Storage::at(temp_tree("ui_scroll_appdata", &[])));
        app.select_folder(root.clone());
        app.start_planning(&ctx, root.clone());
        wait_for_job(&mut app);

        let frames = |app: &mut ArrayApp, events: Vec<egui::Event>| {
            for n in 0..40 {
                // ارتفاع صغير حتى يزيد محتوى كل صفحة على النافذة
                let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 330.0)));
                let mut input = egui::RawInput { screen_rect, ..Default::default() };
                input.events.extend(events.get(n).cloned());
                eframe::App::raw_input_hook(app, &ctx, &mut input);
                let _ = ctx.run(input, |ctx| app.page_panels(ctx));
            }
            ctx.data(|d| d.get_temp::<f32>(theme::page_offset_id())).unwrap()
        };
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let pages = [
            ("review", Page::Organize, false),
            ("table", Page::Organize, true),
            ("history", Page::History, false),
            ("settings", Page::Settings, false),
            ("about", Page::About, false),
        ];
        for (name, page, show_all) in pages {
            app.page = page;
            app.show_all = show_all;
            frames(&mut app, vec![]);
            assert_eq!(frames(&mut app, vec![key(egui::Key::Home)]), 0.0, "{name}: Home");
            assert!(frames(&mut app, vec![key(egui::Key::ArrowDown)]) > 5.0, "{name}: ArrowDown");
            assert!(frames(&mut app, vec![key(egui::Key::ArrowUp)]) < 0.5, "{name}: ArrowUp");
            assert!(frames(&mut app, vec![key(egui::Key::End)]) > 5.0, "{name}: End");
            frames(&mut app, vec![key(egui::Key::Home)]);
            // إصبعان على لوحة اللمس (خطوات صغيرة): فوق الصفحة، ثم العنوان، ثم القائمة الجانبية
            for at in [egui::pos2(300.0, 200.0), egui::pos2(300.0, 40.0), egui::pos2(if ar() { 860.0 } else { 40.0 }, 40.0)] {
                let mut events = vec![egui::Event::PointerMoved(at)];
                events.extend((0..20).map(|_| egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -3.0), phase: egui::TouchPhase::Move, modifiers: Default::default() }));
                assert!(frames(&mut app, events) > 5.0, "{name}: touchpad {at:?}");
                frames(&mut app, vec![key(egui::Key::Home)]);
            }
            // سحب بالإصبع من مكان فارغ في الصفحة
            let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let at = |y| egui::pos2(if ar() { 40.0 } else { 260.0 }, y);
            let moved = |y| egui::Event::PointerMoved(at(y));
            let events = vec![moved(200.0), press(at(200.0), true), moved(170.0), moved(140.0), press(at(140.0), false)];
            assert!(frames(&mut app, events) > 5.0, "{name}: drag");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// فحص «مكررات للمراجعة» يجري في الخلفية: النتيجة تصل عبر poll_review_scan،
    /// وفحص مجلد لا يُعرض على مجلد آخر، ولا يُعاد فحص مجلد منجز
    #[test]
    fn review_scan_runs_off_the_ui_thread() {
        let root = temp_tree("review_bg", &[]);
        let review = root.join(organizer::DUPLICATES_FOLDER);
        fs::create_dir_all(&review).unwrap();
        fs::write(review.join("dup.txt"), b"same").unwrap();
        fs::write(review.join("alone.txt"), b"unique").unwrap();
        fs::write(root.join("original.txt"), b"same").unwrap();

        let ctx = egui::Context::default();
        let mut app = ArrayApp::new(&ctx, Storage::at(temp_tree("review_bg_appdata", &[])));
        app.request_review_scan(&ctx, &root);
        assert!(app.review_job.is_some(), "لم يبدأ الفحص في الخلفية");
        for _ in 0..300 {
            app.poll_review_scan();
            if app.review_job.is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let scan = app.review_scan_of(&root).expect("لم يصل الفحص");
        assert_eq!(scan.movable.len(), 1, "{:?}", scan.movable);
        assert_eq!(scan.orphans.len(), 1, "{:?}", scan.orphans);

        assert!(app.review_scan_of(&root.join("elsewhere")).is_none(), "فحص مجلد آخر عُرض خطأً");
        app.request_review_scan(&ctx, &root);
        assert!(app.review_job.is_none(), "أُعيد فحص مجلد منجز بلا داعٍ");
        fs::remove_dir_all(&root).unwrap();
    }

    /// زر السلة يعمل كعمل خلفي: الفحص يجد لا شيء فيُبلَّغ بلا نقل وبلا تجميد
    #[test]
    fn trash_job_reports_when_nothing_is_movable() {
        let root = temp_tree("trash_none", &[]);
        let review = root.join(organizer::DUPLICATES_FOLDER);
        fs::create_dir_all(&review).unwrap();
        // ملف بلا توأم خارج المراجعة: لا يُنقل أبدًا
        fs::write(review.join("alone.txt"), b"unique").unwrap();

        let ctx = egui::Context::default();
        let mut app = ArrayApp::new(&ctx, Storage::at(temp_tree("trash_none_appdata", &[])));
        app.trash_folder = Some(root.clone());
        app.trash_review_duplicates(&ctx);
        assert!(matches!(app.job, Some(Job::Trashing(..))), "لم يبدأ عمل السلة في الخلفية");
        for _ in 0..300 {
            app.poll_job();
            if app.job.is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(app.job.is_none(), "لم ينتهِ عمل السلة");
        assert!(
            app.status_message.contains("لا شيء") || app.status_message.contains("Nothing to move"),
            "رسالة غير متوقعة: {}",
            app.status_message
        );
        assert!(review.join("alone.txt").exists(), "مُس ملف بلا توأم");
        fs::remove_dir_all(&root).unwrap();
    }

    /// كل الملفات تحت المجلد (بلا `.array`) لمرتبة — للمقارنة قبل وبعد
    fn tree(root: &Path) -> Vec<String> {
        let mut files: Vec<String> = walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .filter(|f| !f.starts_with(".array/"))
            .collect();
        files.sort();
        files
    }

    /// انتظار انتهاء عمل الخلفية عبر نفس دالة الواجهة
    fn wait_for_job(app: &mut ArrayApp) {
        for _ in 0..300 {
            app.poll_job();
            if app.job.is_none() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("لم ينتهِ العمل في الوقت المتوقع");
    }

    #[test]
    fn undo_targets_the_moved_folder_not_the_stored_path() {
        let root = temp_tree("undo_target", &["1.pdf", "a/2.pdf", "clip.mp4"]);
        let storage = Storage::at(temp_tree("undo_target_appdata", &[]));
        let options = Options { keep_existing_folders: false, ..Options::default() };
        let plan = OrganizerEngine::plan(&root, &options).unwrap();
        let result = OrganizerEngine::execute(&plan, &AtomicUsize::new(0));
        assert_eq!(result.done.len(), plan.moves.len());
        storage
            .save_undo(&UndoLog { source: root.clone(), moves: result.done.clone(), created_dirs: plan.new_dirs.clone() })
            .unwrap();

        // المستخدم نقل مجلد التنظيم بعد الترتيب: السجل والبيان يشيران إلى المكان القديم
        let moved = root.with_file_name(format!("{}_moved", root.file_name().unwrap().to_string_lossy()));
        let _ = fs::remove_dir_all(&moved);
        fs::rename(&root, &moved).unwrap();

        let (entries, movable, source) = undo_state(&storage, Some(&moved)).unwrap();
        assert_eq!(source.as_deref(), Some(moved.as_path()), "التراجع ما زال يشير إلى المسار القديم");
        assert_eq!(entries, movable);
        assert!(movable > 0);

        let log = undo_log_for(&storage, Some(&moved)).unwrap().unwrap();
        assert_eq!(log.source, moved);
        let undone = OrganizerEngine::undo(&log.moves, &log.source, &log.created_dirs, &AtomicUsize::new(0));
        assert!(undone.failed.is_empty(), "{:?}", undone.failed);
        assert_eq!(undone.done.len(), log.moves.len());
        assert!(!root.exists(), "لم يُنشأ المسار القديم من جديد");
        fs::remove_dir_all(&moved).unwrap();
    }

    #[test]
    fn a_damaged_journal_falls_back_to_the_appdata_log() {
        let (root, storage) = undo_setup("damaged");
        let result = undo_folder(&root, &storage, &AtomicUsize::new(0)).unwrap();
        assert_eq!(result.done.len(), 1);
        assert_undone(&root, &storage);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_stale_journal_falls_back_and_keeps_the_appdata_log_until_done() {
        let (root, storage) = undo_setup("stale");
        let result = undo_folder(&root, &storage, &AtomicUsize::new(0)).unwrap();
        assert_eq!(result.done.len(), 1);
        assert_undone(&root, &storage);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn app_icon_decodes() {
        let icon = super::load_app_icon();
        assert!(icon.width >= 32 && icon.height >= 32);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }

    #[test]
    fn logo_png_is_valid() {
        let img = image::load_from_memory(include_bytes!("../assets/app-256.png")).unwrap();
        assert_eq!((img.width(), img.height()), (256, 256));
    }
}
