//! نظام التصميم: "مكتب مرتّب" — أداة هادئة ودقيقة، لون واحد للفعل الأساسي.
//! الألوان من أيقونة التطبيق (فيروزي وكهرماني)، بسمتين فاتحة وداكنة، وكل قيمة في مكان واحد.
//! الخط IBM Plex Sans Arabic مضمّن في البرنامج (يعمل بدون إنترنت)، وSegoe UI وTahoma احتياط.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use eframe::egui::{self, Color32, FontFamily, FontId, RichText, Rounding, Stroke, TextStyle};

use crate::i18n::{ar, tr};
use crate::icons::{self, Icon};
use crate::rtl;

/// ألوان سمة واحدة. نسب التباين للنص ≥ 4.5:1 على خلفيته
pub struct Palette {
    pub bg: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    /// خلفية داخل البطاقة (منطقة الإفلات، مربعات الأرقام)
    pub inset: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// لون التطبيق للأيقونات وشريط التقدم والتمييز
    pub accent: Color32,
    /// تعبئة الزر الأساسي (أغمق قليلاً ليبقى النص الأبيض واضحاً)
    pub primary: Color32,
    pub primary_hover: Color32,
    /// خلفية العنصر المختار في القائمة الجانبية
    pub selected: Color32,
    pub amber: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub chip: Color32,
    pub stripe: Color32,
    pub hover: Color32,
    pub toggle_off: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const DARK: Palette = Palette {
    bg: hex(0x0F141C),
    sidebar: hex(0x131A24),
    surface: hex(0x1A222E),
    inset: hex(0x141B25),
    border: hex(0x283444),
    text: hex(0xE2E8F0),
    muted: hex(0x8C9AAC),
    accent: hex(0x2BA0A0),
    primary: hex(0x1A7074),
    primary_hover: hex(0x17676B),
    selected: hex(0x1D3B44),
    amber: hex(0xF0B24A),
    success: hex(0x56BE78),
    danger: hex(0xE86056),
    chip: hex(0x222C3A),
    stripe: hex(0x1E2734),
    hover: hex(0x243040),
    toggle_off: hex(0x404C5E),
};

pub const LIGHT: Palette = Palette {
    bg: hex(0xF3F5F8),
    sidebar: hex(0xE9EDF2),
    surface: hex(0xFFFFFF),
    inset: hex(0xF6F8FA),
    border: hex(0xDCE2E9),
    text: hex(0x17202B),
    muted: hex(0x5B6776),
    accent: hex(0x1D7A7A),
    primary: hex(0x1D7A7A),
    primary_hover: hex(0x166464),
    selected: hex(0xD5ECEC),
    amber: hex(0x9A6110),
    success: hex(0x26784A),
    danger: hex(0xC2453B),
    chip: hex(0xEDF1F5),
    stripe: hex(0xF6F8FA),
    hover: hex(0xE6EBF0),
    toggle_off: hex(0xC3CCD6),
};

static IS_DARK: AtomicBool = AtomicBool::new(true);

/// ألوان السمة الحالية
pub fn pal() -> &'static Palette {
    if IS_DARK.load(Ordering::Relaxed) { &DARK } else { &LIGHT }
}

pub const RADIUS: f32 = 10.0;
const SEMIBOLD: &str = "semibold";

