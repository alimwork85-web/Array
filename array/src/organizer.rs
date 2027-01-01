use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;
use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use lofty::tag::Accessor;
use regex::Regex;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::i18n::tr;
use crate::grouping::{self, Assignment, Track, DEFAULT_AI_MARKERS};
use crate::naming::{self, Kind, NamingGroup};
use crate::normalizer::{fix_mojibake, looks_garbled, normalize_arabic, sanitize_filename, to_western_digits};
use crate::safety::SafetyChecker;
use crate::video;

// تُجمَّع التعبيرات مرة واحدة بدلاً من كل ملف
// ضوضاء الأسماء فقط: أكواد بين [ ] ومنها [AUD-...] المبتورة، عدادات التكرار (1)، وكلمات مثل (Official Video).
// الأقواس ذات المعنى (اسم الآية أو السورة) تبقى.
static RE_NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\[[^\]]*\]|\[(?:AUD|VID)\b[^\]]*$|\(\s*\d+\s*\)|\((?:official[^)]*|lyrics?|audio|video|hd|4k|كلمات|فيديو كليب|حصري[اًا]?)\)|\bAUD-\w+\b|[_#]").unwrap()
});
static RE_PIPES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[|｜]+").unwrap());
static RE_SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static RE_INNER_EXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(mp3|m4a|aac|wav|ogg|flac|wma|opus|mp4|mkv|avi|mov|jpe?g|png|pdf|docx?)\s*$").unwrap());
static RE_EPISODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(الحلقة|حلقة|part|ep|episode)\s*\d+").unwrap());

/// مجلد كل فئة داخل المجلد المختار: المفتاح الداخلي ثم الاسم العربي الافتراضي
const CATEGORY_FOLDERS: [(&str, &str); 7] = [
    ("Music", "صوتيات"),
    ("Pictures", "صور"),
    ("Videos", "فيديو"),
    ("Documents", "مستندات"),
    ("Archives", "مضغوطات"),
    ("Installers", "مثبّتات"),
    ("Recordings", "تسجيلات"),
];

/// تُقسم السنة إلى مجلدات أشهر إذا تجاوز عدد ملفاتها هذا الحد (ثابت واحد، بلا خيار للمستخدم)
const YEAR_SPLIT_LIMIT: usize = 500;

/// مجلد النسخ المكررة للمراجعة: لا حذف أبداً، والتراجع يعيدها
pub const DUPLICATES_FOLDER: &str = "مكررات للمراجعة";

/// ملفات ترافق ملفاً رئيسياً: الترجمة مع الفيديو، وبيانات التعديل مع الصورة
const COMPANION_EXTENSIONS: [&str; 5] = ["srt", "ass", "vtt", "xmp", "aae"];

/// كلمات تدل على صاحب المقطع في نهاية اسم الملف (مثل: "محاضرة - الشيخ فلان")
pub const DEFAULT_SPEAKER_KEYWORDS: [&str; 4] = ["الشيخ", "دكتور", "فنان", "أدهم"];

/// إعدادات التنظيم، وتُحفظ كما هي في settings.json
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// تنظيف أسماء الملفات (حذف الأقواس والرموز)؛ عند false تبقى الأسماء الأصلية
    pub rename_files: bool,
    pub speaker_keywords: Vec<String>,
    /// كلمات تدل على مقاطع الذكاء الاصطناعي (اسم الأداة مثل gemini أو suno)
    pub ai_markers: Vec<String>,
    /// الملفات الموجودة داخل مجلدات فرعية تبقى كما هي (لا تُنقل ولا يُعاد تسميتها)؛
    /// فقط الملفات المتفرقة في المجلد المختار تُنظَّم. عند false تُفرَّغ كل المجلدات ويُعاد بناؤها.
    pub keep_existing_folders: bool,
    /// الفيديو المتفرق يُرتَّب في مجلدات سنوات داخل مجلد الفيديو (السنة من الاسم أو من بيانات الملف)
    pub videos_by_year: bool,
    /// مظهر الواجهة: "system" يتبع ويندوز، أو "light" أو "dark"
    pub appearance: String,
    /// لغة الواجهة: "ar" (عربي، من اليمين لليسار) أو "en"
    pub language: String,
    /// هل عُرضت شاشة الترحيب من قبل
    pub welcome_seen: bool,
    /// مجموعة «أسماء رديئة»: ملفات اسمه لا يدل عليها تُسمّى من مصدرها الموثوق
    pub rename_junk_names: bool,
    /// مجموعة «صور ومقاطع واتساب»
    pub rename_whatsapp_media: bool,
    /// مجموعة «لقطات الشاشة»
    pub rename_screenshots: bool,
    /// مجموعة «أسماء الكاميرا»
    pub rename_camera_names: bool,
    /// مجموعة «تسجيلات صوتية»
    pub rename_recordings: bool,
    /// مجموعة «مستندات لها عنوان داخلي»
    pub rename_documents_by_title: bool,
    /// مفاتيح الفئات: إيقاف فئة يترك ملفاتها في مكانها
    pub organize_pictures: bool,
    pub organize_videos: bool,
    pub organize_audio: bool,
    pub organize_documents: bool,
    pub organize_archives: bool,
    pub organize_installers: bool,
    pub organize_recordings: bool,
    /// نقل النسخ المكررة إلى «مكررات للمراجعة»
    pub move_duplicates: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            rename_files: true,
            speaker_keywords: DEFAULT_SPEAKER_KEYWORDS.iter().map(|k| k.to_string()).collect(),
            ai_markers: DEFAULT_AI_MARKERS.iter().map(|k| k.to_string()).collect(),
            keep_existing_folders: true,
            videos_by_year: true,
            appearance: "system".to_string(),
            language: "ar".to_string(),
            welcome_seen: false,
            rename_junk_names: true,
            rename_whatsapp_media: true,
            rename_screenshots: true,
            rename_camera_names: true,
            rename_recordings: true,
            rename_documents_by_title: true,
            organize_pictures: true,
            organize_videos: true,
            organize_audio: true,
            organize_documents: true,
            organize_archives: true,
            organize_installers: true,
            organize_recordings: true,
            move_duplicates: true,
        }
    }
}

impl Options {
    /// هل فئة الملفات هذه مفعّلة؟
    pub fn category_enabled(&self, category: &str) -> bool {
        match category {
            "Pictures" => self.organize_pictures,
            "Videos" => self.organize_videos,
            "Music" => self.organize_audio,
            "Documents" => self.organize_documents,
            "Archives" => self.organize_archives,
            "Installers" => self.organize_installers,
            "Recordings" => self.organize_recordings,
            _ => true,
        }
    }

    /// تعيين فئة من بطاقة الملخص
    pub fn set_category(&mut self, category: &str, on: bool) {
        match category {
            "Pictures" => self.organize_pictures = on,
            "Videos" => self.organize_videos = on,
            "Music" => self.organize_audio = on,
            "Documents" => self.organize_documents = on,
            "Archives" => self.organize_archives = on,
            "Installers" => self.organize_installers = on,
            "Recordings" => self.organize_recordings = on,
            _ => {}
        }
    }

    /// تعيين مجموعة تسمية من بطاقة الملخص
    pub fn set_naming_group(&mut self, group: NamingGroup, on: bool) {
        match group {
            NamingGroup::Junk => self.rename_junk_names = on,
            NamingGroup::Whatsapp => self.rename_whatsapp_media = on,
            NamingGroup::Screenshot => self.rename_screenshots = on,
            NamingGroup::Camera => self.rename_camera_names = on,
            NamingGroup::Recording => self.rename_recordings = on,
            NamingGroup::Document => self.rename_documents_by_title = on,
        }
    }

    /// هل مجموعة التسمية هذه مفعّلة؟
    pub fn naming_enabled(&self, group: NamingGroup) -> bool {
        match group {
            NamingGroup::Junk => self.rename_junk_names,
            NamingGroup::Whatsapp => self.rename_whatsapp_media,
            NamingGroup::Screenshot => self.rename_screenshots,
            NamingGroup::Camera => self.rename_camera_names,
            NamingGroup::Recording => self.rename_recordings,
            NamingGroup::Document => self.rename_documents_by_title,
        }
    }
}

/// نقل ملف واحد: من مكانه الأصلي إلى مجلد فئته داخل المجلد المختار
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlannedMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// بيان المجلد: سجل كتابة مسبقة داخل المجلد المرتَّب نفسه (`.array/history.json`).
/// يُكتب قبل تنفيذ أي عملية ويُعلَّم بعد نجاحها، فيبقى التراجع ممكنًا بعد حذف سجل AppData.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Journal {
    pub source: PathBuf,
    /// مجلدات أنشأها التنظيم (تُحذف عند التراجع إذا فرغت)
    #[serde(default)]
    pub created_dirs: Vec<PathBuf>,
    pub entries: Vec<JournalEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JournalEntry {
    pub from: PathBuf,
    pub to: PathBuf,
    /// true = نُقلت العملية فعلاً
    #[serde(default)]
    pub done: bool,
}

/// مسار مخزَّن وقت التنظيم → مكانه داخل `current` إن كان تحت `source` الأصلي.
/// المجلد قد يكون نُقل بعد التنظيم، فتُبنى المسارات نسبةً إلى مكانه الحالي.
pub fn rebased(current: &Path, source: &Path, p: &Path) -> PathBuf {
    p.strip_prefix(source).map(|r| current.join(r)).unwrap_or_else(|_| p.to_path_buf())
}

/// مجلد بيانات Array داخل المجلد المرتَّب
pub const JOURNAL_DIR: &str = ".array";

impl Journal {
    pub fn path(source: &Path) -> PathBuf {
        source.join(JOURNAL_DIR).join("history.json")
    }

    pub fn exists(source: &Path) -> bool {
        Self::path(source).is_file()
    }

    pub fn new(source: &Path, moves: &[PlannedMove], created_dirs: &[PathBuf]) -> Self {
        Self {
            source: source.to_path_buf(),
            created_dirs: created_dirs.to_vec(),
            entries: moves.iter().map(|m| JournalEntry { from: m.from.clone(), to: m.to.clone(), done: false }).collect(),
        }
    }

    /// عدد الملفات التي يمكن إرجاعها من هذا المكان (بعد نقل المجلد تُحسب نسبتًا إلى `current`)
    pub fn restorable(&self, current: &Path) -> usize {
        self.entries.iter().filter(|e| e.done && rebased(current, &self.source, &e.to).exists()).count()
    }

    /// يُعاد كتابة الملف كاملاً بعد كل عملية (بسيط ومقبول لحجم مجلد عادي؛
    /// لو صار عدد الملفات بالآلاف فالحل الإلحاقي سطر بسطر)
    pub fn save(&self) -> Result<(), String> {
        let path = Self::path(&self.source);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {}", tr("Could not write the record", "تعذّر كتابة البيان"), e))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // في ملف مؤقت ثم استبدال: انقطاع أثناء الكتابة لا يترك بيانًا نصف مكتوب
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text)
            .and_then(|_| fs::rename(&tmp, &path))
            .map_err(|e| format!("{}: {}", tr("Could not write the record", "تعذّر كتابة البيان"), e))
    }

    pub fn load(source: &Path) -> Option<Self> {
        serde_json::from_str(&fs::read_to_string(Self::path(source)).ok()?).ok()
    }
}

/// بطاقة في ملخص ما قبل التنفيذ: عدد + أمثلة «قبل ← بعد»
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub count: usize,
    /// أول خمسة أمثلة: (اسم الملف القديم، المسار الجديد نسبةً إلى المجلد المختار)
    pub examples: Vec<(String, String)>,
}

/// لماذا بقي ملف في مكانه
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftReason {
    /// فئته موقوفة من المفاتيح
    CategoryOff,
}

/// ما يلزم لإعادة قراءة أدلة ملف موسيقى من مكان آخر (محاكاة التشغيل التالي)
struct TrackInput {
    path: PathBuf,
    artist: String,
    title: String,
    speaker: Option<String>,
    candidate: String,
}

