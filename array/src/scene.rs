//! مشهد الترتيب: بطاقات صغيرة تطير من كومة مبعثرة إلى مجلدات الفئات، وتعود منها عند التراجع.
//! زخرفي: لا يمثّل كل ملف بعينه ولا يلمس النقل؛ يقرأ الوقت ونسبة الإنجاز فقط، والعدد الدقيق في شريط التقدّم.

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Rounding, Shape, Stroke, Vec2};

use crate::i18n::ar;
use crate::icons::{self, Icon};
use crate::theme::{self, pal};

const HEIGHT: f32 = 210.0;
const MAX_WIDTH: f32 = 780.0;
/// موجات متتابعة، في كل موجة بطاقة لكل مجلد تصل كلها معًا. العدد ثابت مهما كان عدد الملفات
const WAVES: usize = 2;
/// ثواني الرحلة الواحدة
const TRIP: f32 = 1.5;
const CARD: Vec2 = vec2(28.0, 36.0);
const FOLDER: Vec2 = vec2(84.0, 58.0);
/// الكومة: إزاحة كل بطاقة عن مركزها وميلها (من الأسفل إلى الأعلى)
const PILE: [(f32, f32, f32); 5] = [(-24.0, 9.0, -0.34), (23.0, 11.0, 0.27), (-9.0, -7.0, 0.12), (13.0, -12.0, -0.18), (0.0, 3.0, 0.3)];

/// تقدّم الموجة في رحلتها الآن (0..1)، أو None إن لم تنطلق بعد
fn flight(seconds: f32, wave: usize) -> Option<f32> {
    let turns = seconds / TRIP - wave as f32 / WAVES as f32;
    (turns >= 0.0).then(|| turns.fract())
}

/// موضع الشيء على عرض المشهد: من البداية إلى النهاية باتجاه اللغة
fn at(rect: Rect, share: f32, y: f32, rtl: bool) -> Pos2 {
    let x = rect.width() * if rtl { 1.0 - share } else { share };
    pos2(rect.left() + x, rect.bottom() - y)
}

fn pile_center(rect: Rect, rtl: bool) -> Pos2 {
    at(rect, 0.12, 62.0, rtl)
}

fn folder_center(rect: Rect, folder: usize, folders: usize, rtl: bool) -> Pos2 {
    at(rect, 0.27 + 0.73 * (folder as f32 + 0.5) / folders as f32, 56.0, rtl)
}

/// موضع البطاقة على القوس بين الكومة (0) والمجلد (1)
fn arc(from: Pos2, to: Pos2, t: f32) -> Pos2 {
    from + (to - from) * t - vec2(0.0, 400.0 * t * (1.0 - t))
}

/// يرسم المشهد. `done` نسبة المنجز: تصغر الكومة وتظهر الأوراق في المجلدات بقدرها (والعكس في التراجع).
/// إذا أُغلقت الحركة في ويندوز لا تطير بطاقات، ويبقى المشهد ثابتًا يتبع النسبة.
pub fn show(ui: &mut egui::Ui, folders: &[(Icon, String)], seconds: f32, done: f32, restoring: bool) {
    let p = pal();
    let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), egui::Sense::hover());
    let rect = Rect::from_center_size(full.center(), vec2(full.width().min(MAX_WIDTH), HEIGHT));
    let (painter, rtl, n) = (ui.painter(), ar(), folders.len());
    let tidy = if restoring { 1.0 - done } else { done };
    let pile = pile_center(rect, rtl);

    for (folder, _) in folders.iter().enumerate() {
        folder_back(painter, folder_center(rect, folder, n, rtl), (tidy * 3.0).ceil() as usize, rtl);
    }
    let left = ((1.0 - tidy) * PILE.len() as f32).ceil() as usize;
    for (i, (x, y, tilt)) in PILE.iter().enumerate().take(left) {
        paper(painter, pile + vec2(*x, *y), *tilt, folders[i % n].0, p.amber, 1.0);
    }

    // البطاقة مائلة وكهرمانية وهي مبعثرة، وتعتدل وتصير بلون التطبيق حين تصل مجلدها (مثل أيقونة البرنامج)
    let mut landing = 0.0_f32;
    if ui.style().animation_time > 0.0 {
        for wave in 0..WAVES {
            let Some(t) = flight(seconds, wave) else { continue };
            let t = t * t * (3.0 - 2.0 * t);
            let t = if restoring { 1.0 - t } else { t };
            let color = theme::lerp_color(p.amber, p.accent, t);
            for (i, (icon, _)) in folders.iter().enumerate() {
                let (x, y, tilt) = PILE[i % PILE.len()];
                let pos = arc(pile + vec2(x, y), folder_center(rect, i, n, rtl) + vec2(0.0, 6.0), t);
                paper(painter, pos, tilt * (1.0 - t), *icon, color, (t * 10.0).min(1.0));
            }
            landing = landing.max((t - 0.8) / 0.2);
        }
        ui.ctx().request_repaint();
    }
    for (i, (icon, title)) in folders.iter().enumerate() {
        folder_front(painter, folder_center(rect, i, n, rtl), *icon, title, landing);
    }
}