/// الخطوط: Segoe UI للنص، Segoe UI Semibold للعناوين، Tahoma للحروف العربية،
/// وخطوط egui الافتراضية احتياطاً للرموز
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut load = |name: &str, file: &str| -> bool {
        match std::fs::read(format!("C:\\Windows\\Fonts\\{file}")) {
            Ok(bytes) => {
                // تُحمَّل مرة وتبقى حتى الإغلاق؛ from_owned يجعل egui يحتفظ بثلاث نسخ من كل ملف
                fonts.font_data.insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_static(bytes.leak())));
                true
            }
            Err(_) => false,
        }
    };
    let regular = load("segoe", "segoeui.ttf");
    let semibold = load("segoe-semibold", "seguisb.ttf");
    let arabic = load("arabic", "tahoma.ttf");
    let arabic_bold = load("arabic-bold", "tahomabd.ttf");

    // IBM Plex Sans Arabic مضمّن في البرنامج (رخصة OFL في assets/fonts): عائلة واحدة للعربي واللاتيني،
    // ويأتي أولاً حتى لا يرسم Segoe UI الحروف العربية بخطه. Segoe وTahoma بعده احتياطاً
    fonts.font_data.insert("plex".to_owned(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/IBMPlexSansArabic-Regular.ttf"))));
    fonts.font_data.insert("plex-semibold".to_owned(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/IBMPlexSansArabic-SemiBold.ttf"))));
    let fallback: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let family = |lead: &str, main: Option<&str>, arabic: Option<&str>| -> Vec<String> {
        std::iter::once(lead).chain(main).chain(arabic).map(str::to_owned).chain(fallback.iter().cloned()).collect()
    };
    fonts.families.insert(
        FontFamily::Proportional,
        family("plex", regular.then_some("segoe"), arabic.then_some("arabic")),
    );
    fonts.families.insert(
        FontFamily::Name(SEMIBOLD.into()),
        family(
            "plex-semibold",
            semibold.then_some("segoe-semibold").or(regular.then_some("segoe")),
            arabic_bold.then_some("arabic-bold").or(arabic.then_some("arabic")),
        ),
    );
    if arabic {
        fonts.families.entry(FontFamily::Monospace).or_default().push("arabic".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// تطبيق السمة (تُستدعى عند البدء وعند تغيير الفاتح/الداكن)
pub fn apply(ctx: &egui::Context, dark: bool) {
    IS_DARK.store(dark, Ordering::Relaxed);
    // السمة يديرها التطبيق نفسه: تُثبَّت في egui حتى لا يبدّلها وحده عند تغيّر سمة ويندوز
    // (كان ذلك follow_system_theme: false قبل egui 0.34)
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    let p = pal();
    let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.inset;
    visuals.faint_bg_color = p.stripe;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.primary;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.hyperlink_color = p.accent;
    visuals.window_corner_radius = Rounding::same(14);
    visuals.window_stroke = Stroke::new(1.0_f32, p.border);
    visuals.window_shadow = egui::epaint::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if dark { 120 } else { 40 }) };
    visuals.popup_shadow = visuals.window_shadow;
    for w in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        w.corner_radius = Rounding::same(8);
    }
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.inactive.weak_bg_fill = p.chip;
    visuals.widgets.inactive.bg_fill = p.chip;
    visuals.widgets.hovered.weak_bg_fill = p.hover;
    visuals.widgets.hovered.bg_fill = p.hover;
    visuals.widgets.active.weak_bg_fill = p.selected;
    visuals.widgets.active.bg_fill = p.selected;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Heading, FontId::new(26.0, FontFamily::Name(SEMIBOLD.into()))),
        (TextStyle::Body, FontId::proportional(15.0)),
        (TextStyle::Button, FontId::proportional(15.0)),
        (TextStyle::Small, FontId::proportional(13.0)),
        (TextStyle::Monospace, FontId::monospace(14.0)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 7.0);
    style.spacing.interact_size.y = 30.0;
    // إذا أُغلق "إظهار الرسوم المتحركة" في ويندوز تصير كل الحركات فورية (كلها مبنية على animation_time)
    // shortcut: يُقرأ الإعداد عند البدء وعند تغيير السمة فقط، ويُراقب لحظياً إن احتاجه أحد
    if !system_animations() {
        style.animation_time = 0.0;
    }
    ctx.set_style(style);
}

/// السمة المطبّقة على شريط العنوان: 0 فاتح، 1 داكن، 2 لم تُطبّق بعد
static TITLE_BAR: AtomicU8 = AtomicU8::new(2);

/// شريط عنوان ويندوز يتبع السمة: داكن أو فاتح، وبلون خلفية التطبيق (لون الشريط يعمل في ويندوز 11 فقط).
/// تُستدعى كل إطار، ولا تعمل إلا عند تغيّر السمة؛ وإن لم تُعثر على النافذة بعد تُعاد في الإطار التالي.
#[cfg(windows)]
pub fn title_bar(dark: bool) {
    if TITLE_BAR.load(Ordering::Relaxed) == dark as u8 {
        return;
    }
    use std::ffi::c_void;
    type Hwnd = *mut c_void;
    #[link(name = "user32")]
    extern "system" {
        fn EnumThreadWindows(thread: u32, f: extern "system" fn(Hwnd, isize) -> i32, data: isize) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, value: *const c_void, size: u32) -> i32;
    }
    // نافذة هذا الخيط التي عنوانها "Array" (الخيط يملك نوافذ مخفية أخرى مثل نافذة IME)
    extern "system" fn find(hwnd: Hwnd, out: isize) -> i32 {
        let mut buf = [0u16; 16];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == "Array" {
            unsafe { *(out as *mut Hwnd) = hwnd };
            return 0;
        }
        1
    }
    let mut hwnd: Hwnd = std::ptr::null_mut();
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), find, &mut hwnd as *mut Hwnd as isize);
        if hwnd.is_null() {
            return;
        }
        let p = if dark { &DARK } else { &LIGHT };
        let on: i32 = dark as i32;
        // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE، 35 = DWMWA_CAPTION_COLOR (اللون بترتيب 0x00BBGGRR)
        DwmSetWindowAttribute(hwnd, 20, &on as *const i32 as *const c_void, 4);
        let [r, g, b, _] = p.bg.to_array();
        let color: u32 = r as u32 | (g as u32) << 8 | (b as u32) << 16;
        DwmSetWindowAttribute(hwnd, 35, &color as *const u32 as *const c_void, 4);
    }
    TITLE_BAR.store(dark as u8, Ordering::Relaxed);
}