/// خطة التنظيم الكاملة قبل نقل أي ملف (تُعرض للمعاينة ثم تُنفَّذ)
pub struct Plan {
    pub source: PathBuf,
    pub moves: Vec<PlannedMove>,
    /// مجلدات ستُنشأ (غير موجودة الآن)؛ التراجع يحذفها إذا فرغت ولا يمس المجلدات الأصلية
    pub new_dirs: Vec<PathBuf>,
    /// ملفات موجودة أصلاً في مكانها الصحيح وباسمها الصحيح فلا تتحرك
    pub in_place: usize,
    /// ملفات داخل مجلدات المستخدم الموجودة تُركت كما هي (خيار keep_existing_folders)
    pub kept_in_folders: usize,
    /// عدد النسخ المكررة التي ستُنقل إلى «مكررات للمراجعة»
    pub duplicates: usize,
    /// ملخص كل فئة (المفتاح الداخلي: Pictures، Videos…)
    pub categories: Vec<(&'static str, Summary)>,
    /// ملخص كل مجموعة تسمية
    pub naming_groups: Vec<(NamingGroup, Summary)>,
    /// ملفات تُركت في مكانها مع السبب
    pub left: Vec<(PathBuf, LeftReason)>,
    /// ملخص الفئات الموقوفة (بلا مسار جديد في الأمثلة): تبقى بطاقاتها في المراجعة ليُعاد تشغيلها منها
    pub left_categories: Vec<(&'static str, Summary)>,
    /// مجلدات برامج أو مشاريع لم يُلمس أي شيء داخلها، مع السبب
    pub skipped: Vec<(PathBuf, String)>,
}

/// نتيجة التنفيذ أو التراجع
#[derive(Debug, Default)]
pub struct RunResult {
    pub done: Vec<PlannedMove>,
    pub failed: Vec<PlannedMove>,
    /// في التراجع: ملفات كانت في مكانها الأصلي أصلاً (تنظيم توقف قبل نقلها)
    pub unchanged: usize,
    /// تحذير لا يمنع النقل لكن يجب أن يعرفه المستخدم (مثل تعذّر كتابة بيان المجلد)
    pub warning: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileType {
    Audio,
    Image,
    Video,
    Document,
    Archive,
    /// مثبّت في جذر المجلد المختار فقط (.exe و.msi)
    Installer,
    Other,
}

struct RawFileInfo {
    path: PathBuf,
    category: String,
    /// رقم الملف في قائمة الأدلة الصوتية (للموسيقى فقط)
    track_index: Option<usize>,
    /// اسم الملف الجديد بدون الامتداد (منظَّف أو الأصلي حسب الإعدادات)
    new_stem: String,
    /// نوع الملف كما يهم التسمية
    kind: Kind,
    /// مجموعة التسمية؛ None يعني أن الاسم يبقى كما هو
    naming_group: Option<NamingGroup>,
    /// اسم من وسوم الصوت ("الفنان - العنوان") إن كانت الوسوم صالحة
    audio_tag_name: Option<String>,
    /// سياق من الاسم العام نفسه ("تسجيل صوتي") إن وُجد
    placeholder_context: Option<String>,
    extension: String,
    /// ملف ذكاء اصطناعي: وجهته مجلد الذكاء الاصطناعي مباشرة
    ai: bool,
}

/// نتيجة فحص «مكررات للمراجعة»: ما له توأم مطابق خارج المجلد، وما لا أصل له
pub struct DuplicateScan {
    /// ملفات لها توأم مطابق بايتًا ببايت خارج مجلد المراجعة
    pub movable: Vec<PathBuf>,
    /// ملفات بلا أصل خارج المجلد: لا تُلمس أبدًا
    pub orphans: Vec<PathBuf>,
    /// مجموع أحجام الملفات القابلة للنقل
    pub size: u64,
}

pub struct OrganizerEngine;

impl OrganizerEngine {
    pub fn get_file_type(ext: &str) -> FileType {
        match ext.to_lowercase().as_str() {
            "mp3" | "flac" | "m4a" | "m4b" | "wav" | "aac" | "ogg" | "wma" | "opus" | "aiff" | "aif" | "amr" => FileType::Audio,
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "heic" | "heif" | "tif" | "tiff" | "cr2" | "nef" | "arw" | "dng" => FileType::Image,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "3gp" | "mpg" | "mpeg" => FileType::Video,
            "pdf" | "docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt" | "odt" | "ods" | "odp" | "rtf" | "txt" | "epub" | "mobi" | "azw3" => {
                FileType::Document
            }
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => FileType::Archive,
            "exe" | "msi" => FileType::Installer,
            // أي نوع آخر (برامج، اختصارات، إعدادات، قواعد بيانات، ملفات غير معروفة) لا يُلمس أبداً
            _ => FileType::Other,
        }
    }

    pub(crate) fn clean_string(input: &str) -> String {
        let input = to_western_digits(&fix_mojibake(input));
        let mut cleaned = RE_NOISE.replace_all(&input, " ").to_string();
        cleaned = RE_PIPES.replace_all(&cleaned, " ").to_string();
        cleaned = RE_SPACES.replace_all(&cleaned, " ").to_string();
        // امتداد مكرر داخل الاسم: "أغنية.mp3 (1).mp3" → "أغنية"
        cleaned = RE_INNER_EXT.replace(cleaned.trim(), "").to_string();
        // شرطات ونقاط زائدة في البداية أو النهاية: "- وصية" → "وصية"
        cleaned = cleaned.trim_matches(|c: char| c == '-' || c == '.' || c.is_whitespace()).to_string();

        sanitize_filename(&cleaned)
    }

    /// مفتاح المقارنة: توحيد الحروف العربية وحالة الأحرف اللاتينية
    fn group_key(name: &str) -> String {
        normalize_arabic(name).to_lowercase()
    }

    /// كشف السلاسل والحلقات (مثل: الحلقة 19، حلقة 20...)
    fn is_episode(text: &str) -> bool {
        RE_EPISODE.is_match(text) || text.starts_with("الحلقة") || text.starts_with("حلقة")
    }

    /// استخراج المجموعات والسلاسل الذكي؛ keywords يجب أن تكون مطبَّعة بـ group_key
    fn extract_group_key(artist_raw: &str, title_raw: &str, keywords: &[String]) -> (String, String) {
        let clean_tit = Self::clean_string(title_raw);
        let series = ("سلسلة الحلقات".to_string(), Self::group_key("سلسلة الحلقات"));

        // اسم ملف مثل "الحلقة 19 - الشيخ فلان" يُقسم إلى فنان="الحلقة 19" وعنوان="الشيخ فلان"
        if Self::is_episode(artist_raw) {
            let norm_tit = Self::group_key(&clean_tit);
            if norm_tit.chars().count() > 3 {
                return (clean_tit, norm_tit);
            }
            return series;
        }

        let clean_art = if artist_raw.trim().is_empty() { String::new() } else { Self::clean_string(artist_raw) };
        let norm_art = Self::group_key(&clean_art);

        // إذا كان اسم الفنان موجوداً وصحيحاً (ليس كوداً أو مجهولاً)
        let is_valid_artist = norm_art != "single tracks"
            && norm_art != "unknown"
            && norm_art != "track"
            && norm_art.chars().count() > 2;

        if is_valid_artist {
            return (clean_art, norm_art);
        }

        if Self::is_episode(&clean_tit) {
            // البحث عن اسم الشيخ أو السلسلة في نهاية العنوان بعد الشرطة (-)
            if let Some(pos) = clean_tit.rfind('-') {
                let suffix = clean_tit[pos + 1..].trim();
                let norm_suf = Self::group_key(suffix);
                if norm_suf.chars().count() > 3 {
                    return (suffix.to_string(), norm_suf);
                }
            }
            return series;
        }

        // البحث عن أصحاب المقاطع في نهاية اسم الملف (المقارنة بعد التطبيع: أ ← ا)
        if let Some(pos) = clean_tit.rfind('-') {
            let suffix = clean_tit[pos + 1..].trim();
            let norm_suf = Self::group_key(suffix);
            if norm_suf.chars().count() > 3 && keywords.iter().any(|k| !k.is_empty() && norm_suf.contains(k.as_str())) {
                return (suffix.to_string(), norm_suf);
            }
        }

        ("Single Tracks".to_string(), "single tracks".to_string())
    }

    /// مجلد موجود يُضم إليه اسم «لقب + كلمة واحدة» (الشيخ الكملي ← سعيد الكملي).
    /// بشرط: الكلمة 4 أحرف فأكثر بعد التطبيع، وهي آخر كلمة في مجلد واحد فقط.
    /// لا ضم عند وجود مجلدين متطابقين، ولا إنشاء مجلد جديد بهذه القاعدة.
    fn speaker_folder(speaker: &str, keywords: &[String], existing: &[String]) -> Option<String> {
        let words: Vec<String> = speaker.split_whitespace().map(Self::group_key).filter(|w| !w.is_empty()).collect();
        // آخر كلمتين: لقب + كلمة واحدة، فتُقبل الأسماء الطويلة التي تنتهي بهذا النمط
        if words.len() < 2 {
            return None;
        }
        let (title, name) = (&words[words.len() - 2], &words[words.len() - 1]);
        // «للشيخ» و«الشيخ» لقب واحد
        let bare = |w: &str| w.trim_start_matches(['ل', 'ا']).to_string();
        if !keywords.iter().any(|k| bare(k) == bare(title)) || name.chars().count() < 4 {
            return None;
        }
        let mut matches = existing
            .iter()
            .filter(|dir| Self::group_key(dir.split_whitespace().last().unwrap_or_default()) == *name);
        let only = matches.next()?;
        matches.next().is_none().then(|| only.clone())
    }

    /// يكرر توزيع الموسيقى كأن الملفات نُقلت إلى مجلداتها، حتى لا يتغير التوزيع (4 مرات على الأكثر).
    /// التشغيل التالي يبدأ من الحالة المستقرة نفسها فلا يحرّك شيئًا.
    fn settle_assignments(
        inputs: &[TrackInput],
        mut assignments: Vec<Assignment>,
        existing: &[String],
        root: &Path,
        music_dir: &Path,
        keywords: &[String],
        options: &Options,
    ) -> Vec<Assignment> {
        let misc = grouping::misc_folder_name(existing);
        let ai = grouping::ai_folder_name(existing);
        let dir_of = |a: &Assignment| match a {
            Assignment::Folder(name) => name.clone(),
            Assignment::Misc => misc.clone(),
            Assignment::Ai => ai.clone(),
        };
        for _ in 0..4 {
            let mut dirs: Vec<String> = existing.iter().cloned().chain(assignments.iter().map(dir_of)).collect();
            dirs.sort();
            dirs.dedup();
            let tracks: Vec<Track> = inputs
                .iter()
                .zip(&assignments)
                .map(|(t, a)| {
                    let location = music_dir.join(dir_of(a)).join(t.path.file_name().unwrap_or_default());
                    grouping::read_track(&t.path, &location, root, music_dir, &t.artist, &t.title, t.speaker.as_deref(), &options.ai_markers)
                })
                .collect();
            let mut next = grouping::assign(&tracks, &dirs);
            for (i, t) in inputs.iter().enumerate() {
                if let Some(dir) = Self::speaker_folder(&t.candidate, keywords, &dirs) {
                    next[i] = Assignment::Folder(dir);
                }
            }
            if next == assignments {
                break;
            }
            assignments = next;
        }
        assignments
    }

    /// فحص ملفات «مكررات للمراجعة»: التوأم يُفحص لحظة الطلب — بالحجم ثم البصمة
    /// ثم مقارنة بايتًا ببايت. لا يُنقل شيء هنا ولا يُحذف.
    pub fn scan_review(source: &Path) -> DuplicateScan {
        let (outside, review_files) = Self::split_by_review(source);
        let mut scan = DuplicateScan { movable: Vec::new(), orphans: Vec::new(), size: 0 };
        for file in review_files {
            if Self::has_twin(&file, &outside) {
                scan.size += fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                scan.movable.push(file);
            } else {
                scan.orphans.push(file);
            }
        }
        scan
    }

    /// كل ملفات المجلد بلا البيان: غير الفارغة خارج المراجعة مجمّعة بالحجم، وملفات المراجعة
    fn split_by_review(source: &Path) -> (HashMap<u64, Vec<PathBuf>>, Vec<PathBuf>) {
        let review = source.join(DUPLICATES_FOLDER);
        let journal = source.join(JOURNAL_DIR);
        let mut outside: HashMap<u64, Vec<PathBuf>> = HashMap::new();
        let mut review_files: Vec<PathBuf> = Vec::new();
        for entry in WalkDir::new(source).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
            let path = entry.into_path();
            if path.starts_with(&journal) {
                continue;
            }
            if path.starts_with(&review) {
                review_files.push(path);
            } else if let Ok(meta) = fs::metadata(&path) {
                if meta.len() > 0 {
                    outside.entry(meta.len()).or_default().push(path);
                }
            }
        }
        (outside, review_files)
    }

    /// للملف توأم مطابق بايتًا ببايت بين `outside` (بالحجم ثم البصمة ثم المقارنة)
    fn has_twin(file: &Path, outside: &HashMap<u64, Vec<PathBuf>>) -> bool {
        let len = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        // ponytail: الملف الفارغ لا توأم له — لا محتوى يُقارن
        (len > 0).then(|| Self::digest(file)).flatten().is_some_and(|mine| {
            outside
                .get(&len)
                .is_some_and(|candidates| candidates.iter().any(|c| Self::digest(c) == Some(mine) && Self::same_bytes(file, c)))
        })
    }

    /// نقل الملفات إلى سلة المحذوفات (قابلة للاسترجاع). لا حذف نهائي في البرنامج.
    /// يرجع (عدد ما نُقل، أول خطأ): الفشل لا يُسقط عدّاد ما نُقل قبله ولا يوقف بقية الدفعة.
    pub fn trash_files(files: &[PathBuf]) -> (usize, Option<String>) {
        let mut moved = 0;
        let mut first_error = None;
        for file in files {
            match trash::delete(file) {
                Ok(()) => moved += 1,
                Err(e) => {
                    first_error.get_or_insert(format!("{} — {e}", file.display()));
                }
            }
        }
        (moved, first_error)
    }

    fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
        // fs::rename على ويندوز يستبدل الملف الموجود، فلا نكتب أبداً فوق ملف قائم
        if dst.exists() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "destination exists"));
        }
        if fs::rename(src, dst).is_ok() {
            return Ok(());
        }
        // النسخ ثم الحذف؛ `copy_new` يرفض هدفًا ظهر في الأثناء بدل أن يستبدله
        if let Err(e) = Self::copy_new(src, dst) {
            // لا يُحذف الهدف إن كان موجودًا من قبل (AlreadyExists) — ليس ملفنا
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                let _ = fs::remove_file(dst);
            }
            return Err(e);
        }
        fs::remove_file(src)
    }

    /// نسخ بلا استبدال: `create_new` يفشل إن كان الهدف موجودًا، بخلاف `fs::copy` الذي يمحوه.
    /// ponytail: النقل نفسه (`fs::rename`) ما زال يستبدل في سباق أضيق؛ يحتاج MoveFileExW لو أردت يقينًا.
    fn copy_new(src: &Path, dst: &Path) -> std::io::Result<()> {
        let mut input = fs::File::open(src)?;
        let mut output = fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
        std::io::copy(&mut input, &mut output)?;
        // النسخ ينشئ ملفًا بتاريخ اليوم، والتسمية تعتمد على تاريخ التعديل، فننقله كما يفعل fs::rename.
        // فشل ضبطه يُفشل النقل كله فيبقى الأصل مكانه، بدل نقل صامت يضيع معه التاريخ.
        let meta = input.metadata()?;
        let mut times = fs::FileTimes::new().set_modified(meta.modified()?);
        if let Ok(accessed) = meta.accessed() {
            times = times.set_accessed(accessed);
        }
        output.set_times(times)?;
        output.sync_all()
    }

    /// حذف المجلدات التي فرغت، صعوداً حتى المجلد المختار (ولا يُحذف هو أبداً).
    /// allowed يحدد أي مجلد يجوز حذفه، و remove_dir يرفض أي مجلد غير فارغ.
    fn remove_emptied_dirs<'a>(files: impl Iterator<Item = &'a PathBuf>, source_path: &Path, allowed: impl Fn(&Path) -> bool) {
        for file in files {
            let mut dir = file.parent();
            while let Some(d) = dir {
                if d == source_path || !d.starts_with(source_path) || !allowed(d) || fs::remove_dir(d).is_err() {
                    break;
                }
                dir = d.parent();
            }
        }
    }

    fn check_source(source_path: &Path) -> Result<(), String> {
        if !source_path.is_dir() {
            return Err(tr("The selected folder does not exist.", "المجلد المختار غير موجود.").to_string());
        }
        SafetyChecker::check_root(source_path)
    }

    /// أسماء مجلدات موجودة تُعتبر مجلد الفئة (تُقارن بعد التطبيع: حالة الأحرف والهمزات والتاء المربوطة)
    fn category_synonyms(category: &str) -> &'static [&'static str] {
        match category {
            "Music" => &["music", "songs", "audio", "موسيقى", "الموسيقى", "أغاني", "الأغاني", "صوتيات"],
            "Pictures" => &["pictures", "photos", "photo", "images", "image", "صور", "الصور", "صورة", "الصورة"],
            "Videos" => &["videos", "video", "movies", "فيديو", "فيديوهات", "الفيديو", "مقاطع فيديو", "أفلام"],
            "Documents" => &["documents", "docs", "مستندات", "المستندات", "وثائق"],
            "Installers" => &["installers", "setup", "مثبتات", "المثبتات", "مثبّتات"],
            "Recordings" => &["recordings", "voice recordings", "تسجيلات", "التسجيلات", "تسجيل صوتي"],
            _ => &["archives", "compressed", "أرشيف", "مضغوطات", "ملفات مضغوطة"],
        }
    }

    /// مجلد كل فئة داخل المجلد المختار: مجلد موجود يناسبها إن وُجد، وإلا مجلد جديد بالاسم العربي
    fn category_dirs(source_path: &Path) -> HashMap<&'static str, PathBuf> {
        let mut existing: Vec<(String, PathBuf)> = fs::read_dir(source_path)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && !SafetyChecker::is_hidden_or_system(&m)))
                    .filter(|e| !SafetyChecker::is_skipped_dir_name(&e.file_name().to_string_lossy()))
                    .filter(|e| SafetyChecker::program_folder(&e.path()).is_none())
                    .map(|e| (Self::group_key(e.file_name().to_string_lossy().trim()), e.path()))
                    .collect()
            })
            .unwrap_or_default();
        existing.sort();

        // المجلد المختار نفسه قد يكون مجلد فئة (مثل D:\Music): يُستخدم مباشرة بدل إنشاء Music داخله
        let root_key = Self::group_key(source_path.file_name().unwrap_or_default().to_string_lossy().trim());

        let mut dirs = HashMap::new();
        for (category, default_name) in CATEGORY_FOLDERS {
            let synonyms: Vec<String> = Self::category_synonyms(category).iter().map(|s| Self::group_key(s)).collect();
            if synonyms.contains(&root_key) {
                dirs.insert(category, source_path.to_path_buf());
                continue;
            }
            // الاسم الإنجليزي أولاً ثم بقية المرادفات بترتيبها
            let found = synonyms.iter().find_map(|syn| existing.iter().find(|(key, _)| key == syn).map(|(_, p)| p.clone()));
            let dir = found.unwrap_or_else(|| {
                let default = source_path.join(default_name);
                // اسم الفئة محجوز لملف أو لمجلد برنامج: نستخدم اسماً آخر بدل الكتابة داخله
                if default.exists() { source_path.join(format!("{default_name} (Array)")) } else { default }
            });
            dirs.insert(category, dir);
        }
        dirs
    }

    /// كل الملفات المعروفة الأنواع التي سيتم نقلها، ومجلدات البرامج والمشاريع التي تُركت مع السبب
    fn collect_files(source_path: &Path) -> (Vec<PathBuf>, Vec<(PathBuf, String)>) {
        let mut skipped: Vec<(PathBuf, String)> = Vec::new();

        // تخطّي المخفي وملفات النظام والروابط، ومجلدات البرامج والمشاريع بكل ما فيها
        let walker = WalkDir::new(source_path).into_iter().filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.metadata().map_or(true, |m| SafetyChecker::is_hidden_or_system(&m)) {
                return false;
            }
            if !e.file_type().is_dir() {
                return !SafetyChecker::is_album_art(&e.file_name().to_string_lossy());
            }
            if SafetyChecker::is_skipped_dir_name(&e.file_name().to_string_lossy()) {
                return false;
            }
            if let Some(kind) = SafetyChecker::program_folder(e.path()) {
                skipped.push((e.path().to_path_buf(), kind.reason()));
                return false;
            }
            true
        });

        let files = walker
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .filter(|e| {
                let Some(ext) = e.path().extension().and_then(|x| x.to_str()).map(|x| x.to_lowercase()) else {
                    return false;
                };
                match Self::get_file_type(&ext) {
                    // مرافق لملف رئيسي (ترجمة، بيانات تعديل) يُجمع ليُنقل معه
                    FileType::Other => COMPANION_EXTENSIONS.contains(&ext.as_str()),
                    // المثبّتات تُنقل من جذر المجلد المختار فقط، لا من المجلدات الفرعية
                    FileType::Installer => e.depth() == 1,
                    _ => true,
                }
            })
            .map(|e| e.into_path())
            .collect();
        (files, skipped)
    }

    /// حساب وجهة كل ملف بدون نقل أي شيء. كل الملفات في المجلدات الفرعية تُجمع ثم تُوزَّع
    /// على مجلدات الفئات داخل المجلد المختار نفسه (الموجودة أو الجديدة).
    #[cfg(test)]
    pub fn plan(source_path: &Path, options: &Options) -> Result<Plan, String> {
        Self::plan_with(source_path, options)
    }

    pub fn plan_with(source_path: &Path, options: &Options) -> Result<Plan, String> {
        Self::check_source(source_path)?;
        let keywords: Vec<String> = options.speaker_keywords.iter().map(|k| Self::group_key(k.trim())).collect();

        let (all_files, skipped) = Self::collect_files(source_path);
        let mut left: Vec<(PathBuf, LeftReason)> = Vec::new();
        let mut left_categories: Vec<(&'static str, Summary)> = Vec::new();
        // المرافق (ترجمة/بيانات تعديل/فيديو صورة حية) يُنقل مع رئيسيه لا وحده
        let (files, companions) = Self::split_packages(&all_files);
        let category_dirs = Self::category_dirs(source_path);
        let music_dir = &category_dirs["Music"];
        let mut raw_files: Vec<RawFileInfo> = Vec::new();
        let mut tracks: Vec<Track> = Vec::new();
        // مدخلات كل ملف موسيقى (بترتيب tracks) لإعادة قراءته في محاكاة التشغيل التالي
        let mut track_inputs: Vec<TrackInput> = Vec::new();
        // مجلدات الموسيقى الموجودة: الأسماء تُعاد استخدامها، ومنها يُختار مجلد الضم
        let existing_music_dirs: Vec<String> = fs::read_dir(music_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default();
        // وجهة الضم لكل ملف: «لقب + كلمة واحدة» يطابق مجلدًا موجودًا واحدًا
        let mut merge_dirs: HashMap<PathBuf, String> = HashMap::new();

        for path in files {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_string();
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
            let file_type = Self::get_file_type(&ext);
            let kind = Self::naming_kind(&file_type);
            let mut track_input: Option<TrackInput> = None;
            let (category, clean_name, track, audio_tag_name, ai) = match file_type {
                FileType::Audio => {
                    let (artist, title, tag_title) = Self::extract_audio_info(&path);
                    let clean = Self::best_name(&stem, tag_title.clone());
                    let tag_name = tag_title.clone().map(|t| Self::tag_name(&artist, &t));
                    // تسجيل صوتي اسمه لا يدل عليه: مجلد التسجيلات لا الموسيقى
                    let recording = naming::is_audio_recording(&stem)
                        || naming::naming_group(&path, &clean, Kind::Audio) == Some(NamingGroup::Recording);
                    if recording {
                        // «AI Music» يُفحص أولًا بعلامات الذكاء الاصطناعي: مجلد الذكاء الاصطناعي
                        let relative = path.strip_prefix(source_path).unwrap_or(&path).to_string_lossy().to_string();
                        let is_ai = grouping::contains_marker(&format!("{stem} {relative}"), &options.ai_markers);
                        (if is_ai { "Music" } else { "Recordings" }, clean, None, tag_name, is_ai)
                    } else {
                        let (speaker, speaker_key) = Self::extract_group_key(&artist, &title, &keywords);
                        // «الشيخ الكملي» يُضم إلى مجلد «سعيد الكملي» إن كان وحده المطابق؛
                        // وبلا فنان يُفحص الاسم نفسه («الشيخ الكملي.mp3»)
                        let candidate = if speaker_key == "single tracks" { title.clone() } else { speaker.clone() };
                        if let Some(dir) = Self::speaker_folder(&candidate, &keywords, &existing_music_dirs) {
                            merge_dirs.insert(path.clone(), dir);
                        }
                        let speaker = (speaker_key != "single tracks").then_some(speaker);
                        let track = grouping::read_track(&path, &path, source_path, music_dir, &artist, &title, speaker.as_deref(), &options.ai_markers);
                        track_input = Some(TrackInput { path: path.clone(), artist, title, speaker, candidate });
                        ("Music", clean, Some(track), tag_name, false)
                    }
                }
                other => {
                    let category = match other {
                        FileType::Image => "Pictures",
                        FileType::Video => "Videos",
                        FileType::Document => "Documents",
                        FileType::Installer => "Installers",
                        _ => "Archives",
                    };
                    (category, Self::clean_string(&stem), None, None, false)
                }
            };
            // فئة موقوفة: ملفاتها تبقى في مكانها مع السبب
            if !options.category_enabled(category) {
                left.push((path.clone(), LeftReason::CategoryOff));
                let at = left_categories.iter().position(|(k, _)| *k == category).unwrap_or_else(|| {
                    left_categories.push((category, Summary::default()));
                    left_categories.len() - 1
                });
                let summary = &mut left_categories[at].1;
                summary.count += 1;
                if summary.examples.len() < 5 {
                    summary.examples.push((path.file_name().unwrap_or_default().to_string_lossy().to_string(), String::new()));
                }
                continue;
            }
            // بدون إعادة تسمية يبقى الاسم والامتداد كما هما تماماً
            let (new_stem, extension) = if options.rename_files {
                (clean_name, ext.to_lowercase())
            } else {
                (stem, ext)
            };

            let naming_group = options.rename_files.then(|| naming::naming_group(&path, &new_stem, kind)).flatten();
            let placeholder_context = naming::placeholder_context(&new_stem);
            let track_index = track.map(|t| {
                tracks.push(t);
                track_inputs.extend(track_input.take());
                tracks.len() - 1
            });
            raw_files.push(RawFileInfo {
                path,
                category: category.to_string(),
                track_index,
                new_stem,
                kind,
                naming_group,
                audio_tag_name,
                placeholder_context,
                extension,
                ai,
            });
        }

        let mut assignments = grouping::assign(&tracks, &existing_music_dirs);
        // ملف ضمّه لقاعدة المتحدث يُنقل إلى المجلد الموجود المطابق
        for f in &raw_files {
            if let (Some(i), Some(dir)) = (f.track_index, merge_dirs.get(&f.path)) {
                assignments[i] = Assignment::Folder(dir.clone());
            }
        }
        // إعادة البناء تنقل كل ملف: التشغيل التالي سيرى المجلدات التي أنشأها هذا، فيُحاكى هنا حتى
        // يستقر القرار من التشغيل الأول (في وضع الاحتفاظ تبقى مجلدات المتحدثين ولا تُعاد قراءتها)
        if !options.keep_existing_folders {
            assignments = Self::settle_assignments(&track_inputs, assignments, &existing_music_dirs, source_path, music_dir, &keywords, options);
        }
        let misc_dir = music_dir.join(grouping::misc_folder_name(&existing_music_dirs));
        let ai_dir = music_dir.join(grouping::ai_folder_name(&existing_music_dirs));
        // مجلدات البرنامج (منوعات، ذكاء اصطناعي، تسجيلات) ليست تنظيماً للمستخدم إذا كان
        // البرنامج قد نظّم هذا الجذر من قبل (يوجد `.array`)؛ وإلا فهي مجلدات أنشأها المستخدم
        let program_dirs: Vec<PathBuf> = if source_path.join(JOURNAL_DIR).exists() {
            [misc_dir.clone(), ai_dir.clone(), category_dirs["Recordings"].clone()]
                .into_iter()
                .filter(|d| d != source_path)
                .collect()
        } else {
            Vec::new()
        };
        // مجلدات المستخدم الموجودة لا تُلمس: ملفاتها تبقى كما هي بالاسم والمكان
        let kept = |path: &Path| -> bool {
            let Ok(relative) = path.strip_prefix(source_path) else { return false };
            let mut parts = relative.components();
            let first = parts.next().map(|c| c.as_os_str().to_string_lossy().trim().to_lowercase());
            let inside_subfolder = parts.next().is_some();
            // مجلدات أنشأتها نسخ قديمة من البرنامج ليست تنظيماً للمستخدم
            // ومجلد المراجعة كذلك: ملفاته تُخطَّط كملفات عادية، ويعيدها
            // redirect_duplicates إليه فقط إن كان لها توأم خارجه
            inside_subfolder
                && !matches!(first.as_deref(), Some("single tracks" | "unknown" | "array_organized"))
                && first.as_deref() != Some(DUPLICATES_FOLDER)
                && !program_dirs.iter().any(|d| path.starts_with(d))
        };
        // معلومات كل ملف (فئة ومجموعة تسمية) لبناء بطاقات الملخص بعد حساب النقل
        let info_by_path: HashMap<PathBuf, (String, Option<NamingGroup>)> = raw_files
            .iter()
            .map(|f| (f.path.clone(), (f.category.clone(), f.naming_group)))
            .collect();
        let (raw_files, kept_files): (Vec<RawFileInfo>, Vec<RawFileInfo>) =
            raw_files.into_iter().partition(|f| !(options.keep_existing_folders && kept(&f.path)));
        let kept_in_folders = kept_files.len();

        // سنة كل صورة/فيديو/تسجيل (لاختيار المجلد فقط)، ثم عدّها لكل سنة لتقسيم الزائد إلى أشهر
        let folder_dates: Vec<Option<(i32, u32)>> = raw_files
            .iter()
            .map(|f| match f.category.as_str() {
                "Pictures" | "Videos" | "Recordings" => naming::folder_date(&f.path, f.kind),
                _ => None,
            })
            .collect();
        let mut year_counts: HashMap<(String, i32), usize> = HashMap::new();
        for (f, date) in raw_files.iter().zip(&folder_dates) {
            if let Some((year, _)) = date {
                *year_counts.entry((f.category.clone(), *year)).or_default() += 1;
            }
        }
        // السنوات الزائدة على الحد تُقسم إلى أشهر
        let split_years: HashSet<(String, i32)> = year_counts
            .iter()
            .filter(|(_, count)| **count > YEAR_SPLIT_LIMIT)
            .map(|((category, year), _)| (category.clone(), *year))
            .collect();
        let existing_years: HashMap<&str, Vec<String>> = ["Pictures", "Videos", "Recordings"]
            .into_iter()
            .map(|category| {
                let names = fs::read_dir(&category_dirs[category])
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                (category, names)
            })
            .collect();

        let targeted: Vec<(RawFileInfo, PathBuf)> = raw_files
            .into_iter()
            .zip(folder_dates)
            .map(|(mut f, date)| {
                let dir = if f.ai {
                    ai_dir.clone()
                } else {
                    match f.track_index.map(|i| &assignments[i]) {
                    Some(Assignment::Folder(name)) => music_dir.join(name),
                    Some(Assignment::Ai) => ai_dir.clone(),
                    Some(Assignment::Misc) => misc_dir.clone(),
                        None => match f.category.as_str() {
                            "Pictures" | "Recordings" => Self::year_dir(&category_dirs[f.category.as_str()], &existing_years, &split_years, date, f.category.as_str()),
                            "Videos" if options.videos_by_year => Self::year_dir(&category_dirs["Videos"], &existing_years, &split_years, date, "Videos"),
                            // المستندات تُقسم فرعياً بنوعها
                            "Documents" => category_dirs["Documents"].join(Self::document_folder(&f.extension)),
                            other => category_dirs[other].clone(),
                        },
                    }
                };
                if let Some(name) = Self::trusted_name(&f, options) {
                    f.new_stem = name;
                }
                (f, dir)
            })
            .collect();

        let (mut moves, in_place, finals, duplicates) = Self::plan_moves(targeted, source_path, options.move_duplicates);
        // المرافق يتبع رئيسيه: نفس المجلد ونفس الاسم الجديد
        let mut reserved: HashSet<String> = moves.iter().map(|m| m.to.to_string_lossy().to_lowercase()).collect();
        for (companion, master) in companions {
            let Some(dest) = finals.get(&master) else { continue };
            let raw_ext = companion.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
            let ext = if options.rename_files { raw_ext.to_lowercase() } else { raw_ext };
            let target = Self::free_path(&dest.with_extension(ext), &mut reserved);
            if target.to_string_lossy().to_lowercase() != companion.to_string_lossy().to_lowercase() {
                moves.push(PlannedMove { from: companion, to: target });
            }
        }

        // المجلدات غير الموجودة التي سيُنشئها التنفيذ
        let mut new_dirs: Vec<PathBuf> = Vec::new();
        for m in &moves {
            let mut dir = m.to.parent();
            while let Some(d) = dir {
                if d == source_path || !d.starts_with(source_path) || d.exists() || new_dirs.iter().any(|n| n == d) {
                    break;
                }
                new_dirs.push(d.to_path_buf());
                dir = d.parent();
            }
        }
        new_dirs.sort();

        // ملخص البطاقات: عدد وأمثلة «قبل ← بعد» لكل فئة ولكل مجموعة تسمية
        let mut categories: Vec<(&'static str, Summary)> = Vec::new();
        let mut naming_groups: Vec<(NamingGroup, Summary)> = Vec::new();
        for m in &moves {
            let Some(info) = info_by_path.get(&m.from) else { continue };
            let example = (
                m.from.file_name().unwrap_or_default().to_string_lossy().to_string(),
                m.to.strip_prefix(source_path).unwrap_or(&m.to).display().to_string(),
            );
            let key = match info.0.as_str() {
                "Pictures" => "Pictures",
                "Videos" => "Videos",
                "Music" => "Music",
                "Documents" => "Documents",
                "Archives" => "Archives",
                "Installers" => "Installers",
                "Recordings" => "Recordings",
                _ => "Other",
            };
            let entry = match categories.iter_mut().find(|(k, _)| *k == key) {
                Some((_, summary)) => summary,
                None => {
                    categories.push((key, Summary::default()));
                    &mut categories.last_mut().unwrap().1
                }
            };
            entry.count += 1;
            if entry.examples.len() < 5 {
                entry.examples.push(example.clone());
            }
            if let Some(group) = info.1 {
                let group_entry = match naming_groups.iter_mut().find(|(g, _)| *g == group) {
                    Some((_, summary)) => summary,
                    None => {
                        naming_groups.push((group, Summary::default()));
                        &mut naming_groups.last_mut().unwrap().1
                    }
                };
                group_entry.count += 1;
                if group_entry.examples.len() < 5 {
                    group_entry.examples.push(example);
                }
            }
        }

        // ترتيب ثابت للبطاقات كما في الواجهة
        let order = ["Pictures", "Videos", "Music", "Documents", "Archives", "Installers", "Recordings"];
        categories.sort_by_key(|(k, _)| order.iter().position(|o| o == k).unwrap_or(order.len()));
        naming_groups.sort_by_key(|(g, _)| format!("{g:?}"));

        Ok(Plan {
            source: source_path.to_path_buf(),
            moves,
            new_dirs,
            in_place,
            kept_in_folders,
            duplicates,
            categories,
            naming_groups,
            left,
            left_categories,
            skipped,
        })
    }

    /// مجلد السنة داخل الفئة: يُعاد استخدام مجلد سنة موجود، ويُقسَّم إلى أشهر
    /// إذا تجاوزت السنة الحد الثابت (بلا خيار للمستخدم)
    fn year_dir(
        category_dir: &Path,
        existing: &HashMap<&str, Vec<String>>,
        split_years: &HashSet<(String, i32)>,
        date: Option<(i32, u32)>,
        category: &str,
    ) -> PathBuf {
        let Some((year, month)) = date else { return category_dir.to_path_buf() };
        let names = existing.get(category).map(|v| v.as_slice()).unwrap_or(&[]);
        let dir = category_dir.join(video::year_folder_name(year, names));
        if split_years.contains(&(category.to_string(), year)) {
            return dir.join(format!("{month:02}"));
        }
        dir
    }

    /// مجلد المستند بحسب نوعه
    fn document_folder(ext: &str) -> &'static str {
        match ext.to_lowercase().as_str() {
            "pdf" => "PDF",
            "doc" | "docx" | "rtf" | "odt" => "Word",
            "xls" | "xlsx" | "ods" => "Excel",
            "ppt" | "pptx" | "odp" => "عروض",
            "epub" | "mobi" | "azw3" => "كتب إلكترونية",
            _ => "نصوص",
        }
    }

    /// فصل الملفات الرئيسية عن مرافقاتها: الترجمة مع الفيديو، وبيانات التعديل مع الصورة،
    /// وفيديو الصورة الحية (.mov) مع صورة heic. المرافق بلا رئيسي يبقى مكانه ولا يُجمع.
    fn split_packages(files: &[PathBuf]) -> (Vec<PathBuf>, Vec<(PathBuf, PathBuf)>) {
        let key = |p: &Path| -> Option<(PathBuf, String)> {
            Some((p.parent()?.to_path_buf(), p.file_stem()?.to_string_lossy().to_lowercase()))
        };
        let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut by_key: HashMap<(PathBuf, String), Vec<&PathBuf>> = HashMap::new();
        for path in files {
            if let Some(k) = key(path) {
                by_key.entry(k).or_default().push(path);
            }
        }

        let mut masters = Vec::new();
        let mut companions = Vec::new();
        for path in files {
            let e = ext(path);
            let siblings = key(path).and_then(|k| by_key.get(&k).cloned()).unwrap_or_default();
            let find = |wanted: FileType| -> Option<PathBuf> {
                siblings.iter().find(|s| Self::get_file_type(&ext(s)) == wanted).map(|s| (*s).clone())
            };
            // صورة حية: فيديو الصورة الحية بصورة heic بنفس الاسم
            let live_photo = || siblings.iter().find(|s| matches!(ext(s).as_str(), "heic" | "heif")).map(|s| (*s).clone());
            let is_companion_ext = COMPANION_EXTENSIONS.contains(&e.as_str());
            let master = match e.as_str() {
                "srt" | "ass" | "vtt" => find(FileType::Video),
                "xmp" | "aae" => find(FileType::Image),
                "mov" | "m4v" => live_photo(),
                _ => None,
            };
            match master {
                Some(m) => companions.push((path.clone(), m)),
                // مرافق بلا رئيسي: يبقى مكانه ولا يُنقل
                None if is_companion_ext => {}
                None => masters.push(path.clone()),
            }
        }
        (masters, companions)
    }

    /// مسار غير مستعمل (لا ملف عليه ولا محجوز في الخطة) بلاحقة (2) فما بعد
    fn free_path(path: &Path, reserved: &mut HashSet<String>) -> PathBuf {
        let lower = |p: &Path| p.to_string_lossy().to_lowercase();
        if !path.exists() && !reserved.contains(&lower(path)) {
            reserved.insert(lower(path));
            return path.to_path_buf();
        }
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let ext = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut n = 2;
        loop {
            let candidate = if ext.is_empty() {
                dir.join(format!("{stem} ({n})"))
            } else {
                dir.join(format!("{stem} ({n}).{ext}"))
            };
            if !candidate.exists() && !reserved.contains(&lower(&candidate)) {
                reserved.insert(lower(&candidate));
                return candidate;
            }
            n += 1;
        }
    }

    pub fn execute(plan: &Plan, progress: &AtomicUsize) -> RunResult {
        let mut result = RunResult::default();
        // البيان يُكتب قبل أول عملية: لو انقطع التنفيذ يُعرف ما تحرّك وما لم يتحرك
        let mut journal = Journal::new(&plan.source, &plan.moves, &plan.new_dirs);
        // فشل الكتابة لا يوقف النقل (سجل AppData مكتوب قبل التنفيذ) لكنه يُبلَّغ للمستخدم
        if let Err(e) = journal.save() {
            result.warning = Some(e);
        }
        let lower = |p: &Path| p.to_string_lossy().to_lowercase();
        // أهداف تطابق مصادر أخرى تعني تبديلاً (photo.jpg ↔ photo (1).jpg):
        // تُنقل هذه الملفات أولاً إلى اسم مؤقت ثم إلى هدفها، فلا يتبادل ملفان اسميهما.
        let sources: HashSet<String> = plan.moves.iter().map(|m| lower(&m.from)).collect();
        let mut staged: Vec<(PlannedMove, PathBuf)> = Vec::new();
        for m in &plan.moves {
            let needs_temp = sources.contains(&lower(&m.to)) && m.to.exists();
            let src = if needs_temp {
                let tmp = Self::temp_name(&m.from);
                if Self::move_file(&m.from, &tmp).is_ok() { tmp } else { m.from.clone() }
            } else {
                m.from.clone()
            };
            staged.push((m.clone(), src));
        }
        for (m, src) in staged {
            let ok = m.to.parent().is_some_and(|dir| fs::create_dir_all(dir).is_ok()) && Self::move_file(&src, &m.to).is_ok();
            if ok {
                if let Some(entry) = journal.entries.iter_mut().find(|e| e.from == m.from && e.to == m.to) {
                    entry.done = true;
                }
                if let Err(e) = journal.save() {
                    // بعد نقل ناجح: النقل محفوظ في سجل AppData، والتحذير يكفي
                    result.warning.get_or_insert(e);
                }
                result.done.push(m.clone());
            } else {
                // فشل: أعِد الملف من الاسم المؤقت إلى مكانه الأصلي
                if src != m.from {
                    let _ = Self::move_file(&src, &m.from);
                }
                result.failed.push(m.clone());
            }
            progress.fetch_add(1, Ordering::Relaxed);
        }
        Self::remove_emptied_dirs(result.done.iter().map(|m| &m.from), &plan.source, |_| true);
        result
    }

    /// اسم مؤقت بجانب الملف لكسر التبديل بين اسمين
    fn temp_name(path: &Path) -> PathBuf {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        path.with_file_name(format!(".{name}.arraytmp"))
    }

    /// إرجاع الملفات إلى أماكنها الأصلية. لا يكتب فوق أي ملف موجود.
    /// يُحذف بعدها فقط ما أنشأه التنظيم من مجلدات (created_dirs) إذا فرغ؛ المجلدات الأصلية تبقى.
    pub fn undo(moves: &[PlannedMove], source_path: &Path, created_dirs: &[PathBuf], progress: &AtomicUsize) -> RunResult {
        let mut result = RunResult::default();
        for m in moves.iter().rev() {
            progress.fetch_add(1, Ordering::Relaxed);
            if !m.to.exists() && m.from.exists() {
                // لم يُنقل أصلاً (تنظيم توقف في المنتصف) أو أُرجع في تراجع سابق
                result.unchanged += 1;
                continue;
            }
            let ok = m.from.parent().is_some_and(|dir| fs::create_dir_all(dir).is_ok()) && Self::move_file(&m.to, &m.from).is_ok();
            if ok { result.done.push(m.clone()) } else { result.failed.push(m.clone()) }
        }
        Self::remove_emptied_dirs(result.done.iter().map(|m| &m.to), source_path, |d| created_dirs.iter().any(|c| c == d));
        result
    }

    /// هل يوجد في المجلد بيان تنظيم سابق؟
    pub fn has_journal(source_path: &Path) -> bool {
        Journal::exists(source_path)
    }

    /// تراجع من البيان وحده: يعمل بعد حذف سجل AppData أو إعادة تثبيت البرنامج.
    /// يعيد فقط ما نُقل فعلاً ولا يكتب فوق أي ملف.
    pub fn undo_from_journal(source_path: &Path, progress: &AtomicUsize) -> Option<RunResult> {
        let mut journal = Journal::load(source_path)?;
        // المسارات في البيان مطلقة؛ تُعاد بناؤها نسبةً إلى المجلد الحالي فيعمل التراجع بعد نقله
        let source = journal.source.clone();
        let at = |p: &Path| rebased(source_path, &source, p);
        let moves: Vec<PlannedMove> = journal
            .entries
            .iter()
            // نقل وقع بعد آخر حفظ للبيان (قبل `journal.save`) لا يزال done=false
            .filter(|e| e.done || (at(&e.to).exists() && !at(&e.from).exists()))
            .map(|e| PlannedMove { from: at(&e.from), to: at(&e.to) })
            .collect();
        if moves.is_empty() {
            return Some(RunResult::default());
        }
        let created_dirs: Vec<PathBuf> = journal.created_dirs.iter().map(|d| at(d)).collect();
        let mut result = Self::undo(&moves, source_path, &created_dirs, progress);
        // ما أُرجع يُعلَّم غير منقول، وما فشل يبقى معلَّمًا لإعادة المحاولة
        let failed: HashSet<PathBuf> = result.failed.iter().map(|m| m.to.clone()).collect();
        for entry in journal.entries.iter_mut().filter(|e| e.done) {
            if !failed.contains(&at(&entry.to)) {
                entry.done = false;
            }
        }
        // الحفظ التالي يكتب البيان في مكان المجلد الجديد لا القديم
        journal.source = source_path.to_path_buf();
        if let Err(e) = journal.save() {
            result.warning = Some(e);
        }
        Some(result)
    }

    /// يرجع (الفنان، العنوان للتجميع، عنوان الوسوم المنظَّف إن كان صالحاً اسماً للملف)
    fn extract_audio_info(file_path: &Path) -> (String, String, Option<String>) {
        let raw_stem = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("Track");
        let mut artist = "".to_string();
        let mut title = raw_stem.to_string();
        let mut tag_title = None;

        if let Ok(tagged_file) = Probe::open(file_path).and_then(|p| p.read()) {
            if let Some(tag) = tagged_file.primary_tag().or_else(|| tagged_file.first_tag()) {
                if let Some(a) = tag.artist() {
                    let a_trim = fix_mojibake(a.trim());
                    if !a_trim.is_empty() && !a_trim.to_lowercase().contains("unknown") && !a_trim.starts_with("AUD-") && !looks_garbled(&a_trim) {
                        artist = a_trim;
                    }
                }
                if let Some(t) = tag.title() {
                    let t = fix_mojibake(t.trim());
                    // عنوان مشوّه بترميز خاطئ لا يُستخدم أبداً بدل اسم ملف سليم
                    if !t.is_empty() && !looks_garbled(&t) {
                        title = t.clone();
                        tag_title = Some(Self::clean_string(&t));
                    }
                }
            }
        }

        if artist.is_empty() && raw_stem.contains('-') {
            let parts: Vec<&str> = raw_stem.splitn(2, '-').collect();
            if parts.len() == 2 {
                artist = parts[0].trim().to_string();
                title = parts[1].trim().to_string();
            }
        }

        // الفنان يبقى خاماً (وفارغاً إن لم يوجد)؛ يُنظَّف في extract_group_key
        let clean_tit = Self::clean_string(&title);

        (artist, if clean_tit.is_empty() { "Audio Track".to_string() } else { clean_tit }, tag_title)
    }

    /// الاسم الجديد: الأغنى بالمعلومات بين اسم الملف وعنوان الوسوم، حتى لا يضيع جزء من الاسم
    /// ("YouTube (1)" ← عنوان الوسوم الكامل، و"محاضرة - الشيخ - الحلقة 20" يبقى كاملاً)
    fn best_name(stem: &str, tag_title: Option<String>) -> String {
        let from_file = Self::clean_string(stem);
        let letters = |s: &str| s.chars().filter(|c| c.is_alphabetic()).count();
        match tag_title {
            Some(t) if letters(&t) > letters(&from_file) => t,
            _ => from_file,
        }
    }

    /// نوع التسمية المقابل لنوع الملف
    fn naming_kind(file_type: &FileType) -> Kind {
        match file_type {
            FileType::Image => Kind::Image,
            FileType::Video => Kind::Video,
            FileType::Audio => Kind::Audio,
            FileType::Document => Kind::Document,
            FileType::Archive | FileType::Installer | FileType::Other => Kind::Other,
        }
    }

    /// اسم من وسوم الصوت: "الفنان - العنوان"، والفنان يُرفض إن كان مجهولاً أو كوداً
    fn tag_name(artist: &str, title: &str) -> String {
        let title = Self::clean_string(title);
        let artist = Self::clean_string(artist);
        let artist_ok = !artist.is_empty()
            && !artist.to_lowercase().contains("unknown")
            && !naming::is_junk_name(&artist);
        if artist_ok { format!("{artist} - {title}") } else { title }
    }

    /// الاسم الجديد من مصدر موثوق فقط؛ None يعني أن الاسم يبقى كما هو.
    /// لا مصدر ← لا تسمية، وتاريخ آخر تعديل ليس مصدراً.
    fn trusted_name(f: &RawFileInfo, options: &Options) -> Option<String> {
        let group = f.naming_group.filter(|g| options.naming_enabled(*g))?;
        let name = match f.kind {
            Kind::Document => naming::document_title(&f.path)?,
            Kind::Audio => match f.audio_tag_name.as_deref().filter(|t| !naming::is_junk_name(t)) {
                Some(tag_name) => tag_name.to_string(),
                None => {
                    let (date, _) = naming::trusted_date(&f.path, Kind::Audio)?;
                    let word = f.placeholder_context.clone().unwrap_or_else(|| "تسجيل صوتي".to_string());
                    naming::join_name(&date, Some(&word))
                }
            },
            _ => {
                let (date, _) = naming::trusted_date(&f.path, f.kind)?;
                let tag = match group {
                    NamingGroup::Whatsapp => Some("واتساب".to_string()),
                    NamingGroup::Screenshot => Some("لقطة شاشة".to_string()),
                    // أسماء الكاميرا تحتفظ برقمها الأصلي
                    NamingGroup::Camera => f.path.file_stem().map(|s| s.to_string_lossy().to_string()),
                    _ => None,
                };
                naming::join_name(&date, tag.as_deref())
            }
        };
        let clean = match f.kind {
            Kind::Document | Kind::Audio => Self::clean_string(&name),
            _ => sanitize_filename(&name),
        };
        (!clean.is_empty()).then_some(clean)
    }

    /// يرجع (عمليات النقل، عدد الملفات الموجودة أصلاً في مكانها الصحيح، مكان كل ملف بعد التنفيذ،
    /// عدد المكررات التي أُرسلت للمراجعة)
    fn plan_moves(
        mut files: Vec<(RawFileInfo, PathBuf)>,
        source_path: &Path,
        move_duplicates: bool,
    ) -> (Vec<PlannedMove>, usize, HashMap<PathBuf, PathBuf>, usize) {
        let duplicates = if move_duplicates { Self::redirect_duplicates(&mut files, source_path) } else { 0 };
        // أسماء محجوزة داخل الخطة نفسها (بأحرف صغيرة لأن أسماء ويندوز لا تفرّق بين الحالة)
        let mut reserved: HashSet<String> = HashSet::new();
        let mut moves = Vec::new();
        let mut in_place = 0;
        let mut finals: HashMap<PathBuf, PathBuf> = HashMap::new();
        let lower = |p: &Path| p.to_string_lossy().to_lowercase();

        for (f, target_dir) in files {
            // تجنب تكرار أسماء الملفات المتشابهة (الموجودة فعلاً أو المحجوزة في الخطة)؛
            // إذا كانت الوجهة هي مكان الملف نفسه فهو في مكانه الصحيح ولا يتحرك
            let source_key = lower(&f.path);
            // ponytail: ملف في مجلده الصحيح يحمل «الاسم» أو «الاسم (رقم)» لا يُعاد ترقيمه؛ بلا هذا السطر
            // ينتقل الفراغ في السلسلة خطوة كل تشغيل (المستندات المسجلة تتحرك إلى ما لا نهاية)
            let own_name = f.path.parent() == Some(target_dir.as_path()) && {
                let cur = f.path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let numbered = cur
                    .strip_prefix(f.new_stem.as_str())
                    .and_then(|r| r.strip_prefix(" ("))
                    .and_then(|r| r.strip_suffix(')'));
                cur.eq_ignore_ascii_case(&f.new_stem)
                    || numbered.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            };
            let mut dest_path = if own_name { f.path.clone() } else { target_dir.join(format!("{}.{}", f.new_stem, f.extension)) };
            let mut counter = 1;
            if !own_name {
                while lower(&dest_path) != source_key && (dest_path.exists() || reserved.contains(&lower(&dest_path))) {
                    dest_path = target_dir.join(format!("{} ({}).{}", f.new_stem, counter, f.extension));
                    counter += 1;
                }
            }
            reserved.insert(lower(&dest_path));

            if lower(&dest_path) == source_key {
                in_place += 1;
            } else {
                moves.push(PlannedMove { from: f.path.clone(), to: dest_path.clone() });
            }
            finals.insert(f.path, dest_path);
        }

        (moves, in_place, finals, duplicates)
    }

    /// المكررات: تجميع بالحجم أولاً، ثم بصمة المحتوى للأحجام المتساوية فقط،
    /// ثم داخل كل مجموعة محتوى واحدة يُختار الأصل: الأقدم تاريخًا، وعند التساوي
    /// الاسم الأوضح (غير الرديء وبلا لاحقة «(1)»). الباقي إلى «مكررات للمراجعة». لا حذف.
    fn redirect_duplicates(files: &mut [(RawFileInfo, PathBuf)], source_path: &Path) -> usize {
        let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
        for (i, (f, _)) in files.iter().enumerate() {
            // الملف الفارغ ليس نسخة مكررة: كل الملفات الفارغة متطابقة بلا معنى
            if let Ok(meta) = fs::metadata(&f.path) {
                if meta.is_file() && meta.len() > 0 {
                    by_size.entry(meta.len()).or_default().push(i);
                }
            }
        }
        let review_dir = source_path.join(DUPLICATES_FOLDER);
        let in_review = |p: &Path| p.starts_with(&review_dir);
        let mut count = 0;
        // ملفات الشجرة كلها خارج المراجعة، تُقرأ مرة واحدة عند أول حاجة فقط
        let mut elsewhere: Option<HashMap<u64, Vec<PathBuf>>> = None;
        for indices in by_size.values().filter(|v| v.len() > 1) {
            let mut by_digest: HashMap<u64, Vec<usize>> = HashMap::new();
            for &i in indices {
                if let Some(digest) = Self::digest(&files[i].0.path) {
                    by_digest.entry(digest).or_default().push(i);
                }
            }
            for group in by_digest.values().filter(|v| v.len() > 1) {
                // البصمة قد تتصادم: التطابق يُؤكَّد بمقارنة بايت ببايت قبل أي نقل
                for same in Self::same_content_groups(files, group) {
                    // ملف داخل «مكررات للمراجعة» ليس أصلًا أبدًا
                    let outside: Vec<usize> = same.iter().copied().filter(|&i| !in_review(&files[i].0.path)).collect();
                    if outside.is_empty() {
                        // أصلها قد يكون في مجلد لا يُجمع (مجلد أبقاه المستخدم): تبقى كلها في المراجعة
                        let others = elsewhere.get_or_insert_with(|| Self::split_by_review(source_path).0);
                        if Self::has_twin(&files[same[0]].0.path, others) {
                            for &i in &same {
                                files[i].1 = review_dir.clone();
                            }
                            continue;
                        }
                        // كل النسخ داخل المراجعة وبلا أصل في أي مكان: أفضلها يعود لفئته أصلًا والباقية
                        // تبقى، وإلا عادت كلها ثم رجعت للمراجعة في التشغيل التالي
                        for i in Self::rank_copies(files, &same) {
                            files[i].1 = review_dir.clone();
                            count += 1;
                        }
                        continue;
                    }
                    for i in Self::rank_copies(files, &outside) {
                        files[i].1 = review_dir.clone();
                        count += 1;
                    }
                    // النسخ التي لها توأم خارج المراجعة تبقى فيه
                    let inside: Vec<usize> = same.iter().copied().filter(|&i| in_review(&files[i].0.path)).collect();
                    for i in inside {
                        files[i].1 = review_dir.clone();
                    }
                }
            }
        }
        count
    }

    /// تقسيم مجموعة بصمة واحدة إلى مجموعات متطابقة فعلًا بايتًا ببايت
    fn same_content_groups(files: &[(RawFileInfo, PathBuf)], group: &[usize]) -> Vec<Vec<usize>> {
        let mut same: Vec<Vec<usize>> = Vec::new();
        for &i in group {
            match same.iter_mut().find(|g| Self::same_bytes(&files[g[0]].0.path, &files[i].0.path)) {
                Some(g) => g.push(i),
                None => same.push(vec![i]),
            }
        }
        same
    }

    /// مقارنة ملفين بايتًا ببايت (بعد تساوي الحجم والبصمة)
    fn same_bytes(a: &Path, b: &Path) -> bool {
        use std::io::Read;
        let (Ok(mut fa), Ok(mut fb)) = (fs::File::open(a), fs::File::open(b)) else { return false };
        let mut ba = [0u8; 64 * 1024];
        let mut bb = [0u8; 64 * 1024];
        loop {
            let (na, nb) = match (fa.read(&mut ba), fb.read(&mut bb)) {
                (Ok(na), Ok(nb)) => (na, nb),
                _ => return false,
            };
            if na != nb || ba[..na] != bb[..nb] {
                return false;
            }
            if na == 0 {
                return true;
            }
        }
    }

    /// «الاسم المرقّم»: نسخة صنعها ويندوز عند تكرار الاسم — تنتهي بـ(رقم)
    fn is_numbered(stem: &str) -> bool {
        stem.strip_suffix(')')
            .and_then(|s| s.rsplit_once('('))
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }

    /// ترتيب نسخ متطابقة المحتوى: يرجّع النسخ التي تُنقل للمراجعة (كل ما عدا الأصل)
    fn rank_copies(files: &[(RawFileInfo, PathBuf)], group: &[usize]) -> Vec<usize> {
        let mut ranked: Vec<(u64, bool, bool, String, usize)> = group
            .iter()
            .map(|&i| {
                let path = &files[i].0.path;
                let stamp = fs::metadata(path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(u64::MAX);
                let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let vague = naming::is_junk_name(&stem);
                let numbered = Self::is_numbered(&stem);
                (stamp, vague, numbered, stem, i)
            })
            .collect();
        ranked.sort();
        ranked.into_iter().skip(1).map(|(_, _, _, _, i)| i).collect()
    }

    /// بصمة محتوى الملف (SipHash-1-3، 64 بت). تُحسب للأحجام المتساوية فقط.
    /// ponytail: تصادم نظري 1 من 2^64؛ لو احتجت يقينًا بايتًا ببايت فقارن الملفين مباشرة.
    fn digest(path: &Path) -> Option<u64> {
        use std::hash::Hasher;
        use std::io::Read;
        let mut file = fs::File::open(path).ok()?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                return Some(hasher.finish());
            }
            hasher.write(&buf[..n]);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// وضع إعادة البناء: تُفرَّغ المجلدات الفرعية ويُعاد تنظيمها
    fn rebuild() -> Options {
        Options { keep_existing_folders: false, ..Options::default() }
    }

    fn keywords() -> Vec<String> {
        DEFAULT_SPEAKER_KEYWORDS.iter().map(|k| OrganizerEngine::group_key(k)).collect()
    }

    fn group(artist: &str, title: &str) -> (String, String) {
        OrganizerEngine::extract_group_key(artist, title, &keywords())
    }

    fn group_of(file_name: &str) -> String {
        let (artist, title, _) = OrganizerEngine::extract_audio_info(Path::new(file_name));
        group(&artist, &title).0
    }

    /// صور غلاف الألبوم من ويندوز تبقى بجانب الموسيقى حتى لو فقدت صفة الإخفاء
    #[test]
    fn album_art_stays_with_the_music_even_when_visible() {
        let art = [
            "Album/Folder.jpg",
            "Album/AlbumArtSmall.jpg",
            "Album/AlbumArt_{9C7E5A41-0000-4B2F-9D3A-1F2E3D4C5B6A}_Large.jpg",
            "Album/albumart_{9C7E5A41-0000-4B2F-9D3A-1F2E3D4C5B6A}_small.JPG",
            "Folder.jpg",
        ];
        let mut files = art.to_vec();
        files.extend(["Album/song.mp3", "photo.jpg"]);
        let root = temp_tree("album_art", &files);
        let plan = OrganizerEngine::plan_with(&root, &rebuild()).unwrap();
        for a in art {
            assert!(!plan.moves.iter().any(|m| m.from == root.join(a)), "نُقلت صورة الغلاف {a}");
        }
        // صورة عادية بجانبها تُنظَّم كالمعتاد
        assert!(plan.moves.iter().any(|m| m.from == root.join("photo.jpg")), "لم تُنظَّم الصورة العادية");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn artist_from_file_name() {
        assert_eq!(group_of("عمرو دياب - تملي معاك.mp3"), "عمرو دياب");
    }

    #[test]
    fn no_artist_goes_to_single_tracks() {
        assert_eq!(group_of("track01.mp3"), "Single Tracks");
    }

    #[test]
    fn episode_with_speaker_in_file_name() {
        assert_eq!(group_of("الحلقة 19 - الشيخ محمد.mp3"), "الشيخ محمد");
        assert_eq!(group_of("الحلقة 20 - الشيخ محمد.mp3"), "الشيخ محمد");
    }

    #[test]
    fn episode_without_speaker_is_a_series() {
        assert_eq!(group_of("الحلقة 19.mp3"), "سلسلة الحلقات");
    }

    #[test]
    fn known_speaker_suffix_matches_after_normalization() {
        assert_eq!(group("", "محاضرة - أدهم الشرقاوي").0, "أدهم الشرقاوي");
    }

    #[test]
    fn speaker_keywords_come_from_options() {
        let custom = vec![OrganizerEngine::group_key("القارئ")];
        let (name, _) = OrganizerEngine::extract_group_key("", "سورة الكهف - القارئ ماهر", &custom);
        assert_eq!(name, "القارئ ماهر");
        // بدون الكلمة في القائمة لا يُعرف صاحب المقطع
        assert_eq!(group("", "سورة الكهف - القارئ ماهر").0, "Single Tracks");
    }

    #[test]
    fn artist_key_ignores_case_and_hamza() {
        assert_eq!(group("Amr Diab", "x").1, group("amr diab", "x").1);
        assert_eq!(group("أحمد", "x").1, group("احمد", "x").1);
    }

    #[test]
    fn short_arabic_artist_counted_in_letters() {
        // "علي" ثلاثة أحرف (6 بايت) فهو اسم صالح، و"عل" حرفان فقط
        assert_eq!(group("علي", "x").0, "علي");
        assert_eq!(group("عل", "x").0, "Single Tracks");
    }

    /// مجلدات temp_tree التي أنشأها الاختبار الجاري: تُحذف مع نهاية خيطه، نجح أو فشل
    struct TempTrees(Vec<PathBuf>);

    impl Drop for TempTrees {
        fn drop(&mut self) {
            for root in &self.0 {
                let _ = fs::remove_dir_all(root);
            }
        }
    }

    thread_local!(static TEMP_TREES: std::cell::RefCell<TempTrees> = const { std::cell::RefCell::new(TempTrees(Vec::new())) });

    #[test]
    fn temp_trees_are_removed_even_when_a_test_fails() {
        let (tx, rx) = std::sync::mpsc::channel();
        let failing = std::thread::spawn(move || {
            let root = temp_tree("cleanup", &["a/1.txt"]);
            tx.send((root.join("a/1.txt").exists(), root)).unwrap();
            // كالفشل في اختبار، دون طباعة رسالة panic
            std::panic::resume_unwind(Box::new(()));
        });
        assert!(failing.join().is_err());
        let (created, root) = rx.recv().unwrap();
        assert!(created && !root.exists());
    }

    /// النقل بين قرصين يمر عبر copy_new، فيجب أن يصل الملف بتاريخ تعديله الأصلي
    #[test]
    fn copying_keeps_the_modified_date() {
        let root = temp_tree("copy_date", &["a.jpg"]);
        let (src, dst) = (root.join("a.jpg"), root.join("b.jpg"));
        fs::write(&src, b"data").unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        fs::File::options().write(true).open(&src).unwrap().set_times(fs::FileTimes::new().set_modified(old)).unwrap();
        OrganizerEngine::copy_new(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"data");
        assert_eq!(fs::metadata(&dst).unwrap().modified().unwrap(), old);
    }

    /// مجلد مؤقت فيه ملفات وهمية فارغة — لا يلمس أي بيانات حقيقية
    pub(crate) fn temp_tree(name: &str, files: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("array_test_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        TEMP_TREES.with_borrow_mut(|trees| trees.0.push(root.clone()));
        for f in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"").unwrap();
            // تاريخ ثابت (2026-07-01) حتى لا تتغير مجلدات السنوات بتغيّر يوم التشغيل
            let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_782_864_000);
            fs::File::options().write(true).open(&p).unwrap().set_times(fs::FileTimes::new().set_modified(modified)).unwrap();
        }
        root
    }

    /// صورة JPEG صغيرة فيها EXIF: DateTimeOriginal داخل Exif IFD كما في الصور الحقيقية
    pub(crate) fn jpeg_with_date(path: &Path, date: &str) {
        let mut tiff = Vec::new();
        tiff.extend(b"II*\x00");
        tiff.extend(8u32.to_le_bytes()); // IFD0 عند البايت 8
        // IFD0: مؤشر واحد إلى Exif IFD (0x8769) عند البايت 26
        tiff.extend(1u16.to_le_bytes());
        tiff.extend(0x8769u16.to_le_bytes());
        tiff.extend(4u16.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(26u32.to_le_bytes());
        tiff.extend(0u32.to_le_bytes());
        // Exif IFD: DateTimeOriginal (0x9003) والنص عند البايت 44
        tiff.extend(1u16.to_le_bytes());
        tiff.extend(0x9003u16.to_le_bytes());
        tiff.extend(2u16.to_le_bytes());
        tiff.extend(20u32.to_le_bytes());
        tiff.extend(44u32.to_le_bytes());
        tiff.extend(0u32.to_le_bytes());
        let mut text = format!("{date}\x00").into_bytes();
        text.resize(20, 0);
        tiff.extend(text);
        let mut app1 = b"Exif\x00\x00".to_vec();
        app1.extend(tiff);
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend(((app1.len() + 2) as u16).to_be_bytes());
        jpeg.extend(app1);
        jpeg.extend([0xFF, 0xD9]);
        fs::write(path, jpeg).unwrap();
    }

    /// ملف PDF أدنى فيه قاموس /Title
    pub(crate) fn pdf_with_title(path: &Path, title: &str) {
        fs::write(
            path,
            format!("%PDF-1.4
1 0 obj
<< /Title ({title}) >>
endobj
trailer
<< /Root 1 0 R >>
%%EOF
"),
        )
        .unwrap();
    }

    fn organize(root: &Path, options: &Options) -> (Plan, RunResult) {
        let plan = OrganizerEngine::plan(root, options).unwrap();
        let progress = AtomicUsize::new(0);
        let result = OrganizerEngine::execute(&plan, &progress);
        assert_eq!(progress.load(Ordering::Relaxed), plan.moves.len());
        (plan, result)
    }

    fn undo(plan: &Plan, moves: &[PlannedMove]) -> RunResult {
        OrganizerEngine::undo(moves, &plan.source, &plan.new_dirs, &AtomicUsize::new(0))
    }

    /// كل الملفات تحت المجلد (مسارات نسبية بشرطة /) مرتبة، للمقارنة قبل وبعد
    /// شجرة الملفات للاختبارات، بلا مجلد البيان `.array`
    fn tree(root: &Path) -> Vec<String> {
        let mut files: Vec<String> = WalkDir::new(root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        files.retain(|f| !f.starts_with(".array/"));
        files.sort();
        files
    }

    #[test]
    fn plan_moves_nothing() {
        let root = temp_tree("plan", &["a/IMG_1.jpg", "IMG 1.jpg"]);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();

        assert_eq!(plan.moves.len(), 2);
        assert!(root.join("a/IMG_1.jpg").exists() && !root.join("Pictures").exists());
        // اسمان يصبحان متطابقين بعد التنظيف يأخذان اسمين مختلفين داخل الخطة
        assert_ne!(plan.moves[0].to, plan.moves[1].to);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn videos_go_to_their_year_and_live_photos_stay_with_their_photo() {
        let root = temp_tree(
            "videos",
            &["20190704_101010.mp4", "VID-20210101-WA0001.mp4", "IMG_0548.HEIC", "IMG_0548.MOV", "trip.mp4", "Videos/فيديو 2019/old.mp4"],
        );
        let (_, result) = organize(&root, &Options::default());
        assert!(result.failed.is_empty());
        let files = tree(&root);
        // مجلد السنة الموجود ("فيديو 2019") يُستخدم بدل إنشاء "2019"
        assert!(files.contains(&"Videos/فيديو 2019/2019-07-04 10-10.mp4".to_string()), "{files:?}");
        assert!(files.contains(&"Videos/2021/2021-01-01 واتساب.mp4".to_string()), "{files:?}");
        // الصورة الحية: فيديو .mov يُنقل مع صورته .heic كحزمة واحدة بنفس الاسم
        assert!(files.contains(&"صور/2026/IMG 0548.heic".to_string()), "{files:?}");
        assert!(files.contains(&"صور/2026/IMG 0548.mov".to_string()), "{files:?}");
        // بلا تاريخ في الاسم: تاريخ التعديل يختار المجلد فقط
        assert!(files.contains(&"Videos/2026/trip.mp4".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn videos_by_year_can_be_turned_off() {
        let root = temp_tree("videos_off", &["20190704_101010.mp4"]);
        let (_, result) = organize(&root, &Options { videos_by_year: false, ..Options::default() });
        assert!(result.failed.is_empty());
        assert_eq!(tree(&root), ["فيديو/2019-07-04 10-10.mp4"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empties_subfolders_and_organizes_inside_the_selected_folder() {
        // المثال: مجلد "صور" موجود يُعاد استخدامه، والفئات الأخرى تُنشأ، و"رحلة 2023" يُفرَّغ ويُحذف
        let root = temp_tree("inplace", &["رحلة 2023/sea.jpg", "رحلة 2023/clip.mp4", "صور/cat.png", "cv.pdf"]);

        let (plan, result) = organize(&root, &rebuild());

        assert!(result.failed.is_empty());
        assert_eq!(
            tree(&root),
            ["صور/2026/cat.png", "صور/2026/sea.jpg", "فيديو/2026/clip.mp4", "مستندات/PDF/cv.pdf"]
        );
        assert!(!root.join("رحلة 2023").exists());
        assert_eq!(
            plan.new_dirs,
            [
                root.join("صور/2026"),
                root.join("فيديو"),
                root.join("فيديو/2026"),
                root.join("مستندات"),
                root.join("مستندات/PDF"),
            ]
        );
        // كل ملف دخل مجلد سنته: لا شيء في مكانه الأصلي
        assert_eq!(plan.in_place, 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reuses_existing_folders_by_arabic_or_english_name() {
        let root = temp_tree("reuse", &[
            "Photos/old.jpg",
            "الموسيقى/old.mp3",
            "مستندات/old.pdf",
            "new/sea.jpg",
            "new/song.mp3",
            "new/cv.docx",
        ]);

        organize(&root, &rebuild());

        assert!(root.join("Photos/2026/sea.jpg").exists());
        assert!(root.join("الموسيقى/منوعات/song.mp3").exists());
        assert!(root.join("مستندات/Word/cv.docx").exists());
        // لم تُنشأ مجلدات فئات جديدة بالاسم الافتراضي: المجلدات الموجودة كافية
        assert!(!root.join("صور").exists() && !root.join("صوتيات").exists() && !root.join("Pictures").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn running_twice_changes_nothing() {
        let root = temp_tree("twice", &[
            "a/الحلقة 1 - الشيخ محمد.mp3",
            "a/الحلقة 2 - الشيخ محمد.mp3",
            "b/الحلقة 3 - الشيخ محمد.mp3",
            "IMG_001.jpg",
            "docs/report (final).pdf",
        ]);
        organize(&root, &rebuild());
        let after_first = tree(&root);

        let second = OrganizerEngine::plan(&root, &rebuild()).unwrap();

        assert!(second.moves.is_empty(), "{:?}", second.moves);
        assert_eq!(second.in_place, 5);
        assert_eq!(tree(&root), after_first);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reuses_an_existing_artist_folder() {
        let root = temp_tree("artist", &[
            "Music/عمرو دياب/old.mp3",
            "x/عمرو دياب - أغنية 1.mp3",
            "x/عمرو دياب - أغنية 2.mp3",
            "x/عمرو دياب - أغنية 3.mp3",
        ]);

        organize(&root, &rebuild());

        assert_eq!(fs::read_dir(root.join("Music/عمرو دياب")).unwrap().count(), 4);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn never_writes_into_a_program_folder_named_like_a_category() {
        let root = temp_tree("cat_program", &["Music/player.exe", "Music/skin.png", "new/song.mp3"]);

        organize(&root, &rebuild());

        assert!(root.join("صوتيات/منوعات/song.mp3").exists());
        assert_eq!(fs::read_dir(root.join("Music")).unwrap().count(), 2);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn organizes_a_folder_end_to_end() {
        let root = temp_tree("e2e", &[
            "a/الحلقة 1 - الشيخ محمد.mp3",
            "a/الحلقة 2 - الشيخ محمد.mp3",
            "b/الحلقة 3 - الشيخ محمد.mp3",
            "song_one.mp3",
            "IMG_001.jpg",
            "work/report (final).pdf",
            "repo/.git/notes.txt",
            "repo/readme.txt",
            "AppData/config.txt",
        ]);
        fs::create_dir_all(root.join("repo/.git/empty")).unwrap();
        fs::create_dir_all(root.join("keep_me/inner")).unwrap();

        let (_, result) = organize(&root, &rebuild());

        assert_eq!(result.done.len(), 6);
        assert!(result.failed.is_empty());
        // رقم الحلقة يبقى في الاسم
        assert!(root.join("صوتيات/الشيخ محمد/الحلقة 1 - الشيخ محمد.mp3").exists(), "{:?}", tree(&root));
        assert!(root.join("صوتيات/الشيخ محمد/الحلقة 2 - الشيخ محمد.mp3").exists());
        assert!(root.join("صوتيات/الشيخ محمد/الحلقة 3 - الشيخ محمد.mp3").exists());
        assert!(root.join("صوتيات/منوعات/song one.mp3").exists());
        assert!(root.join("صور/2026/IMG 001.jpg").exists());
        // الأقواس ذات المعنى تبقى في الاسم، والمستند تحت مجلد نوعه
        assert!(root.join("مستندات/PDF/report (final).pdf").exists());
        // المجلدات المخفية ومجلدات البرامج لا تُلمس
        assert!(root.join("repo/.git/notes.txt").exists());
        assert!(root.join("repo/readme.txt").exists());
        assert!(root.join("repo/.git/empty").is_dir());
        assert!(root.join("AppData/config.txt").exists());
        // المجلدات التي أُفرغت تُحذف، والتي كانت فارغة قبل التشغيل تبقى
        assert!(!root.join("a").exists() && !root.join("work").exists());
        assert!(root.join("keep_me/inner").is_dir());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn never_touches_programs_projects_scripts_or_web_pages() {
        let root = temp_tree("programs", &[
            "Photos/sea.jpg",
            "MyTool/tool.exe",
            "MyTool/settings.txt",
            "MyTool/icon.png",
            "MyProject/Cargo.toml",
            "MyProject/assets/logo.png",
            "MyProject/notes.txt",
            "Scripts/backup.ps1",
            "Scripts/list.txt",
            "SavedPage/page.html",
            "SavedPage/page_files/img.jpg",
            "Game/config.ini",
            "Game/screenshot.png",
            "Lib/core.dll",
            "Lib/manual.pdf",
            "loose.jpg",
        ]);

        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();

        // Photos مجلد صور موجود: كل صورة تنتقل إلى مجلد سنتها داخله (التعديل يختار المجلد فقط)
        let mut moved: Vec<_> = plan.moves.iter().map(|m| m.from.strip_prefix(&root).unwrap().to_path_buf()).collect();
        moved.sort();
        assert_eq!(moved, vec![PathBuf::from("Photos\\sea.jpg"), PathBuf::from("loose.jpg")]);
        let loose = plan.moves.iter().find(|m| m.from == root.join("loose.jpg")).unwrap();
        assert_eq!(loose.to, root.join("Photos").join("2026").join("loose.jpg"));
        let mut skipped: Vec<_> = plan.skipped.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        skipped.sort();
        assert_eq!(skipped, ["Game", "Lib", "MyProject", "MyTool", "SavedPage", "Scripts"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_installer_alone_does_not_make_a_folder_a_program() {
        // مجلد فيه مكتبة برنامج: يبقى مرفوضاً كما كان
        let root = temp_tree("tool_root", &["App/tool.exe", "App/core.dll", "Download/setup.exe", "Download/photo.jpg"]);
        let err = OrganizerEngine::plan(&root.join("App"), &rebuild()).err().unwrap();
        assert!(err.contains("program"), "{err}");
        // مجلد تنزيلات فيه مثبّت واحد: يُرتَّب والمثبّت يذهب إلى «مثبّتات» (بند 17)
        let plan = OrganizerEngine::plan(&root.join("Download"), &rebuild()).unwrap();
        assert!(plan.moves.iter().any(|m| m.to.ends_with("مثبّتات/setup.exe")), "{:?}", plan.moves);
        assert!(root.join("Download/photo.jpg").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn handles_all_media_and_document_types() {
        let root = temp_tree("types", &["a.heic", "b.mov", "c.flac", "d.xls", "e.7z", "f.lnk", "g.db", "h.unknown"]);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();

        let mut targets: Vec<_> = plan
            .moves
            .iter()
            .map(|m| m.to.strip_prefix(&root).unwrap().components().next().unwrap().as_os_str().to_string_lossy().to_string())
            .collect();
        targets.sort();
        assert_eq!(targets, ["تسجيلات", "صور", "فيديو", "مستندات", "مضغوطات"]);
        // اختصارات وقواعد بيانات وملفات غير معروفة لا تُلمس
        assert_eq!(plan.moves.len(), 5);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn meaningless_names_stay_without_a_trusted_source() {
        // المرحلة 2: بلا EXIF وبلا تاريخ في الاسم لا تسمية (تاريخ التعديل مرفوض)
        // مثل D:\Music عند المستخدم: المجلد المختار هو مجلد الموسيقى نفسه
        let root = temp_tree("junk", &[
            "Music/house lo [AUD/4749d951].mp3",
            "Music/house lo [AUD/0750707c] (1).mp3",
            "Music/Single Tracks/14c58cdd].mp3",
            "Music/Single Tracks/YouTube (1).mp4",
            "Music/Single Tracks/Ma Yehtaj.mp3",
        ]);
        let music = root.join("Music");

        organize(&music, &rebuild());

        let files = tree(&music);
        // الأسماء الرديئة تبقى كما هي: لا مصدر موثوق لاسم جديد
        assert!(files.contains(&"تسجيلات/2026/4749d951].mp3".to_string()), "{files:?}");
        assert!(files.contains(&"تسجيلات/2026/0750707c].mp3".to_string()), "{files:?}");
        assert!(files.contains(&"تسجيلات/2026/14c58cdd].mp3".to_string()), "{files:?}");
        // ولا تاريخ تعديل يُضاف إلى أي اسم
        assert!(!files.iter().any(|f| f.contains(" - 20")), "{files:?}");
        // الاسم المفهوم لا يتغير
        assert!(files.contains(&"منوعات/Ma Yehtaj.mp3".to_string()), "{files:?}");
        assert!(files.contains(&"فيديو/2026/YouTube.mp4".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn installers_are_moved_from_the_root_only() {
        let root = temp_tree("installers", &["setup.exe", "setup.msi", "tools/helper.exe", "photo.jpg"]);
        organize(&root, &rebuild());
        let files = tree(&root);
        assert!(files.contains(&"مثبّتات/setup.exe".to_string()), "{files:?}");
        assert!(files.contains(&"مثبّتات/setup.msi".to_string()), "{files:?}");
        // مثبّت داخل مجلد فرعي: مجلد البرنامج يبقى كما هو
        assert!(files.contains(&"tools/helper.exe".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_package_moves_and_is_named_with_its_master() {
        let root = temp_tree("package", &["VID_20240102_101010.mp4", "VID_20240102_101010.srt", "photo.jpg", "photo.xmp", "lone.srt"]);
        organize(&root, &rebuild());
        let files = tree(&root);
        let video = files.iter().find(|f| f.ends_with(".mp4")).expect("missing video").clone();
        let subtitle = files.iter().find(|f| f.ends_with(".srt") && f.contains("2024")).expect("missing subtitle").clone();
        // الترجمة مع الفيديو في نفس المجلد وبنفس الاسم الجديد
        assert_eq!(video.trim_end_matches(".mp4"), subtitle.trim_end_matches(".srt"));
        assert!(video.starts_with("فيديو/2024/"), "{files:?}");
        // بيانات التعديل تتبع صورتها
        let photo = files.iter().find(|f| f.ends_with(".jpg")).expect("missing photo").clone();
        let sidecar = files.iter().find(|f| f.ends_with(".xmp")).expect("missing xmp").clone();
        assert_eq!(photo.trim_end_matches(".jpg"), sidecar.trim_end_matches(".xmp"));
        // ترجمة بلا فيديو تبقى مكانها ولا تُلمس
        assert!(files.contains(&"lone.srt".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_year_splits_into_months_only_after_500_files() {
        let root = temp_tree("year_split", &[]);
        let photos = root.join("صور");
        fs::create_dir_all(&photos).unwrap();
        let make = |from: usize, to: usize| {
            for i in from..to {
                fs::write(photos.join(format!("IMG_20240102_{i:04}.jpg")), b"").unwrap();
            }
        };
        let targets = |plan: &Plan| -> Vec<String> {
            plan.moves.iter().map(|m| m.to.to_string_lossy().replace('\\', "/")).collect()
        };

        make(0, 500);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        assert_eq!(plan.moves.len(), 500);
        assert!(targets(&plan).iter().all(|t| !t.contains("صور/2024/01/")), "قُسمت السنة عند 500");

        // الملف 501 هو بداية التقسيم إلى أشهر
        make(500, 501);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        assert_eq!(plan.moves.len(), 501);
        assert!(targets(&plan).iter().all(|t| t.contains("صور/2024/01/")), "{:?}", targets(&plan).first());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn colliding_names_never_overwrite_each_other() {
        let root = temp_tree("collide", &[]);
        fs::write(root.join("photo.jpg"), b"first").unwrap();
        fs::write(root.join("photo (1).jpg"), b"second").unwrap();
        organize(&root, &rebuild());
        let mut contents: Vec<String> = tree(&root)
            .iter()
            .map(|f| fs::read_to_string(root.join(f)).unwrap_or_default())
            .filter(|c| !c.is_empty())
            .collect();
        contents.sort();
        // لا يضيع محتوى: لا كتابة فوق أي ملف (بند 21 من التشخيص)
        assert_eq!(contents, ["first", "second"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_with_only_a_modified_date_is_not_renamed() {
        let root = temp_tree("modified_only", &["4749d951.jpg", "scan1.png"]);
        jpeg_with_date(&root.join("4749d951.jpg"), "2024:05:12 14:30:05");
        // scan1.png ملف فارغ: له تاريخ تعديل فقط
        organize(&root, &rebuild());
        let files = tree(&root);
        assert!(files.contains(&"صور/2026/scan1.png".to_string()), "{files:?}");
        // الصورة التي لها EXIF تُسمّى وتُوضع في سنة التصوير
        assert!(files.contains(&"صور/2024/2024-05-12 14-30-05.jpg".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_template_title_is_not_used_as_a_name() {
        let root = temp_tree("template_title", &[]);
        pdf_with_title(&root.join("4749d951.pdf"), "Microsoft Word - Document1");
        organize(&root, &rebuild());
        assert!(tree(&root).contains(&"مستندات/PDF/4749d951.pdf".to_string()), "{:?}", tree(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_document_gets_its_internal_title() {
        let root = temp_tree("doc_title", &[]);
        pdf_with_title(&root.join("4749d951.pdf"), "Annual Report 2024");
        organize(&root, &rebuild());
        assert!(tree(&root).contains(&"مستندات/PDF/Annual Report 2024.pdf".to_string()), "{:?}", tree(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn camera_names_keep_their_original_number() {
        let root = temp_tree("camera", &[]);
        jpeg_with_date(&root.join("IMG_2353.jpg"), "2024:05:12 14:30:05");
        organize(&root, &rebuild());
        assert!(
            tree(&root).contains(&"صور/2024/2024-05-12 14-30-05 IMG_2353.jpg".to_string()),
            "{:?}",
            tree(&root)
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn whatsapp_and_screenshot_files_get_their_label() {
        let root = temp_tree("labels", &["IMG-20240512-WA0003.jpg", "Screenshot 2024-05-12 143005.png"]);
        organize(&root, &rebuild());
        let files = tree(&root);
        // اسم واتساب يحمل التاريخ بلا وقت، واللقطة تحمل الوقت
        assert!(files.contains(&"صور/2024/2024-05-12 واتساب.jpg".to_string()), "{files:?}");
        assert!(files.contains(&"صور/2024/2024-05-12 14-30 لقطة شاشة.png".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ten_photos_in_the_same_second_get_ten_names() {
        let root = temp_tree("same_second", &[]);
        for i in 1..=10 {
            jpeg_with_date(&root.join(format!("scan{i}.jpg")), "2024:05:12 14:30:05");
        }
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        assert_eq!(plan.moves.len(), 10);
        let targets: HashSet<String> = plan.moves.iter().map(|m| m.to.to_string_lossy().to_lowercase()).collect();
        assert_eq!(targets.len(), 10, "أسماء مكررة: {targets:?}");
        assert!(plan.moves.iter().all(|m| !m.to.exists() || m.to == m.from));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_disabled_group_keeps_its_files_unnamed() {
        let root = temp_tree("group_off", &["IMG-20240512-WA0003.jpg", "scan1.jpg"]);
        jpeg_with_date(&root.join("scan1.jpg"), "2024:05:12 14:30:05");
        organize(&root, &Options { rename_whatsapp_media: false, ..rebuild() });
        let files = tree(&root);
        assert!(files.contains(&"صور/2024/IMG-20240512-WA0003.jpg".to_string()), "{files:?}");
        assert!(files.contains(&"صور/2024/2024-05-12 14-30-05.jpg".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn meaningless_names_stay_when_renaming_is_off() {
        let root = temp_tree("junk_off", &["x/4749d951].mp3"]);
        organize(&root, &Options { rename_files: false, ..rebuild() });
        assert_eq!(tree(&root), ["تسجيلات/2026/4749d951].mp3"]);
        fs::remove_dir_all(&root).unwrap();
    }

    /// مثل D:\Photo عند المستخدم: مجلدات أشخاص وسنوات منظمة، وملفات متفرقة في المجلد نفسه
    #[test]
    fn default_mode_never_touches_existing_folders() {
        let organized = [
            "Photo/Ali/IMG_0001.jpg",
            "Photo/Mom/133649_466985853345771_200500525.jpg",
            "Photo/الصور من 2016/clip.mp4",
            "Photo/الصور من 2016/IMG_2016.HEIC",
            "Photo/بلا عنوان/4749d951.png",
        ];
        let loose = ["Photo/IMG_0612.jpg", "Photo/133649_466985853345771_200500525.jpg", "Photo/trip.mp4", "Photo/cv.pdf"];
        let root = temp_tree("keep", &[&organized[..], &loose[..]].concat());
        let photo = root.join("Photo");

        let (plan, result) = organize(&photo, &Options::default());

        assert_eq!(plan.kept_in_folders, organized.len());
        assert!(result.failed.is_empty());
        // كل ملف داخل المجلدات المنظمة باقٍ بنفس الاسم والمكان
        for f in organized {
            assert!(root.join(f).exists(), "{f} was touched");
        }
        // المجلد المختار اسمه Photo فهو مجلد الصور نفسه: الصور المتفرقة تبقى فيه، والباقي لمجلده
        let files = tree(&photo);
        assert!(files.contains(&"2026/IMG 0612.jpg".to_string()), "{files:?}");
        // بلا مصدر موثوق يبقى الاسم الرديء كما هو
        assert!(files.contains(&"2026/133649 466985853345771 200500525.jpg".to_string()), "{files:?}");
        assert!(files.contains(&"فيديو/2026/trip.mp4".to_string()), "{files:?}");
        assert!(files.contains(&"مستندات/PDF/cv.pdf".to_string()), "{files:?}");
        assert!(!photo.join("Pictures").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn default_mode_still_files_loose_music_into_an_existing_artist_folder() {
        let root = temp_tree("keep_music", &[
            "Music/القارئ عبدالله الموسى/عبدالله الموسى 1.mp3",
            "Music/القارئ عبدالله الموسى/عبدالله الموسى 2.mp3",
            "Music/قناة القارئ عبدالله الموسى/تلاوة للقارئ عبدالله الموسى.mp3",
            "Music/سورة مريم بصوت الشيخ عبدالله الموسى.mp3",
        ]);
        let music = root.join("Music");

        organize(&music, &Options::default());

        let files = tree(&music);
        // الملف المتفرق يذهب للمجلد الموجود، والمجلدات الموجودة لا تُفرَّغ في هذا الوضع
        assert!(files.contains(&"القارئ عبدالله الموسى/سورة مريم بصوت الشيخ عبدالله الموسى.mp3".to_string()), "{files:?}");
        assert!(files.contains(&"قناة القارئ عبدالله الموسى/تلاوة للقارئ عبدالله الموسى.mp3".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn default_mode_empties_folders_left_by_old_versions() {
        let root = temp_tree("keep_old", &["Music/Single Tracks/song.mp3", "Music/Unknown/a b.mp3", "Music/Array_Organized/Pictures/sea.jpg"]);
        let music = root.join("Music");

        organize(&music, &Options::default());

        let files = tree(&music);
        assert!(!music.join("Single Tracks").exists() && !music.join("Unknown").exists() && !music.join("Array_Organized").exists(), "{files:?}");
        assert!(files.contains(&"منوعات/song.mp3".to_string()), "{files:?}");
        assert!(files.contains(&"صور/2026/sea.jpg".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn keeps_original_names_when_renaming_is_off() {
        let root = temp_tree("norename", &["work/report (final).PDF", "IMG_001.jpg"]);
        let options = Options { rename_files: false, ..rebuild() };

        organize(&root, &options);

        assert!(root.join("مستندات/PDF/report (final).PDF").exists());
        assert!(root.join("صور/2026/IMG_001.jpg").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_restores_the_exact_original_tree() {
        let files = ["رحلة 2023/a.jpg", "رحلة 2023/b.mp4", "a/b/الحلقة 1 - الشيخ محمد.mp3", "report.pdf"];
        let root = temp_tree("undo", &files);
        // مجلد صور فارغ أنشأه المستخدم ويُعاد استخدامه: يجب أن يبقى بعد التراجع
        fs::create_dir_all(root.join("صور")).unwrap();
        fs::create_dir_all(root.join("keep_me")).unwrap();
        let before = tree(&root);

        let (plan, result) = organize(&root, &rebuild());
        assert!(!root.join("رحلة 2023").exists());

        let undone = undo(&plan, &result.done);

        assert_eq!(undone.done.len(), 4);
        assert!(undone.failed.is_empty());
        assert_eq!(tree(&root), before);
        // المجلدات التي أنشأها التنظيم حُذفت، والأصلية باقية حتى الفارغة منها
        assert!(!root.join("Videos").exists() && !root.join("Documents").exists() && !root.join("Music").exists());
        assert!(root.join("صور").is_dir() && root.join("keep_me").is_dir());
        fs::remove_dir_all(&root).unwrap();
    }

    /// تاريخ تعديل ثابت للملف (لاختبار «الأقدم يبقى»)
    fn set_modified(path: &Path, secs: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn duplicates_are_judged_by_content_not_by_name() {
        let root = temp_tree("dups_content", &[]);
        // اسم شبه متطابق ومحتوى مختلف: ليسا مكررين
        fs::write(root.join("photo.jpg"), b"first-content").unwrap();
        fs::write(root.join("photo (1).jpg"), b"second-cont").unwrap();
        // اسمان مختلفان ومحتوى واحد: مكرران
        fs::write(root.join("أ.txt"), b"identical").unwrap();
        fs::write(root.join("ب.txt"), b"identical").unwrap();

        let (plan, _) = organize(&root, &rebuild());

        assert_eq!(plan.duplicates, 1);
        let files = tree(&root);
        let review: Vec<_> = files.iter().filter(|f| f.starts_with("مكررات للمراجعة/")).collect();
        assert_eq!(review.len(), 1, "{files:?}");
        // الملفان المختلفان بقيا كلاهما
        assert_eq!(files.iter().filter(|f| f.contains("photo")).count(), 2, "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn three_copies_keep_the_clearest_oldest_name_and_review_the_rest() {
        let root = temp_tree("dups_three", &[]);
        for name in ["4749d951.txt", "عقد الإيجار (1).txt", "عقد الإيجار.txt"] {
            fs::write(root.join(name), b"same bytes").unwrap();
            set_modified(&root.join(name), 1_700_000_000);
        }

        let (plan, result) = organize(&root, &rebuild());
        assert!(result.failed.is_empty());
        assert_eq!(plan.duplicates, 2);

        let files = tree(&root);
        // الاسم الأوضح (بلا كود وبلا (1)) يبقى في مكانه الطبيعي
        assert!(files.contains(&"مستندات/نصوص/عقد الإيجار.txt".to_string()), "{files:?}");
        assert_eq!(files.iter().filter(|f| f.starts_with("مكررات للمراجعة/")).count(), 2, "{files:?}");

        // التراجع يعيد النسخ الثلاث كلها
        let undone = OrganizerEngine::undo_from_journal(&root, &AtomicUsize::new(0)).unwrap();
        assert!(undone.failed.is_empty());
        let files = tree(&root);
        for name in ["4749d951.txt", "عقد الإيجار (1).txt", "عقد الإيجار.txt"] {
            assert!(files.contains(&name.to_string()), "{name} lost: {files:?}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_disabled_category_leaves_its_files_alone_with_a_reason() {
        let root = temp_tree("category_off", &["clip.mp4", "photo.jpg", "doc.pdf"]);
        let mut options = rebuild();
        options.organize_videos = false;

        let (plan, result) = organize(&root, &options);

        assert!(result.failed.is_empty());
        let files = tree(&root);
        assert!(files.contains(&"clip.mp4".to_string()), "{files:?}");
        assert_eq!(plan.left.len(), 1);
        assert_eq!(plan.left[0].1, LeftReason::CategoryOff);
        let (key, summary) = &plan.left_categories[0];
        assert_eq!((*key, summary.count, summary.examples[0].0.as_str()), ("Videos", 1, "clip.mp4"));
        assert_eq!(plan.categories.iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec!["Pictures", "Documents"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_summary_has_a_count_and_at_most_five_examples_per_card() {
        let root = temp_tree("summary", &[]);
        for i in 0..7 {
            fs::write(root.join(format!("IMG_000{i}.jpg")), b"x").unwrap();
        }
        fs::write(root.join("song.mp3"), b"y").unwrap();

        let (plan, _) = organize(&root, &rebuild());

        let (key, pictures) = plan.categories.iter().find(|(k, _)| *k == "Pictures").unwrap();
        assert_eq!(*key, "Pictures");
        assert_eq!(pictures.count, 7);
        assert_eq!(pictures.examples.len(), 5);
        // مثال واحد على الأقل يقود إلى مجلد الصور وبامتداد محفوظ
        let (old, new) = &pictures.examples[0];
        assert!(old.ends_with(".jpg"), "{old}");
        assert!(new.starts_with("صور\\"), "{new}");
        // مجموعة الكاميرا (IMG_####) لها بطاقة بعددها
        let camera = plan.naming_groups.iter().find(|(g, _)| *g == NamingGroup::Camera);
        assert_eq!(camera.map(|(_, s)| s.count), Some(7), "{:?}", plan.naming_groups);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn duplicates_stay_put_when_the_switch_is_off() {
        let root = temp_tree("dups_off", &["a.txt", "b.txt"]);
        fs::write(root.join("a.txt"), b"same").unwrap();
        fs::write(root.join("b.txt"), b"same").unwrap();
        let mut options = rebuild();
        options.move_duplicates = false;

        let (plan, _) = organize(&root, &options);

        assert_eq!(plan.duplicates, 0);
        let files = tree(&root);
        assert!(!files.iter().any(|f| f.starts_with("مكررات للمراجعة/")), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_same_size_stranger_does_not_hide_duplicates() {
        // ملف بنفس حجم نسختين متطابقتين لكن محتواه مختلف: يجب ألا يكسر الكشف
        let root = temp_tree("dups_mixed", &[]);
        fs::write(root.join("photo.jpg"), b"notsame123").unwrap();
        fs::write(root.join("a.txt"), b"identical1").unwrap();
        fs::write(root.join("b.txt"), b"identical1").unwrap();
        let (plan, _) = organize(&root, &rebuild());
        assert_eq!(plan.duplicates, 1);
        fs::remove_dir_all(&root).unwrap();
    }

    /// الإصلاح 1: ثلاث نسخ متطابقة بوقت تعديل واحد، والتنظيم مرتين — يجب أن تبقى
    /// نسخة واحدة على الأقل خارج «مكررات للمراجعة» بعد كل تشغيل، في الوضعين.
    #[test]
    fn duplicates_never_leave_the_review_folder_without_an_original() {
        for (label, options) in [("افتراضي", Options::default()), ("إعادة بناء", rebuild())] {
            for run in 1..=2 {
                let root = temp_tree(&format!("dups_twice_{run}"), &[]);
                for name in ["عقد.txt", "عقد (1).txt", "عقد (2).txt"] {
                    fs::write(root.join(name), b"same bytes").unwrap();
                    set_modified(&root.join(name), 1_700_000_000);
                }
                for _ in 0..run {
                    let (_, result) = organize(&root, &options);
                    assert!(result.failed.is_empty(), "{label}: {:?}", result.failed);
                }
                let files = tree(&root);
                let outside = files.iter().filter(|f| !f.starts_with("مكررات للمراجعة/")).count();
                assert!(outside >= 1, "{label} تشغيل {run}: كل النسخ في المراجعة {files:?}");
            }
        }
    }

    /// الإصلاح 1: ملف في «مكررات للمراجعة» بلا توأم خارجه يُعامل ملفًا عاديًا ويعود لفئته.
    #[test]
    fn a_review_file_without_a_twin_goes_back_to_its_category() {
        for (label, options) in [("افتراضي", Options::default()), ("إعادة بناء", rebuild())] {
            let root = temp_tree(&format!("review_orphan_{label}"), &[]);
            let lone = root.join(DUPLICATES_FOLDER).join("عقد الإيجار.txt");
            fs::create_dir_all(lone.parent().unwrap()).unwrap();
            fs::write(&lone, b"lonely bytes").unwrap();

            let (plan, result) = organize(&root, &options);

            assert!(result.failed.is_empty(), "{label}: {:?}", result.failed);
            let files = tree(&root);
            assert!(!files.iter().any(|f| f.starts_with(&format!("{DUPLICATES_FOLDER}/"))), "{label}: {files:?}");
            assert_eq!(files.iter().filter(|f| f.starts_with("مستندات/")).count(), 1, "{label}: {files:?}");
            assert_eq!(plan.duplicates, 0, "{label}");
            fs::remove_dir_all(&root).unwrap();
        }
    }

    /// كشفه «مجلد الظل» في وضع إعادة البناء: التشغيل الأول لا يرى مجلدات المتحدثين التي
    /// سينشئها، فيقرر غير ما يقرره الثاني. يجب أن يستقر من التشغيل الأول.
    #[test]
    fn rebuild_settles_speaker_folders_on_the_first_run() {
        let root = temp_tree(
            "rebuild_speakers",
            &[
                "القارئ عبدالله الموسى/سورة مريم الشيخ عبدالله الموسى.mp3",
                "القارئ عبدالله الموسى/عبدالله الموسى (فاقصص القصص) من سورة.mp3",
                "القارئ عبدالله الموسى/عبدالله الموسى (ولو ترى إذ وقفوا) 1440هـ.mp3",
                "منوعات/عبدالله الموسى من سورة النمل.mp3",
                "منوعات/عبدالله الموسى (وهم من فزع يومئذ آمنون) رمضان.mp3",
                "سعيد الكملي/الشيخ سعيد الكملي - الحلقة 29.mp3",
                "سعيد الكملي/الشيخ سعيد الكملي.mp3",
                "منوعات/استمتع بهذا المقطع الجميل للشيخ الكملي - الحلقة 13.mp3",
            ],
        );
        // محتوى مختلف لكل ملف حتى لا تُعدّ مكررات
        for (i, f) in tree(&root).iter().enumerate() {
            fs::write(root.join(f), format!("speaker-{i}")).unwrap();
        }

        let (_, result) = organize(&root, &rebuild());

        assert!(result.failed.is_empty(), "{:?}", result.failed);
        let again = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        let moves: Vec<String> = again
            .moves
            .iter()
            .map(|m| format!("{} -> {}", m.from.strip_prefix(&root).unwrap().display(), m.to.strip_prefix(&root).unwrap().display()))
            .collect();
        assert!(moves.is_empty(), "التشغيل الثاني يحرّك: {moves:#?}\nالشجرة: {:#?}", tree(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    /// كشفه «مجلد الظل»: نسخ متطابقة كلها في المراجعة بلا أصل خارجها. تعود نسخة واحدة
    /// لفئتها وتبقى الباقية، وإلا عادت كلها ثم رجعت للمراجعة في التشغيل الثاني.
    #[test]
    fn twins_all_in_review_return_one_original_and_settle() {
        for (label, options) in [("افتراضي", Options::default()), ("إعادة بناء", rebuild())] {
            let root = temp_tree(&format!("review_all_twins_{label}"), &[]);
            let review = root.join(DUPLICATES_FOLDER);
            fs::create_dir_all(&review).unwrap();
            for name in ["عقد.txt", "عقد (1).txt", "عقد (2).txt"] {
                fs::write(review.join(name), b"same bytes").unwrap();
            }

            let (_, result) = organize(&root, &options);

            assert!(result.failed.is_empty(), "{label}: {:?}", result.failed);
            let files = tree(&root);
            let in_review = files.iter().filter(|f| f.starts_with(&format!("{DUPLICATES_FOLDER}/"))).count();
            assert_eq!((files.len() - in_review, in_review), (1, 2), "{label}: {files:?}");
            let again = OrganizerEngine::plan(&root, &options).unwrap();
            assert!(again.moves.is_empty(), "{label}: التشغيل الثاني يحرّك {:?}", again.moves);
            fs::remove_dir_all(&root).unwrap();
        }
    }

    /// الإصلاح 1: ملف في المراجعة له توأم خارجه يبقى في المراجعة، ولا يُختار أصلًا.
    #[test]
    fn a_review_file_with_a_twin_stays_in_review_and_is_never_the_original() {
        let root = temp_tree("review_twin", &[]);
        fs::write(root.join("عقد.txt"), b"same bytes").unwrap();
        let copy = root.join(DUPLICATES_FOLDER).join("عقد (1).txt");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::write(&copy, b"same bytes").unwrap();
        // التوأم داخل المراجعة أقدم: لو اختير أصلًا لخرج الأصل من المراجعة
        set_modified(&copy, 1_600_000_000);
        set_modified(&root.join("عقد.txt"), 1_700_000_000);

        let options = Options { rename_files: false, ..rebuild() };
        let (_, result) = organize(&root, &options);

        assert!(result.failed.is_empty(), "{:?}", result.failed);
        let files = tree(&root);
        assert!(files.contains(&format!("{DUPLICATES_FOLDER}/عقد (1).txt")), "{files:?}");
        assert!(files.contains(&"مستندات/نصوص/عقد.txt".to_string()), "{files:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    /// الإصلاح 2: جذر نظّمه البرنامج من قبل (فيه `.array`) — ملف في «منوعات» ليس تنظيماً
    /// للمستخدم، فينتقل إلى مجلد فنانِه.
    #[test]
    fn a_misc_folder_made_by_the_program_is_not_a_user_folder() {
        let parent = temp_tree("misc_program", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join(JOURNAL_DIR)).unwrap();
        fs::create_dir_all(root.join("منوعات")).unwrap();
        for name in ["عمرو دياب - تملي معاك.mp3", "عمرو دياب - نور العين.mp3", "عمرو دياب - وياه.mp3"] {
            fs::write(root.join("منوعات").join(name), b"").unwrap();
        }

        organize(&root, &Options::default());

        let files = tree(&root);
        assert_eq!(files, vec![
            "عمرو دياب/عمرو دياب - تملي معاك.mp3",
            "عمرو دياب/عمرو دياب - نور العين.mp3",
            "عمرو دياب/عمرو دياب - وياه.mp3",
        ], "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// مجلد المراجعة ليس مجلد فنان: نسختان متطابقتان فيه بلا أصل يعود أفضلهما لفئته أصلًا
    /// وتبقى الأخرى في المراجعة، ولا يُنشأ مجلد مراجعة ثانٍ داخل مجلد الصوتيات.
    #[test]
    fn the_review_folder_is_not_used_as_a_music_folder() {
        let parent = temp_tree("review_music", &[]);
        let root = parent.join("مكتبتي");
        fs::create_dir_all(root.join(JOURNAL_DIR)).unwrap();
        let review = root.join(DUPLICATES_FOLDER);
        fs::create_dir_all(&review).unwrap();
        fs::write(review.join("Cut T2.mp3"), b"cluster").unwrap();
        fs::write(review.join("Cut T2 (1).mp3"), b"cluster").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(!files.iter().any(|f| f.starts_with("صوتيات/") && f.contains(DUPLICATES_FOLDER)), "{files:?}");
        assert_eq!(files.iter().filter(|f| f.starts_with(&format!("صوتيات/{}/", "منوعات"))).count(), 1, "{files:?}");
        assert_eq!(files.iter().filter(|f| f.starts_with(&format!("{DUPLICATES_FOLDER}/"))).count(), 1, "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 5: لا يُعرض للنقل إلى السلة إلا ملف له توأم مطابق بايتًا ببايت خارج المراجعة.
    #[test]
    fn only_duplicates_with_a_twin_outside_are_offered_for_the_bin() {
        let root = temp_tree("scan_review", &[]);
        let review = root.join(DUPLICATES_FOLDER);
        fs::create_dir_all(&review).unwrap();
        // له توأم مطابق خارج المجلد
        fs::write(review.join("مكرر.txt"), b"same-bytes").unwrap();
        fs::write(root.join("الأصل.txt"), b"same-bytes").unwrap();
        // بلا توأم: لا أصل لها
        fs::write(review.join("يتيم.txt"), b"lonely---").unwrap();
        // نفس الحجم ومحتوى مختلف: ليست نسخة
        fs::write(review.join("شبيه.txt"), b"abcdefghij").unwrap();
        fs::write(root.join("غير مطابق.txt"), b"0123456789").unwrap();

        let scan = OrganizerEngine::scan_review(&root);

        assert_eq!(scan.movable, vec![review.join("مكرر.txt")]);
        assert_eq!(scan.size, 10);
        let mut orphans: Vec<String> = scan
            .orphans
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        orphans.sort();
        assert_eq!(orphans, vec!["شبيه.txt".to_string(), "يتيم.txt".to_string()]);
        // الملف الأصلي خارج المراجعة لا يُمس
        assert!(root.join("الأصل.txt").exists() && root.join("غير مطابق.txt").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    /// الإصلاح 4: «الشيخ الكملي» يُضم إلى مجلد «سعيد الكملي» الموجود (آخر كلمة واحدة).
    #[test]
    fn a_speaker_title_merges_into_the_only_matching_folder() {
        let parent = temp_tree("merge_speaker", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join("سعيد الكملي")).unwrap();
        fs::write(root.join("الشيخ الكملي - الحلقة 23.mp3"), b"merge").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(files.contains(&"سعيد الكملي/الشيخ الكملي - الحلقة 23.mp3".to_string()), "{files:?}");
        assert!(!root.join("الشيخ الكملي").exists(), "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 6: الاسم الطويل الذي ينتهي بلقب + كلمة يُضم أيضًا («... الجميل للشيخ الكملي»).
    #[test]
    fn a_long_name_ending_with_the_speaker_merges_too() {
        let parent = temp_tree("merge_long", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join("سعيد الكملي")).unwrap();
        fs::write(root.join("استمتع بهذا المقطع الجميل للشيخ الكملي - الحلقة 13.mp3"), b"long").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(files.iter().any(|f| f.starts_with("سعيد الكملي/")), "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 6: ملف بلا فنان ولا شرطة، اسمه نفسه «لقب + كلمة» يُضم.
    #[test]
    fn a_plain_speaker_name_merges_too() {
        let parent = temp_tree("merge_plain", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join("سعيد الكملي")).unwrap();
        fs::write(root.join("الشيخ الكملي.mp3"), b"plain").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(files.iter().any(|f| f.starts_with("سعيد الكملي/")), "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 4: الكلمة تطابق مجلدين ← لا ضم إلى أي منهما.
    #[test]
    fn an_ambiguous_speaker_is_not_merged() {
        let parent = temp_tree("merge_ambiguous", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join("محمد العريفي")).unwrap();
        fs::create_dir_all(root.join("عبدالله العريفي")).unwrap();
        fs::write(root.join("الشيخ العريفي.mp3"), b"one").unwrap();
        fs::write(root.join("الشيخ العريفي - محاضرة.mp3"), b"two-two").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(!files.iter().any(|f| f.starts_with("محمد العريفي/") || f.starts_with("عبدالله العريفي/")), "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 4: كلمة من ثلاثة أحرف لا تُضم، ولا يُنشأ مجلد جديد بهذه القاعدة.
    #[test]
    fn a_short_speaker_word_is_not_merged() {
        let parent = temp_tree("merge_short", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join("زيد علي")).unwrap();
        fs::write(root.join("الشيخ علي - محاضرة.mp3"), b"short").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(!files.iter().any(|f| f.starts_with("زيد علي/")), "{files:?}");
        assert!(!root.join("الشيخ علي").exists(), "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 3: أسماء مسجّل الصوت (لا كلمة "Audio" وحدها) تسجيلات لا موسيقى،
    /// وتذهب إلى مجلد سنة التاريخ المكتوب في الاسم.
    #[test]
    fn audio_recorder_names_are_recordings_by_year() {
        let parent = temp_tree("rec_names", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Audio - 2026-09-12 23-26 - 0m11s.mp3"), b"one").unwrap();
        fs::write(root.join("Audio - 2026-09-12 23-26 - 1m27s (1).mp3"), b"two-two").unwrap();
        fs::write(root.join("Audio - 2026-09-16 02-11 - 1h51m43s.mp3"), b"three-three").unwrap();

        let (plan, _) = organize(&root, &Options::default());

        let files = tree(&root);
        assert_eq!(files.iter().filter(|f| f.starts_with("تسجيلات/2026/")).count(), 3, "{files:?}");
        let recordings = plan.naming_groups.iter().find(|(g, _)| *g == NamingGroup::Recording);
        assert_eq!(recordings.map(|(_, s)| s.count), Some(3), "{:?}", plan.naming_groups);
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 3: «AI Music» يُفحص بعلامات الذكاء الاصطناعي قبل تصنيفه تسجيلًا.
    #[test]
    fn an_ai_music_recording_goes_to_the_ai_folder() {
        let parent = temp_tree("rec_ai", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("AI Music - 2026-09-12 23-35 - 0m30s.mp3"), b"ai").unwrap();

        organize(&root, &Options::default());

        let files = tree(&root);
        assert!(files.iter().any(|f| f.starts_with("ذكاء اصطناعي/")), "{files:?}");
        assert!(!files.iter().any(|f| f.starts_with("تسجيلات/")), "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    /// الإصلاح 2: جذر بلا `.array` — مجلد «منوعات» أنشأه المستخدم ولا يُلمس.
    #[test]
    fn a_misc_folder_without_a_journal_belongs_to_the_user() {
        let parent = temp_tree("misc_user", &[]);
        let root = parent.join("موسيقى");
        fs::create_dir_all(root.join("منوعات")).unwrap();
        for name in ["عمرو دياب - تملي معاك.mp3", "عمرو دياب - نور العين.mp3", "عمرو دياب - وياه.mp3"] {
            fs::write(root.join("منوعات").join(name), b"").unwrap();
        }

        organize(&root, &Options::default());

        let files = tree(&root);
        assert_eq!(files, vec![
            "منوعات/عمرو دياب - تملي معاك.mp3",
            "منوعات/عمرو دياب - نور العين.mp3",
            "منوعات/عمرو دياب - وياه.mp3",
        ], "{files:?}");
        fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn numbered_copies_are_recognised_at_the_end_of_the_name() {
        // نسخ ويندوز: أي رقم، لا (1) و(2) فقط
        assert!(OrganizerEngine::is_numbered("عقد الإيجار (12)"));
        assert!(OrganizerEngine::is_numbered("photo (1)"));
        assert!(!OrganizerEngine::is_numbered("photo (1) final"));
        assert!(!OrganizerEngine::is_numbered("chapter (2 of 5)"));
        assert!(!OrganizerEngine::is_numbered("report (duplicate)"));
    }

    #[test]
    fn a_journal_is_saved_through_a_temp_file() {
        let root = temp_tree("journal_atomic", &["a.txt"]);
        Journal::new(&root, &[], &[]).save().unwrap();
        assert!(Journal::path(&root).is_file());
        assert!(!root.join(JOURNAL_DIR).join("history.json.tmp").exists(), "الملف المؤقت بقي بعد الحفظ");
        assert!(Journal::load(&root).is_some(), "البيان المحفوظ لا يُقرأ");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_works_after_the_organized_folder_is_moved() {
        let root = temp_tree("journal_moved", &["1.pdf", "a/2.pdf", "clip.mp4"]);
        let before = tree(&root);
        let (plan, _) = organize(&root, &rebuild());
        assert!(Journal::exists(&root));

        // المستخدم نقل المجلد إلى مسار آخر بعد التنظيم
        let moved = root.with_file_name(format!("{}_moved", root.file_name().unwrap().to_string_lossy()));
        let _ = fs::remove_dir_all(&moved);
        fs::rename(&root, &moved).unwrap();

        let undone = OrganizerEngine::undo_from_journal(&moved, &AtomicUsize::new(0)).unwrap();

        assert!(undone.failed.is_empty(), "{:?}", undone.failed);
        assert_eq!(undone.done.len(), plan.moves.len());
        assert_eq!(tree(&moved), before);
        assert!(!root.exists(), "البيان أُعيد إنشاء المسار القديم");
        fs::remove_dir_all(&moved).unwrap();
    }

    #[test]
    fn copying_never_overwrites_a_file_that_appeared_at_the_target() {
        let root = temp_tree("copy_new", &["a.txt", "b/other.txt"]);
        fs::write(root.join("a.txt"), b"original").unwrap();
        let dst = root.join("b/a.txt");
        fs::write(&dst, b"newcomer").unwrap();

        let err = OrganizerEngine::copy_new(&root.join("a.txt"), &dst).unwrap_err();

        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dst).unwrap(), b"newcomer", "الملف الموجود مُحي");
        assert!(root.join("a.txt").exists(), "المصدر اختفى");
        // والنسخ إلى هدف حرّ يعمل
        OrganizerEngine::copy_new(&root.join("a.txt"), &root.join("b/free.txt")).unwrap();
        assert_eq!(fs::read(root.join("b/free.txt")).unwrap(), b"original");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_journal_write_is_reported_in_the_result() {
        let root = temp_tree("journal_unwritable", &["a.txt", "b/2.pdf"]);
        // `history.json` مجلد: الكتابة المؤقتة تنجح والاستبدال يفشل، فيفشل حفظ البيان
        fs::create_dir_all(root.join(JOURNAL_DIR).join("history.json")).unwrap();
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();

        let result = OrganizerEngine::execute(&plan, &AtomicUsize::new(0));

        assert!(result.warning.is_some(), "فشل كتابة البيان لم يُبلَّغ");
        assert_eq!(result.done.len(), plan.moves.len(), "النقل نفسه لا يجب أن يتوقف");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_restores_the_tree_from_every_interruption_point() {
        let names = ["1.pdf", "2.pdf", "a/3.pdf", "clip.mp4", "sea.jpg"];
        let probe = temp_tree("fault_probe", &names);
        let (plan, _) = organize(&probe, &rebuild());
        let moves = plan.moves.clone();
        fs::remove_dir_all(&probe).unwrap();
        assert!(!moves.is_empty());

        // كل نقطة انقطاع ممكنة: k نقلًا محفوظًا في البيان، ثم نقل k+1 وقع قبل حفظه
        for k in 0..=moves.len() {
            let root = temp_tree(&format!("fault_{k}"), &names);
            let before = tree(&root);
            let at = |p: &PathBuf| root.join(p.strip_prefix(&probe).unwrap());
            let mut journal = Journal { source: root.clone(), created_dirs: vec![], entries: vec![] };
            for (i, m) in moves.iter().enumerate() {
                let (from, to) = (at(&m.from), at(&m.to));
                if i <= k && i < moves.len() {
                    fs::create_dir_all(to.parent().unwrap()).unwrap();
                    fs::rename(&from, &to).unwrap();
                }
                journal.entries.push(JournalEntry { from, to, done: i < k });
            }
            journal.save().unwrap();

            let undone = OrganizerEngine::undo_from_journal(&root, &AtomicUsize::new(0)).unwrap();

            assert!(undone.failed.is_empty(), "k={k}: {:?}", undone.failed);
            assert_eq!(tree(&root), before, "k={k}: الشجرة لم تعد كما كانت");
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn undo_reverts_a_move_that_happened_before_the_journal_was_updated() {
        let root = temp_tree("journal_unsaved_move", &["a/1.pdf"]);
        let before = tree(&root);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        // البيان محفوظ، ثم وقع النقل وانقطع البرنامج قبل أن يُعلَّم done
        Journal::new(&plan.source, &plan.moves, &plan.new_dirs).save().unwrap();
        let first = &plan.moves[0];
        fs::create_dir_all(first.to.parent().unwrap()).unwrap();
        fs::rename(&first.from, &first.to).unwrap();

        let undone = OrganizerEngine::undo_from_journal(&root, &AtomicUsize::new(0)).unwrap();

        assert_eq!(undone.done.len(), 1);
        assert!(undone.failed.is_empty());
        assert_eq!(tree(&root), before);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_journal_restores_a_run_that_stopped_halfway() {
        let root = temp_tree("journal_partial", &["a/1.pdf", "a/2.pdf", "a/3.pdf"]);
        let before = tree(&root);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        // البيان يُكتب قبل أي عملية، ثم نُفِّذت الأولى فقط كما لو انقطع البرنامج
        let mut journal = Journal::new(&plan.source, &plan.moves, &plan.new_dirs);
        journal.save().unwrap();
        let first = &plan.moves[0];
        fs::create_dir_all(first.to.parent().unwrap()).unwrap();
        fs::rename(&first.from, &first.to).unwrap();
        journal.entries[0].done = true;
        journal.save().unwrap();

        let undone = OrganizerEngine::undo_from_journal(&root, &AtomicUsize::new(0)).unwrap();

        assert_eq!(undone.done.len(), 1);
        assert!(undone.failed.is_empty());
        assert_eq!(tree(&root), before);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_reads_the_folder_journal_without_any_appdata_log() {
        let root = temp_tree("journal_full", &["1.pdf", "2.pdf", "clip.mp4", "sea.jpg"]);
        let before = tree(&root);
        let (plan, _) = organize(&root, &rebuild());
        assert!(Journal::exists(&root), "البيان لم يُكتب داخل المجلد");

        // لا سجل AppData هنا إطلاقاً: التراجع من البيان وحده
        let undone = OrganizerEngine::undo_from_journal(&root, &AtomicUsize::new(0)).unwrap();

        assert_eq!(undone.done.len(), plan.moves.len());
        assert!(undone.failed.is_empty());
        assert_eq!(tree(&root), before);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_after_an_interrupted_run_restores_only_moved_files() {
        let root = temp_tree("interrupted", &["a/1.pdf", "a/2.pdf", "a/3.pdf"]);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        // البرنامج توقف بعد نقل أول ملف فقط، والسجل يحتوي الخطة كاملة
        let partial = Plan {
            source: plan.source.clone(),
            moves: plan.moves[..1].to_vec(),
            new_dirs: plan.new_dirs.clone(),
            in_place: 0,
            kept_in_folders: 0,
            duplicates: 0,
            categories: Vec::new(),
            naming_groups: Vec::new(),
            left: Vec::new(),
            left_categories: Vec::new(),
            skipped: Vec::new(),
        };
        OrganizerEngine::execute(&partial, &AtomicUsize::new(0));

        let undone = undo(&plan, &plan.moves);

        assert_eq!((undone.done.len(), undone.unchanged, undone.failed.len()), (1, 2, 0));
        assert_eq!(tree(&root), ["a/1.pdf", "a/2.pdf", "a/3.pdf"]);
        assert!(!root.join("Documents").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_never_overwrites_a_new_file() {
        let root = temp_tree("undo_clash", &["old/report.pdf"]);
        let (plan, result) = organize(&root, &rebuild());
        // المستخدم أنشأ ملفاً جديداً بنفس الاسم الأصلي بعد التنظيم
        fs::create_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old/report.pdf"), b"new").unwrap();

        let undone = undo(&plan, &result.done);

        assert_eq!(undone.failed.len(), 1);
        assert_eq!(fs::read(root.join("old/report.pdf")).unwrap(), b"new");
        assert!(root.join("مستندات/PDF/report.pdf").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn execute_never_overwrites_a_file_created_after_planning() {
        let root = temp_tree("late_clash", &["report.pdf"]);
        let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
        // ملف جديد ظهر في الوجهة بعد التخطيط
        let dest = plan.moves[0].to.clone();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"other").unwrap();

        let result = OrganizerEngine::execute(&plan, &AtomicUsize::new(0));

        assert_eq!(result.failed.len(), 1);
        assert!(root.join("report.pdf").exists());
        assert_eq!(fs::read(&dest).unwrap(), b"other");
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn locked_file_is_reported_and_left_in_place() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = temp_tree("locked", &["locked.pdf", "free.pdf"]);
        // فتح الملف بدون مشاركة يمنع نقله وحذفه، كأنه مفتوح في برنامج آخر
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(root.join("locked.pdf")).unwrap();

        let (_, result) = organize(&root, &rebuild());

        assert_eq!((result.done.len(), result.failed.len()), (1, 1));
        assert!(root.join("locked.pdf").exists());
        assert!(!root.join("مستندات/PDF/locked.pdf").exists());
        drop(lock);
        fs::remove_dir_all(&root).unwrap();
    }

    /// التشغيل الثاني يستقر: تسجيلات متطابقة الاسم موجودة أصلاً في مجلدها لا تُرقَّم من جديد
    #[test]
    fn second_run_renames_nothing() {
        let root = temp_tree("renumber", &[]);
        // بلا `.array` تُعدّ مجلدات البرنامج مجلدات مستخدم فلا تُلمس
        fs::create_dir_all(root.join(".array")).unwrap();
        let dir = root.join("تسجيلات/2026");
        fs::create_dir_all(&dir).unwrap();
        // أرقام غير متتالية: الفراغات هي ما يجعل الترقيم يدور كل تشغيل
        for (i, n) in [0, 1, 3, 7, 12].into_iter().enumerate() {
            let name = if n == 0 {
                "2026-09-12 23-26 تسجيل صوتي.mp3".to_string()
            } else {
                format!("2026-09-12 23-26 تسجيل صوتي ({}).mp3", n)
            };
            fs::write(dir.join(name), format!("take {i}")).unwrap();
        }

        organize(&root, &rebuild());
        let settled = tree(&root);

        for run in 2..=4 {
            let plan = OrganizerEngine::plan(&root, &rebuild()).unwrap();
            let again: Vec<String> = plan.moves.iter().map(|m| m.from.file_name().unwrap().to_string_lossy().to_string()).collect();
            assert!(again.is_empty(), "التشغيل {run} أعاد التسمية: {again:?}");
            assert_eq!(settled, tree(&root));
        }

        fs::remove_dir_all(&root).unwrap();
    }

    /// فشل السلة يُبلَّغ عنه ولا يمنع الدفعة: المسارات المفقودة تُرجع صفرًا مع خطأ،
    /// ولا تُسقط عدّاد ما نُقل قبلها (السلوك الجزئي تحقق منه بتجربة مؤقتة في تقرير fix-8)
    #[test]
    fn trash_files_reports_the_error_and_keeps_counting() {
        let dir = std::env::temp_dir().join(format!("array_trash_count_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("not-there.txt");

        let (moved, error) = OrganizerEngine::trash_files(&[missing.clone(), missing]);

        assert_eq!(moved, 0);
        assert!(error.is_some_and(|e| e.contains("not-there.txt")));
        fs::remove_dir_all(&dir).unwrap();
    }

    // ─── المجموعة الذهبية للأسماء (REPORTS/naming-golden.md) ───
    // 88 اسمًا مموَّهًا، ناتجها الحالي هو المتوقع. الغرض أن يظهر أي تغيير في طبقة الأسماء
    // كفشل هنا قبل أن يصل إلى ملفات المستخدم. لا تُعدَّل التوقعات إلا بقرار صريح من علي.

    struct GoldenName {
        /// المسار كما في القائمة (المجلد للتمييز فقط، لا يُقرأ من القرص)
        file: &'static str,
        kind: Kind,
        /// هل يعتبره `is_junk_name` اسمًا رديئًا
        junk: bool,
        /// مجموعة التسمية؛ None = الاسم يبقى كما هو
        group: Option<NamingGroup>,
        /// الاسم الجديد؛ None = لا إعادة تسمية
        new_name: Option<&'static str>,
    }

    const REC: Option<NamingGroup> = Some(NamingGroup::Recording);

    const GOLDEN_NAMES: [GoldenName; 88] = [
        // ── 62 اسمًا من مكتبة علي (مموَّهة) ──
        GoldenName { file: "sample/AlbumArtSmall.jpg", kind: Kind::Image, junk: true, group: Some(NamingGroup::Junk), new_name: None },
        GoldenName { file: "sample/Folder.jpg", kind: Kind::Image, junk: false, group: None, new_name: None },
        GoldenName { file: "Studio Ensemble/Long Medley - Arr. Someone Else.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "music/طريق طويل امامي.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "music/كلام كثير at مكان بعيد.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "sample2/AlbumArtSmall.jpg", kind: Kind::Image, junk: true, group: Some(NamingGroup::Junk), new_name: None },
        GoldenName { file: "music/سراب .. فنان تجريبي.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "music/الليل معكم.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "music/انشودة قصيدة اتظن انك عندما تركتني وذهبت بعيدا فوق بقاياي اتظن نسيت هويتي.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "music/نعم صامد.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "radio site/SiteName.com 143.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "Artist Name - Topic/La Yahtaj.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "Artist Name - Topic/طال الليل والرحلة طويلة.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "الشيخ فلان/《قل يا عبادي الذين أسرفوا على أنفسهم...》.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "الشيخ فلان/إلا رسول الله ﷺ ــ كلام رائع ــ الشيخ فلان.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "الشيخ فلان/رسالة من الشيخ فلان عن الأحوال الجارية فى العالم الإسلامى هذه الأيام (1).mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "الشيخ فلان/رائعة كلامية في وصف زماننا ــ فلان الفلاني.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "القارئ فلان/فلان الفلاني (إن تعذبهم فإنهم عبادك وإن تغفرلهم فإنك أنت العزيزالحكيم) Reader Name (Quran) HD.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "القارئ فلان/وَيَوْمَ يُنفَخُ فِي الصُّورِ فَفَزِعَ مَن فِي السَّمَاوَاتِ وَمَن فِي الْأَرْضِ 🎙 القـــارئ ： ف.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "القارئ فلان/فلان الفلاني (ولو ترى إذ وقفوا على ربهم) 1440هـ.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/تـهـون الـحيـــــــــــــــــاة.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/ما ضـرّه.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/صبرا ً يا أمــــــــاه.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/هل رأيت الغصن ...؟.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/أنشودة تجريبية-2.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/أنشودة تجريبية-3.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/أبو عبد فلان.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/مسير.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/نشيد.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/بشرى.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "material/شامخ.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "studio lo/studio lo - 2026-09-12 23-31 - 0m07s (1).mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "studio lo/studio lo - 2026-09-12 23-31 - 0m07s.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/20250606 162959 IMG 2054.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/20250607 130354 IMG 2060.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/تسجيل صوتي - 2026-09-12 23-35 - 1h10m05s.mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-12 23-35 تسجيل صوتي") },
        GoldenName { file: "misc/آن الخشوع - ÃÏÇÁ æÃáÍÇä ÝáÇä ÇáÝáÇäí.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/هي فعلاً غريبة !!.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/XD نص تجريبي.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/03 اعطيته المكان واعطيته الموقع الحان الزمن الجميل.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/Small Tone.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/Small Tone (1).mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/Brisk Step (4).mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/Cut T2.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/plugged in.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/whiff.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/Bismillah Tone.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/16 - Salamu Alayka (Bonus Track - English Version - Vocals).mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/If Allah is with you.. Superb Reminder by Sheikh Someone Else - YouTube$`Q Q i i.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/Zafah Yemeniah - فلانة.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/وادي بعيد .. موسيقى حزينة (1).mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/دقة الستة Arab music.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "misc/رقصه على المزمار في عرس للجاليه اليمنيه بمدينه ما.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "review/Audio - 2026-09-12 23-26 - 0m09s.mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "review/Audio - 2026-09-12 23-26 - 0m09s (1).mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "review/AI Music - 2026-09-12 23-35 - 0m30s.mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-12 23-35 تسجيل صوتي") },
        GoldenName { file: "review/AI Music - 2026-09-12 23-35 - 0m30s (3).mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-12 23-35 تسجيل صوتي") },
        GoldenName { file: "recs/2026/2026-09-12 23-26 تسجيل صوتي.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "recs/2026/2026-09-12 23-26 تسجيل صوتي (1).mp3", kind: Kind::Audio, junk: true, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "recs/2026/2026-09-12 23-26 تسجيل صوتي (12).mp3", kind: Kind::Audio, junk: true, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "desktop.ini", kind: Kind::Other, junk: false, group: None, new_name: None },
        GoldenName { file: ".array/history", kind: Kind::Other, junk: false, group: None, new_name: None },
        // ── 26 نمطًا من الاختبارات الحالية ──
        GoldenName { file: "IMG-20240512-WA0003.jpg", kind: Kind::Image, junk: false, group: Some(NamingGroup::Whatsapp), new_name: Some("2024-05-12 واتساب") },
        GoldenName { file: "VID-20240512-WA0003.mp4", kind: Kind::Video, junk: false, group: Some(NamingGroup::Whatsapp), new_name: Some("2024-05-12 واتساب") },
        GoldenName { file: "Screenshot 2024-05-12 143005.png", kind: Kind::Image, junk: false, group: Some(NamingGroup::Screenshot), new_name: Some("2024-05-12 14-30 لقطة شاشة") },
        GoldenName { file: "لقطة شاشة 2024-05-12.png", kind: Kind::Image, junk: false, group: Some(NamingGroup::Screenshot), new_name: Some("2024-05-12 لقطة شاشة") },
        GoldenName { file: "IMG 2353.jpg", kind: Kind::Image, junk: false, group: Some(NamingGroup::Camera), new_name: None },
        GoldenName { file: "DSC_0042.jpg", kind: Kind::Image, junk: false, group: Some(NamingGroup::Camera), new_name: None },
        GoldenName { file: "IMG_20240101_093000.jpg", kind: Kind::Image, junk: false, group: Some(NamingGroup::Camera), new_name: Some("2024-01-01 09-30 IMG_20240101_093000") },
        GoldenName { file: "20260409_145348.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: Some("2026-04-09 14-53 تسجيل صوتي") },
        GoldenName { file: "٢٠٢٦٠٤٠٩_١٤٥٣٤٨.jpg", kind: Kind::Image, junk: true, group: Some(NamingGroup::Junk), new_name: Some("2026-04-09 14-53") },
        GoldenName { file: "03b510f8-88aa-4487-ab22-bd6b93174921.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "4749d951].jpg", kind: Kind::Image, junk: true, group: Some(NamingGroup::Junk), new_name: None },
        GoldenName { file: "YouTube (1).mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "Untitled - 1.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "Voice recording.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "تسجيل.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "مقطع صوتي.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "أ.jpg", kind: Kind::Image, junk: true, group: Some(NamingGroup::Junk), new_name: None },
        GoldenName { file: "a.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: None },
        GoldenName { file: "رد.mp3", kind: Kind::Audio, junk: false, group: None, new_name: None },
        GoldenName { file: "CV.pdf", kind: Kind::Document, junk: false, group: None, new_name: None },
        GoldenName { file: "ID.jpg", kind: Kind::Image, junk: false, group: None, new_name: None },
        GoldenName { file: "Audio - 2026-09-16 02-11 - 2h18m11s.mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-16 02-11 تسجيل صوتي") },
        GoldenName { file: "Recording - 2026-09-12 23-26 - 12m03s.mp3", kind: Kind::Audio, junk: false, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "Audio - 2026-09-12 23-26.mp3", kind: Kind::Audio, junk: true, group: REC, new_name: Some("2026-09-12 23-26 تسجيل صوتي") },
        GoldenName { file: "صورة - 2026-07-28.jpg", kind: Kind::Image, junk: false, group: None, new_name: None },
        GoldenName { file: "133649_466985853345771_200500525.jpg", kind: Kind::Image, junk: true, group: Some(NamingGroup::Junk), new_name: None },
    ];

    /// الناتج الحالي لكل اسم: التصنيف، والمجموعة، والاسم الجديد.
    /// الأسماء لا تُقرأ من القرص، فالمجموعة تقيس طبقة الأسماء وحدها.
    #[test]
    fn golden_naming_set_is_unchanged() {
        let options = Options::default();
        for g in GOLDEN_NAMES.iter() {
            let path = Path::new(g.file);
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
            // كما في `plan_with`: المجموعة والسياق يُحسبان على الاسم المنظَّف
            let clean = OrganizerEngine::clean_string(&stem);
            assert_eq!(naming::is_junk_name(&clean), g.junk, "{}: حكم الاسم الرديء تغيّر", g.file);
            assert_eq!(naming::naming_group(path, &clean, g.kind), g.group, "{}: مجموعة التسمية تغيّرت", g.file);
            let file = RawFileInfo {
                path: path.to_path_buf(),
                category: String::new(),
                track_index: None,
                new_stem: clean.clone(),
                kind: g.kind,
                naming_group: g.group,
                audio_tag_name: None,
                placeholder_context: naming::placeholder_context(&clean),
                extension: path.extension().unwrap_or_default().to_string_lossy().to_string(),
                ai: false,
            };
            assert_eq!(OrganizerEngine::trusted_name(&file, &options).as_deref(), g.new_name, "{}: الاسم الناتج تغيّر", g.file);
        }
    }

    /// قياس أساسي لزمن `plan_with` على نسخة من البيانات الحقيقية (قراءة فقط، بلا نقل).
    /// لا يعمل في cargo test العادي: يتطلب ARRAY_BASELINE_DIR ويخرج فورًا بدونه.
    #[test]
    fn baseline_timing() {
        let Some(dir) = std::env::var_os("ARRAY_BASELINE_DIR") else { return };
        let mut times = Vec::new();
        let mut moves = 0;
        // خمس قراءات متتابعة على نفس المجلد، ويُقاس كل استدعاء على حدة
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let plan = OrganizerEngine::plan_with(Path::new(&dir), &Options::default()).unwrap();
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            moves = plan.moves.len();
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("عدد الملفات في الخطة: {moves}");
        println!("أقل زمن: {:.1} ms", times[0]);
        println!("الوسيط: {:.1} ms", times[2]);
        println!("أكبر زمن: {:.1} ms", times[4]);
    }

    /// حارس تصادم البصمة: بقية الاختبارات تمر بالبصمة أولًا فلا تختبر same_bytes وحدها.
    /// ملفان بحجم واحد يختلفان في البايت الأخير فقط، وبعد أكثر من مخزن قراءة (64 KB).
    #[test]
    fn same_bytes_catches_a_difference_in_the_last_byte() {
        let root = temp_tree("same_bytes", &[]);
        let mut data = vec![7u8; 64 * 1024 + 10];
        fs::write(root.join("a.bin"), &data).unwrap();
        fs::write(root.join("b.bin"), &data).unwrap();
        *data.last_mut().unwrap() = 8;
        fs::write(root.join("c.bin"), &data).unwrap();

        assert!(OrganizerEngine::same_bytes(&root.join("a.bin"), &root.join("b.bin")));
        assert!(!OrganizerEngine::same_bytes(&root.join("a.bin"), &root.join("c.bin")));
        fs::remove_dir_all(&root).unwrap();
    }
}