/// ورقة صغيرة بأيقونة نوعها
fn paper(painter: &egui::Painter, center: Pos2, tilt: f32, icon: Icon, color: Color32, alpha: f32) {
    let p = pal();
    let turn = egui::emath::Rot2::from_angle(tilt);
    let half = CARD / 2.0;
    let corners = [vec2(-half.x, -half.y), vec2(half.x, -half.y), vec2(half.x, half.y), vec2(-half.x, half.y)];
    let points = corners.iter().map(|c| center + turn * *c).collect();
    painter.add(Shape::convex_polygon(points, p.surface.gamma_multiply(alpha), Stroke::new(1.25_f32, color.gamma_multiply(alpha))));
    icons::paint(painter, Rect::from_center_size(center, vec2(18.0, 18.0)), icon, color.gamma_multiply(alpha), tilt);
}

fn folder_back(painter: &egui::Painter, center: Pos2, papers: usize, rtl: bool) {
    let p = pal();
    let body = Rect::from_center_size(center, FOLDER);
    let border = Stroke::new(1.0_f32, p.border);
    // لسان المجلد عند بداية السطر
    let x = if rtl { body.right() - 34.0 } else { body.left() };
    painter.rect(Rect::from_min_size(pos2(x, body.top() - 7.0), vec2(34.0, 18.0)), 5.0, p.chip, border, egui::StrokeKind::Middle);
    painter.rect(body, 8.0, p.chip, border, egui::StrokeKind::Middle);
    for i in 0..papers {
        let sheet = Rect::from_center_size(pos2(center.x, body.top() + 22.0 - 5.0 * i as f32), vec2(66.0 - 6.0 * i as f32, 30.0));
        painter.rect(sheet, 3.0, p.surface, border, egui::StrokeKind::Middle);
    }
}

fn folder_front(painter: &egui::Painter, center: Pos2, icon: Icon, title: &str, landing: f32) {
    let p = pal();
    let body = Rect::from_center_size(center, FOLDER);
    let front = Rect::from_min_max(pos2(body.left(), body.top() + 14.0), body.max);
    let rounding = Rounding { nw: 4, ne: 4, sw: 8, se: 8 };
    painter.rect(front, rounding, p.selected, Stroke::new(1.0 + landing.max(0.0), theme::lerp_color(p.border, p.accent, landing.max(0.0))), egui::StrokeKind::Middle);
    icons::paint(painter, Rect::from_center_size(front.center(), vec2(24.0, 24.0)), icon, p.accent, 0.0);
    painter.text(pos2(center.x, body.bottom() + 6.0), Align2::CENTER_TOP, theme::show(title), FontId::proportional(13.0), p.muted);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// في أصغر نافذة وأكبرها، بالاتجاهين: كل رحلة تبدأ من الكومة وتنتهي في مجلدها ولا تخرج من المشهد
    #[test]
    fn cards_fly_from_the_pile_into_a_folder_inside_the_scene() {
        for width in [500.0, MAX_WIDTH] {
            let rect = Rect::from_min_size(pos2(40.0, 100.0), vec2(width, HEIGHT));
            for (rtl, folders) in [(false, 1), (true, 1), (false, 4), (true, 4)] {
                for folder in 0..folders {
                    let pile = pile_center(rect, rtl) + vec2(PILE[folder].0, PILE[folder].1);
                    let to = folder_center(rect, folder, folders, rtl);
                    assert_eq!(arc(pile, to, 0.0), pile);
                    assert!(arc(pile, to, 1.0).distance(to) < 0.01);
                    assert_eq!(to.x < pile.x, rtl, "اتجاه المشهد لا يتبع اللغة");
                    assert!(rect.contains_rect(Rect::from_center_size(to, FOLDER)));
                    for step in 0..=20 {
                        let card = Rect::from_center_size(arc(pile, to, step as f32 / 20.0), CARD);
                        assert!(rect.contains_rect(card), "خرجت البطاقة من المشهد: {card:?}");
                    }
                }
            }
        }
    }

    /// الموجة الأولى تنطلق فورًا والتي بعدها لاحقًا، والتقدّم بين 0 و1 مهما طال النقل
    #[test]
    fn waves_start_one_after_the_other() {
        assert!(flight(0.0, 0).is_some() && flight(0.0, 1).is_none() && flight(TRIP, 1).is_some());
        for step in 0..500 {
            for wave in 0..WAVES {
                assert!(flight(step as f32 * 73.1, wave).map_or(true, |t| (0.0..1.0).contains(&t)));
            }
        }
    }
}