/// هل إعداد ويندوز "إظهار الرسوم المتحركة" مفعّل (SPI_GETCLIENTAREAANIMATION)
#[cfg(windows)]
pub fn system_animations() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, win_ini: u32) -> i32;
    }
    let mut on: i32 = 1;
    // إن فشلت القراءة تبقى الحركة مفعّلة كما هي في ويندوز افتراضياً
    unsafe { SystemParametersInfoW(0x1042, 0, &mut on as *mut i32 as *mut std::ffi::c_void, 0) };
    on != 0
}

#[cfg(not(windows))]
pub fn system_animations() -> bool {
    true
}

/// نص عنوان بخط Semibold
pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(FontFamily::Name(SEMIBOLD.into())).size(size)
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(pal().muted)
}

// ---------- اللغة والاتجاه ----------

/// تجهيز نص من الواجهة للرسم: في العربية تُوصل الحروف ويُرتب النص من اليمين لليسار
pub fn show(text: &str) -> String {
    if ar() { rtl::rtl_line(text) } else { text.to_owned() }
}

/// اسم العنصر عند قارئ الشاشة: egui يعطيه النص المرسوم، وهو في العربية حروف مشكّلة مقلوبة
pub trait Speak: Sized {
    /// يعيد للعنصر أصل نصه إن كان قد مرّ بالتجهيز للعرض
    fn speak(self) -> Self;
    /// يسمّي العنصر بنص محدد (لسطر رُكّب من عدة أجزاء)
    fn speak_as(self, name: &str) -> Self;
}

impl Speak for egui::Response {
    fn speak(self) -> Self {
        self.ctx.accesskit_node_builder(self.id, |b| {
            if let Some(name) = b.label().and_then(rtl::original) {
                b.set_label(name);
            }
        });
        self
    }

    fn speak_as(self, name: &str) -> Self {
        self.ctx.accesskit_node_builder(self.id, |b| b.set_label(name));
        self
    }
}

/// نص الواجهة بلغتها الحالية، جاهز للرسم
pub fn t(en: &str, arabic: &str) -> String {
    show(tr(en, arabic))
}

/// صف أفقي يبدأ من بداية السطر: من اليمين في العربية ومن اليسار في الإنجليزية
pub fn row<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    if ar() {
        let size = egui::vec2(ui.available_size_before_wrap().x, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), add)
    } else {
        ui.horizontal(add)
    }
}

/// عمود محاذى لبداية السطر (اليمين في العربية)
pub fn column<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    ui.with_layout(egui::Layout::top_down(if ar() { egui::Align::Max } else { egui::Align::Min }), add)
}

/// فقرة تنتقل لأسطر جديدة. في العربية يُقسم النص بترتيب القراءة ثم يُعرض كل سطر من اليمين
pub fn para(ui: &mut egui::Ui, text: &str, size: f32, color: Color32, semibold: bool) {
    let family = if semibold { FontFamily::Name(SEMIBOLD.into()) } else { FontFamily::Proportional };
    let font = FontId::new(size, family);
    // الإنجليزية تمر بالتقسيم نفسه (بلا عكس) لتأخذ قاعدة «لا كلمة وحيدة في آخر الفقرة»
    let shape = |line: &str| if ar() { rtl::rtl_line(line) } else { line.to_string() };
    let width = ui.available_width().max(80.0);
    let lines = rtl::wrap_lines(text, width, |line| ui.fonts_mut(|f| f.layout_no_wrap(shape(line), font.clone(), color).size().x));
    column(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for line in lines {
            ui.add(egui::Label::new(RichText::new(shape(&line)).font(font.clone()).color(color)).wrap_mode(egui::TextWrapMode::Extend)).speak();
        }
    });
}

/// بطاقة: سطح بحدود رفيعة وزوايا مستديرة، ومحتواها محاذى لبداية السطر
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = pal();
    egui::Frame::none()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(12.0)
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            column(ui, add).inner
        })
        .inner
}

fn page_scroll_id() -> egui::Id {
    egui::Id::new("page-scroll-pending")
}

/// موضع تمرير الصفحة الظاهرة (للاختبارات)
#[cfg(test)]
pub fn page_offset_id() -> egui::Id {
    egui::Id::new("page-scroll-offset")
}

/// يطلب تمرير الصفحة الظاهرة بهذا القدر (موجب = لأسفل، لا نهائي = إلى الطرف)
pub fn scroll_page_by(ctx: &egui::Context, delta: f32) {
    ctx.data_mut(|d| {
        let pending = d.get_temp_mut_or_default::<f32>(page_scroll_id());
        *pending = if pending.is_finite() { *pending + delta } else { delta };
    });
    ctx.request_repaint();
}

/// منطقة تمرير الصفحة: عجلة الفأرة ولوحة اللمس أينما كان المؤشر، والسحب، ولوحة المفاتيح
pub fn page_scroll(ui: &mut egui::Ui, id: &str, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    let mut out = egui::ScrollArea::vertical().id_source(id).auto_shrink([false, false]).max_height(height).show(ui, add);
    let ctx = ui.ctx().clone();

    // المؤشر فوق القائمة أو شريط الأزرار: ما لم تستهلكه منطقة أخرى يمرّر الصفحة، إلا تحت نافذة تأكيد
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let free = pointer.is_some_and(|pos| ctx.layer_id_at(pos).map_or(true, |layer| layer == ui.layer_id()));
    let wheel = if free { ctx.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y)) } else { 0.0 };

    // المفاتيح: جزء من المسافة في كل إطار فيكون التمرير ناعماً (فوري إذا أُغلقت الحركة في ويندوز)
    let pending = ctx.data_mut(|d| d.remove_temp::<f32>(page_scroll_id())).unwrap_or(0.0);
    let smooth = ctx.style().animation_time > 0.0 && pending.is_finite() && pending.abs() > 1.0;
    let step = if smooth { pending * 0.35 } else { pending };
    if step != 0.0 || wheel != 0.0 {
        let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
        let before = out.state.offset.y;
        out.state.offset.y = (before + step - wheel).clamp(0.0, max);
        out.state.store(&ctx, out.id);
        // عند الطرف لا يبقى شيء معلّق
        if smooth && out.state.offset.y != before {
            scroll_page_by(&ctx, pending - step);
        }
        ctx.request_repaint();
    }
    #[cfg(test)]
    ctx.data_mut(|d| d.insert_temp(page_offset_id(), out.state.offset.y));
}

/// عنوان خطوة: رقم في دائرة ثم نص (النص يُمرَّر جاهزاً للرسم)
pub fn step_title(ui: &mut egui::Ui, number: &str, title: &str) {
    row(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 13.0, pal().primary);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, number, FontId::new(14.0, FontFamily::Name(SEMIBOLD.into())), Color32::WHITE);
        ui.label(strong(title, 17.0)).speak();
    });
}

/// عنوان قسم بأيقونة (النص يُمرَّر جاهزاً للرسم)
pub fn section_title(ui: &mut egui::Ui, icon: Icon, title: &str) {
    row(ui, |ui| {
        icons::show(ui, icon, 20.0, pal().accent);
        ui.label(strong(title, 17.0)).speak();
    });
}

/// نص بأيقونة صغيرة قبله (النص يُمرَّر جاهزاً للرسم)
pub fn icon_text(ui: &mut egui::Ui, icon: Icon, text: RichText, color: Color32) -> egui::Response {
    row(ui, |ui| {
        icons::show(ui, icon, 16.0, color);
        // النص الطويل (مثل المسارات) ينتقل لسطر جديد بدل تجاوز حافة البطاقة
        ui.add(egui::Label::new(text).wrap()).speak();
    })
    .response
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
}

/// زر بأيقونة: حالات واضحة للمرور والضغط والتركيز بلوحة المفاتيح والتعطيل.
/// text نص الواجهة كما هو (يُجهّز للعربية هنا)، والأيقونة على يمينه في العربية
pub fn button(ui: &mut egui::Ui, kind: Kind, icon: Option<Icon>, text: &str, enabled: bool) -> egui::Response {
    let p = pal();
    let shown = show(text);
    let font = FontId::new(15.0, if kind == Kind::Primary { FontFamily::Name(SEMIBOLD.into()) } else { FontFamily::Proportional });
    let probe = ui.painter().layout_no_wrap(shown.clone(), font.clone(), p.text);
    let icon_space = if icon.is_some() { 26.0 } else { 0.0 };
    let height = if kind == Kind::Primary { 42.0 } else { 36.0 };
    let width = (probe.size().x + icon_space + 32.0).max(if kind == Kind::Primary { 180.0 } else { 0.0 });
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    // اسم الزر لقارئ الشاشة وأدوات ويندوز
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));

    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    // انتقال ناعم للون hover (200ms، أو فوري إذا كانت حركة النظام موقوفة)
    let hover_time = if ui.style().animation_time > 0.0 { 0.2 } else { 0.0 };
    let hover_t = ui.ctx().animate_bool_with_time(response.id, hovered || pressed, hover_time);
    let (base, over, fg, border) = match kind {
        Kind::Primary if !enabled => (p.toggle_off, p.toggle_off, p.muted, Color32::TRANSPARENT),
        Kind::Primary => (p.primary, p.primary_hover, Color32::WHITE, Color32::TRANSPARENT),
        Kind::Secondary => (p.chip, if pressed { p.selected } else { p.hover }, if enabled { p.text } else { p.muted }, p.border),
        Kind::Ghost => (Color32::TRANSPARENT, if pressed { p.selected } else { p.hover }, if enabled { p.text } else { p.muted }, Color32::TRANSPARENT),
    };
    let fill = if enabled { lerp_color(base, over, hover_t) } else { base };
    // الضغط يصغّر المرسوم إلى 0.97 حول المركز فقط؛ الحجم المحجوز لا يتغيّر
    let rect_drawn = if pressed { egui::Rect::from_center_size(rect.center(), rect.size() * 0.97) } else { rect };
    ui.painter().rect(rect_drawn, 8.0, fill, Stroke::new(1.0_f32, border), egui::StrokeKind::Middle);
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 10.0, Stroke::new(2.0_f32, p.accent), egui::StrokeKind::Middle);
    }

    let text_width = probe.size().x;
    let left = rect.center().x - (text_width + icon_space) / 2.0;
    // الإنجليزية: [أيقونة] نص — العربية: نص [أيقونة]
    let (icon_x, text_x) = if ar() { (left + text_width + 8.0 + 9.0, left) } else { (left + 9.0, left + icon_space) };
    if let Some(icon) = icon {
        let icon_rect = egui::Rect::from_center_size(egui::pos2(icon_x, rect.center().y), egui::vec2(18.0, 18.0));
        icons::paint(ui.painter(), icon_rect, icon, fg, 0.0);
    }
    let galley = ui.painter().layout_no_wrap(shown, font, fg);
    ui.painter().galley(egui::pos2(text_x, rect.center().y - galley.size().y / 2.0), galley, fg);

    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// عنصر في القائمة الجانبية (الشريط الدال على الصفحة الحالية عند بداية السطر)
pub fn nav_item(ui: &mut egui::Ui, icon: Icon, text: &str, selected: bool, enabled: bool) -> egui::Response {
    let p = pal();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    // زر (يدعم أمر "الضغط" في أدوات ويندوز وقارئ الشاشة)، والحالة المختارة ظاهرة بصرياً
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    let hovered = enabled && response.hovered();
    let rtl = ar();
    if selected {
        ui.painter().rect_filled(rect, 8.0, p.selected);
        // المؤشر ينتقل بنعومة بين العناصر: موضع y يُحفظ بمعرّف ثابت ويُحرَّك في 200ms
        let y = animated_value(ui.ctx(), egui::Id::new("nav_indicator_y"), rect.center().y, 0.2, rect.center().y);
        let edge = if rtl { egui::pos2(rect.right() - 3.0, y - 10.0) } else { egui::pos2(rect.left(), y - 10.0) };
        ui.painter().rect_filled(egui::Rect::from_min_size(edge, egui::vec2(3.0, 20.0)), 2.0, p.accent);
    } else if hovered {
        ui.painter().rect_filled(rect, 8.0, p.hover);
    }
    if response.has_focus() {
        // إطار التركيز للوحة المفاتيح: خط رفيع شبه شفاف، لا إطار سميك يغطي العنصر المختار
        ui.painter().rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0_f32, p.accent.gamma_multiply(0.5)), egui::StrokeKind::Middle);
    }
    let color = if !enabled {
        p.muted.gamma_multiply(0.7)
    } else if selected {
        p.accent
    } else {
        p.muted
    };
    let icon_x = if rtl { rect.right() - 26.0 } else { rect.left() + 26.0 };
    let icon_rect = egui::Rect::from_center_size(egui::pos2(icon_x, rect.center().y), egui::vec2(20.0, 20.0));
    icons::paint(ui.painter(), icon_rect, icon, color, 0.0);
    let text_color = if !enabled { p.muted.gamma_multiply(0.7) } else if selected { p.text } else { p.muted };
    let font = FontId::new(15.5, if selected { FontFamily::Name(SEMIBOLD.into()) } else { FontFamily::Proportional });
    let (pos, align) = if rtl {
        (egui::pos2(rect.right() - 48.0, rect.center().y), egui::Align2::RIGHT_CENTER)
    } else {
        (egui::pos2(rect.left() + 48.0, rect.center().y), egui::Align2::LEFT_CENTER)
    };
    ui.painter().text(pos, align, show(text), font, text_color);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// مفتاح تشغيل/إيقاف مع عنوان وسطر شرح (المفتاح عند بداية السطر). النصوص كما هي، تُجهّز هنا
pub fn toggle_row(ui: &mut egui::Ui, enabled: bool, on: &mut bool, title: &str, help: &str) -> bool {
    let p = pal();
    let mut changed = false;
    let mut draw = |ui: &mut egui::Ui| {
        let size = egui::vec2(44.0, 24.0);
        let (rect, response) = ui.allocate_exact_size(size, if enabled { egui::Sense::click() } else { egui::Sense::hover() });
        if response.clicked() {
            *on = !*on;
            changed = true;
        }
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, title));
        let t = ui.ctx().animate_bool(response.id, *on);
        let fill = if !enabled { p.toggle_off.gamma_multiply(0.6) } else { lerp_color(p.toggle_off, p.primary, t) };
        ui.painter().rect_filled(rect, 12.0, fill);
        if response.has_focus() {
            ui.painter().rect_stroke(rect.expand(2.0), 14.0, Stroke::new(2.0_f32, p.accent), egui::StrokeKind::Middle);
        }
        // في العربية "تشغيل" هو جهة اليسار، كما في ويندوز بالعربية
        let (off_x, on_x) = if ar() { (rect.right() - 12.0, rect.left() + 12.0) } else { (rect.left() + 12.0, rect.right() - 12.0) };
        let x = egui::lerp(off_x..=on_x, t);
        ui.painter().circle_filled(egui::pos2(x, rect.center().y), 9.0, if enabled { Color32::WHITE } else { p.muted });
        if enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        column(ui, |ui| {
            ui.label(strong(show(title), 15.0).color(if enabled { p.text } else { p.muted })).speak();
            para(ui, help, 13.0, p.muted, false);
        });
    };
    // صف بارتفاع المحتوى: المفتاح ثم النصوص
    if ar() {
        let width = ui.available_width();
        ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::right_to_left(egui::Align::Min), |ui| draw(ui));
    } else {
        ui.horizontal_top(|ui| draw(ui));
    }
    changed
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    // مخلوط مسبق الضرب، فينتقل الشفاف إلى لون hover بلا وميض أسود (زر Ghost)
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// حركة قيمة واحدة بمعرّف ثابت وبمنحنى ease-out: تبدأ من `first` عند أول ظهور،
/// وتعدّ من موضعها الحالي إذا تغيّر الهدف، وتصير فورية إذا كانت حركة النظام موقوفة
/// (`animation_time == 0`). المدة بالثواني.
pub fn animated_value(ctx: &egui::Context, id: egui::Id, target: f32, seconds: f32, first: f32) -> f32 {
    let seconds = if ctx.style().animation_time > 0.0 { seconds } else { 0.0 };
    if seconds <= 0.0 {
        return target;
    }
    let now = ctx.input(|i| i.time);
    let key = id.with("animated_value");
    let (from, start) = match ctx.memory(|m| m.data.get_temp::<(f32, f64, f32)>(key)) {
        None => (first, now),
        Some((from, start, goal)) if goal != target => (from + (goal - from) * ease_out(progress(now, start, seconds)), now),
        Some((from, start, _)) => (from, start),
    };
    let t = progress(now, start, seconds);
    ctx.memory_mut(|m| m.data.insert_temp(key, (from, start, target)));
    if t < 1.0 {
        ctx.request_repaint();
    }
    from + (target - from) * ease_out(t)
}

/// ينسى الحركة السابقة: أول ظهور بعدها يكون في موضعه مباشرة
fn forget_animation(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove_temp::<(f32, f64, f32)>(id.with("animated_value")));
}

fn progress(now: f64, start: f64, seconds: f32) -> f32 {
    ((now - start) as f32 / seconds).clamp(0.0, 1.0)
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// مربع إحصاء: أيقونة ورقم كبير ووصف (الوصف كما هو، يُجهّز هنا)
pub fn stat(ui: &mut egui::Ui, width: f32, icon: Icon, value: usize, label: &str, color: Color32) {
    let p = pal();
    egui::Frame::none()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(RADIUS)
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            // داخل صف أفقي: المحتوى عمودي والعرض ثابت حتى لا يتجاوز الصف حافة النافذة
            ui.set_width(width);
            column(ui, |ui| {
                row(ui, |ui| {
                    icons::show(ui, icon, 18.0, color);
                    // الصفر بلون باهت بدل لونه، والرقم يشغل عرض خاناته دائمًا فلا يهتز أثناء العد
                    let color = if value == 0 { p.muted } else { color };
                    // العد التصاعدي عند أول ظهور: 400ms استثناء صريح في الخطة، ومرة واحدة لكل بطاقة
                    let counted = animated_value(ui.ctx(), ui.make_persistent_id(("stat", label)), value as f32, 0.4, 0.0);
                    let font = FontId::new(24.0, FontFamily::Name(SEMIBOLD.into()));
                    let cell = ui.painter().layout_no_wrap("0".repeat(value.to_string().len()), font.clone(), color).size().x;
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(cell, 28.0), egui::Sense::hover());
                    // الرقم يُرسم رسمًا، فيُعطى لقارئ الشاشة قيمته النهائية نصًا
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, value.to_string()));
                    let galley = ui.painter().layout_no_wrap((counted.round() as usize).to_string(), font, color);
                    let x = if ar() { rect.right() - galley.size().x } else { rect.left() };
                    ui.painter().galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
                });
                let caption = egui::Label::new(RichText::new(show(label)).small().color(p.muted));
                ui.add(if ar() { caption } else { caption.truncate() }).speak();
            });
        });
}

/// شارة صغيرة بأيقونة (النص جاهز للرسم). حجمها يُحسب قبل وضعها حتى ينتقل الصف لسطر جديد
pub fn chip(ui: &mut egui::Ui, icon: Icon, text: &str) {
    let p = pal();
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(13.0), p.text);
    let size = egui::vec2(galley.size().x + 44.0, 30.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(rect, 15.0, p.chip);
    let (icon_x, text_x) = if ar() { (rect.right() - 19.0, rect.left() + 12.0) } else { (rect.left() + 19.0, rect.left() + 32.0) };
    let icon_rect = egui::Rect::from_center_size(egui::pos2(icon_x, rect.center().y), egui::vec2(15.0, 15.0));
    icons::paint(ui.painter(), icon_rect, icon, p.accent, 0.0);
    ui.painter().galley(egui::pos2(text_x, rect.center().y - galley.size().y / 2.0), galley, p.text);
}

/// عرض شارة بنصها كما تُرسم
pub fn chip_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(13.0), pal().text).size().x + 44.0
}

/// شارات في سطور: كل سطر يبدأ من بداية السطر، ولا يبقى في آخره شارة واحدة
pub fn chip_grid(ui: &mut egui::Ui, chips: &[(Icon, String)]) {
    let gap = ui.spacing().item_spacing.x;
    let widths: Vec<f32> = chips.iter().map(|(_, text)| chip_width(ui, text)).collect();
    for row in balanced_rows(&widths, gap, ui.available_width()) {
        theme_row_chips(ui, &row, chips, gap);
    }
}

fn theme_row_chips(ui: &mut egui::Ui, indices: &[usize], chips: &[(Icon, String)], gap: f32) {
    row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for &i in indices {
            let (icon, text) = &chips[i];
            chip(ui, *icon, text);
        }
    });
}

/// حزم العروض في سطور بترتيبها، ثم نقل شارة من السطر السابق إن بقي سطر أخير بشارة واحدة
fn balanced_rows(widths: &[f32], gap: f32, avail: f32) -> Vec<Vec<usize>> {
    let width_of = |row: &Vec<usize>| row.iter().map(|&i| widths[i]).sum::<f32>() + gap * (row.len() as f32 - 1.0);
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, w) in widths.iter().enumerate() {
        if let Some(row) = rows.last_mut() {
            if used + gap + w <= avail {
                used += gap + w;
                row.push(i);
                continue;
            }
        }
        rows.push(vec![i]);
        used = *w;
    }
    while rows.len() >= 2 {
        let last = rows.len() - 1;
        if rows[last].len() != 1 || rows[last - 1].len() < 2 {
            break;
        }
        let moved = rows[last - 1].pop().expect("row is not empty");
        rows[last].insert(0, moved);
        if width_of(&rows[last]) > avail {
            rows[last - 1].push(moved);
            break;
        }
    }
    rows
}

/// اختيار من عدة خيارات متجاورة (مثل: System / Light / Dark)، الأول عند بداية السطر
pub fn segmented(ui: &mut egui::Ui, options: &[&str], selected: &mut usize) -> bool {
    let p = pal();
    let mut changed = false;
    let id = ui.next_auto_id().with("segmented");
    // العرض يُحسب مسبقاً ليأخذ المكوّن عرض محتواه فقط (يتوسّط في شاشة الترحيب ويُحاذى لبداية السطر في غيرها)
    let width: f32 = options
        .iter()
        .map(|o| ui.painter().layout_no_wrap(rtl::for_display(o), FontId::proportional(14.0), p.text).size().x + 28.0)
        .sum::<f32>()
        + 2.0 * (options.len().saturating_sub(1)) as f32
        + 6.0;
    ui.allocate_ui(egui::vec2(width, 36.0), |ui| {
        egui::Frame::none().fill(p.chip).rounding(9.0).inner_margin(egui::Margin::same(3)).show(ui, |ui| {
            // بعرض محتواه فقط (يتوسّط في شاشة الترحيب)، والخيار الأول عند بداية السطر
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // التمييز ينزلق تحت النصوص إلى الخيار المختار. إن تغيّر العرض أو الترتيب (تبديل اللغة) يظهر في مكانه مباشرة
                let origin = ui.max_rect().left();
                let highlight = ui.painter().add(egui::Shape::Noop);
                let layout = (ar(), width.to_bits());
                let same = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(id, layout), layout) == layout);
                let order: Vec<usize> = if ar() { (0..options.len()).rev().collect() } else { (0..options.len()).collect() };
                for i in order {
                    let option = &options[i];
                    let active = *selected == i;
                    let label = rtl::for_display(option);
                    let galley = ui.painter().layout_no_wrap(label.clone(), FontId::proportional(14.0), p.text);
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 28.0, 30.0), egui::Sense::click());
                    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, active, *option));
                    if active {
                        let slide = |name: &str, goal: f32| {
                            let id = id.with(name);
                            if !same {
                                forget_animation(ui.ctx(), id);
                            }
                            animated_value(ui.ctx(), id, goal, 0.18, goal)
                        };
                        let (x, w) = (origin + slide("x", rect.left() - origin), slide("w", rect.width()));
                        let shown = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, rect.height()));
                        ui.painter().set(highlight, egui::Shape::Rect(egui::epaint::RectShape::new(shown, 7.0, p.surface, Stroke::new(1.0_f32, p.border), egui::StrokeKind::Middle)));
                    } else if response.hovered() {
                        ui.painter().rect_filled(rect, 7.0, p.hover);
                    }
                    let color = if active { p.text } else { p.muted };
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(14.0), color);
                    if response.clicked() && !active {
                        *selected = i;
                        changed = true;
                    }
                    response.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            });
        });
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f64 {
        let channel = |v: u8| {
            let s = v as f64 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// نص الواجهة يحقق 4.5:1 على خلفياته في السمتين
    #[test]
    fn text_contrast_meets_wcag_aa() {
        for p in [&DARK, &LIGHT] {
            for bg in [p.bg, p.surface, p.sidebar, p.inset, p.chip] {
                assert!(contrast(p.text, bg) >= 4.5);
                assert!(contrast(p.muted, bg) >= 4.5, "muted on {bg:?}: {:.2}", contrast(p.muted, bg));
            }
            for c in [p.accent, p.amber, p.success, p.danger] {
                assert!(contrast(c, p.surface) >= 4.5, "{c:?} on surface: {:.2}", contrast(c, p.surface));
            }
            assert!(contrast(Color32::WHITE, p.primary) >= 4.5, "white on primary: {:.2}", contrast(Color32::WHITE, p.primary));
            assert!(contrast(Color32::WHITE, p.primary_hover) >= 4.5);
        }
    }

    /// العد التصاعدي: يبدأ من الصفر، يتقدّم أسرع في أوله (ease-out)، وينتهي عند الهدف
    #[test]
    fn animated_value_counts_from_zero_to_target() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("count_test");
        let sample = |time: f64| {
            ctx.begin_frame(egui::RawInput { time: Some(time), ..Default::default() });
            let value = animated_value(&ctx, id, 100.0, 0.4, 0.0);
            let _ = ctx.end_frame();
            value
        };
        assert_eq!(sample(0.0), 0.0);
        let half = sample(0.2);
        assert!(half > 50.0 && half < 100.0, "half = {half}");
        assert_eq!(sample(1.0), 100.0);
    }

    /// الشارات: لا يبقى سطر أخير بشارة واحدة، والترتيب محفوظ
    #[test]
    fn chip_rows_never_leave_a_single_widow() {
        let widths = [100.0, 100.0, 100.0, 100.0, 100.0];
        let rows = balanced_rows(&widths, 10.0, 450.0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], vec![0, 1, 2]);
        assert_eq!(rows[1], vec![3, 4]);

        // سطر واحد يتّسع لكل الشارات: لا تغيير
        let rows = balanced_rows(&widths, 10.0, 1000.0);
        assert_eq!(rows, vec![vec![0, 1, 2, 3, 4]]);
    }

    /// انتقال hover: الشفاف يبقى شفافًا في أوله ولا يقفز إلى اللون دفعة واحدة
    #[test]
    fn hover_mix_respects_alpha() {
        let hover = Color32::from_rgb(0x24, 0x30, 0x40);
        assert_eq!(lerp_color(Color32::TRANSPARENT, hover, 0.0).a(), 0);
        let mid = lerp_color(Color32::TRANSPARENT, hover, 0.5);
        assert!(mid.a() > 0 && mid.a() < 255);
        assert_eq!(lerp_color(Color32::RED, Color32::GREEN, 1.0), Color32::GREEN);
    }

    /// التمييز ينزلق عند الاختيار، ويظهر في مكانه مباشرة إذا تغيّر عرض الخيارات (تبديل اللغة)
    #[test]
    fn segmented_highlight_slides_but_snaps_on_a_new_layout() {
        // الاتجاهان: يسار ويمين (العربية)
        for side in [egui::Align::Min, egui::Align::Max] {
            let ctx = egui::Context::default();
            let mut time = 0.0;
            let mut left = |options: &[&str], mut selected: usize| {
                time += 0.016;
                let out = ctx.run(egui::RawInput { time: Some(time), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| ui.with_layout(egui::Layout::top_down(side), |ui| segmented(ui, options, &mut selected)));
                });
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill == pal().surface => Some(r.rect.left()).filter(|x| x.is_finite()),
                    _ => None,
                })
            };
            let short = ["one", "two", "three"];
            left(&short, 0);
            let first = left(&short, 0).unwrap();
            left(&short, 2);
            let mid = left(&short, 2).unwrap();
            let end = (0..30).map(|_| left(&short, 2).unwrap()).last().unwrap();
            assert!(first != mid && mid != end && (first < mid) == (mid < end), "لم ينزلق: {first} {mid} {end}");
            let long = ["a longer one", "a longer two", "a longer three"];
            let snapped = left(&long, 1).unwrap();
            assert_eq!(left(&long, 1).unwrap(), snapped);
        }
    }
}
