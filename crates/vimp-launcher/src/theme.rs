//! The launcher's look: translucent dark panels over a darkened GTA VI scene, Vice pink as the
//! accent, the drawn logo and icons, and the small widgets the window is built from (chips,
//! buttons, cards, ping bars, tiles). The only images are the background scene and the news
//! picture (assets/, from the game's loading screens); no font files are shipped.

use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, epaint::Mesh, pos2, vec2,
};

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const BG: Color32 = rgb(0x13, 0x13, 0x18);
pub const RAIL: Color32 = rgb(0x0c, 0x0c, 0x10);
pub const PANEL: Color32 = rgb(0x18, 0x18, 0x1f);
pub const CARD: Color32 = rgb(0x1f, 0x1f, 0x28);
pub const CARD_HI: Color32 = rgb(0x27, 0x27, 0x32);
pub const ROW_HOVER: Color32 = rgb(0x21, 0x21, 0x2a);
pub const ROW_SEL: Color32 = rgb(0x2a, 0x1e, 0x2d);
pub const LINE: Color32 = rgb(0x2b, 0x2b, 0x36);
pub const TEXT: Color32 = rgb(0xee, 0xee, 0xf4);
pub const DIM: Color32 = rgb(0x93, 0x93, 0xa4);
pub const FAINT: Color32 = rgb(0x5c, 0x5c, 0x6b);
/// The accent: Vice pink, with cyan and violet beside it.
pub const PINK: Color32 = rgb(0xff, 0x3d, 0x8b);
pub const PINK_DARK: Color32 = rgb(0xc4, 0x1f, 0x67);
pub const CYAN: Color32 = rgb(0x2b, 0xd9, 0xe8);
pub const VIOLET: Color32 = rgb(0x8b, 0x4d, 0xff);
pub const GREEN: Color32 = rgb(0x4c, 0xd9, 0x7b);
pub const AMBER: Color32 = rgb(0xf5, 0xb8, 0x3d);
pub const RED: Color32 = rgb(0xff, 0x5a, 0x5f);

/// A flat dark panel over the background photo, `a` its opacity.
pub fn glass(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(20, 19, 29, a)
}

/// A lighter panel (buttons, rows under the pointer).
pub fn glass_hi(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(52, 50, 66, a)
}

/// A list row over the photo (a touch of the accent in it), and under the pointer.
pub fn row_fill(hover: bool) -> Color32 {
    if hover { Color32::from_rgba_unmultiplied(66, 44, 72, 225) } else { Color32::from_rgba_unmultiplied(40, 26, 46, 200) }
}

/// The accent buttons' fill (Connect, Filter).
pub const ACCENT: Color32 = rgb(0xd4, 0x17, 0x68);
/// Text in the accent (server names, Play).
pub const ACCENT_TEXT: Color32 = rgb(0xf2, 0x4e, 0x96);
/// A selected row in a menu (the Filter menu's tags).
pub const PICKED: Color32 = rgb(0x1f, 0x7a, 0x5a);

/// The semibold family (Segoe UI Semibold when Windows has it).
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, bold())
}

/// Fonts: Windows' own Segoe UI if it is there (nothing is shipped), else egui's.
pub fn fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    let fonts_dir = std::env::var_os("WINDIR").map(|w| std::path::PathBuf::from(w).join("Fonts"));
    let read = |name: &str| fonts_dir.as_ref().and_then(|d| std::fs::read(d.join(name)).ok());
    let regular = read("segoeui.ttf");
    let semibold = read("seguisb.ttf").or_else(|| read("segoeuib.ttf"));
    let fallback = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(r) = regular {
        defs.font_data.insert("ui".into(), Arc::new(egui::FontData::from_owned(r)));
        defs.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    let mut bold_list = fallback;
    if let Some(b) = semibold {
        defs.font_data.insert("ui-bold".into(), Arc::new(egui::FontData::from_owned(b)));
        bold_list.insert(0, "ui-bold".into());
    } else if defs.font_data.contains_key("ui") {
        bold_list.insert(0, "ui".into());
    }
    defs.families.insert(bold(), bold_list);
    ctx.set_fonts(defs);
}

/// The dark theme.
pub fn apply(ctx: &egui::Context) {
    fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        use egui::TextStyle;
        s.text_styles = [
            (TextStyle::Heading, font(22.0)),
            (TextStyle::Body, font(14.0)),
            (TextStyle::Button, font(14.0)),
            (TextStyle::Small, font(12.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        let v = &mut s.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(10);
        v.extreme_bg_color = rgb(0x0e, 0x0e, 0x13);
        v.faint_bg_color = rgb(0x1a, 0x1a, 0x21);
        v.hyperlink_color = CYAN;
        v.selection.bg_fill = PINK.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, PINK);
        v.warn_fg_color = AMBER;
        v.error_fg_color = RED;
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        for (st, fill) in [(&mut w.inactive, CARD), (&mut w.hovered, CARD_HI), (&mut w.active, rgb(0x31, 0x31, 0x3e)), (&mut w.open, CARD_HI)] {
            st.bg_fill = fill;
            st.weak_bg_fill = fill;
            st.bg_stroke = Stroke::new(1.0, LINE);
            st.corner_radius = CornerRadius::same(6);
            st.fg_stroke = Stroke::new(1.0, TEXT);
            st.expansion = 0.0;
        }
        w.hovered.bg_stroke = Stroke::new(1.0, PINK.gamma_multiply(0.6));
        w.inactive.fg_stroke = Stroke::new(1.0, rgb(0xd8, 0xd8, 0xe2));
    });
}

/// A colour between `a` and `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// A rectangle with a colour at each corner (top left, top right, bottom right, bottom left).
pub fn gradient(p: &egui::Painter, r: Rect, c: [Color32; 4]) {
    let mut m = Mesh::default();
    for (pos, col) in [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].into_iter().zip(c) {
        m.colored_vertex(pos, col);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
}

/// The outline of a rounded rectangle, as points.
fn rounded_path(r: Rect, radius: f32) -> Vec<Pos2> {
    let rad = radius.min(r.width() / 2.0).min(r.height() / 2.0);
    let mut pts = Vec::new();
    let corners = [(r.right_bottom() - vec2(rad, rad), 0.0), (r.left_bottom() + vec2(rad, -rad), 90.0), (r.left_top() + vec2(rad, rad), 180.0), (r.right_top() + vec2(-rad, rad), 270.0)];
    for (c, start) in corners {
        for i in 0..=6 {
            let a = (start + 90.0 * i as f32 / 6.0f32).to_radians();
            pts.push(c + vec2(a.cos(), a.sin()) * rad);
        }
    }
    pts
}

/// A rounded rectangle filled with a diagonal gradient from `a` (top left) to `b` (bottom right).
pub fn rounded_gradient(p: &egui::Painter, r: Rect, radius: f32, a: Color32, b: Color32) {
    let pts = rounded_path(r, radius);
    let mut m = Mesh::default();
    let along = |q: Pos2| {
        let d = r.max - r.min;
        ((q - r.min).dot(d) / d.length_sq().max(1.0)).clamp(0.0, 1.0)
    };
    m.colored_vertex(r.center(), mix(a, b, 0.5));
    for q in &pts {
        m.colored_vertex(*q, mix(a, b, along(*q)));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(m));
}

/// vimp's logo: a pink-to-cyan tile with a white V and a sun line.
pub fn logo(p: &egui::Painter, r: Rect) {
    let s = r.width();
    rounded_gradient(p, r, s * 0.26, PINK, CYAN);
    // A soft violet glow in the middle.
    p.circle_filled(r.center() + vec2(0.0, s * 0.08), s * 0.26, VIOLET.gamma_multiply(0.25));
    let w = s * 0.11;
    let pts = vec![r.min + vec2(s * 0.24, s * 0.26), r.min + vec2(s * 0.5, s * 0.76), r.min + vec2(s * 0.76, s * 0.26)];
    p.add(Shape::line(pts, Stroke::new(w, Color32::WHITE)));
    p.circle_filled(r.min + vec2(s * 0.24, s * 0.26), w / 2.0, Color32::WHITE);
    p.circle_filled(r.min + vec2(s * 0.76, s * 0.26), w / 2.0, Color32::WHITE);
    p.circle_filled(r.min + vec2(s * 0.5, s * 0.76), w / 2.0, Color32::WHITE);
}

/// The word "vimp" beside the logo.
pub fn wordmark(p: &egui::Painter, left_center: Pos2, size: f32) -> Rect {
    p.text(left_center, Align2::LEFT_CENTER, "vimp", bold_font(size), TEXT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Home,
    Servers,
    Star,
    StarFilled,
    History,
    Saves,
    Settings,
    Search,
    Lock,
    Refresh,
    Users,
    Globe,
    Lan,
    Check,
    Cross,
    Play,
    Host,
    Link,
    List,
    Heart,
    HeartFilled,
    Back,
    Filter,
    Sort,
    Trash,
    News,
    Story,
}

/// Draws `icon` in `r` (square) with strokes of `c`.
pub fn icon(p: &egui::Painter, r: Rect, icon: Icon, c: Color32) {
    let s = r.width().min(r.height());
    let o = r.center() - vec2(s / 2.0, s / 2.0);
    let at = |x: f32, y: f32| o + vec2(x * s, y * s);
    let w = (s * 0.09).max(1.4);
    let st = Stroke::new(w, c);
    match icon {
        Icon::Home => {
            p.add(Shape::line(vec![at(0.12, 0.5), at(0.5, 0.15), at(0.88, 0.5)], st));
            p.add(Shape::line(vec![at(0.24, 0.42), at(0.24, 0.86), at(0.76, 0.86), at(0.76, 0.42)], st));
            p.add(Shape::line(vec![at(0.42, 0.86), at(0.42, 0.62), at(0.58, 0.62), at(0.58, 0.86)], st));
        }
        Icon::Servers | Icon::Host => {
            for y in [0.14, 0.40, 0.66] {
                let b = Rect::from_min_max(at(0.14, y), at(0.86, y + 0.2));
                p.rect_stroke(b, CornerRadius::same((s * 0.05) as u8), st, StrokeKind::Middle);
                p.circle_filled(at(0.26, y + 0.1), w * 0.7, c);
                if icon == Icon::Servers {
                    p.line_segment([at(0.5, y + 0.1), at(0.74, y + 0.1)], Stroke::new(w * 0.8, c));
                }
            }
            if icon == Icon::Host {
                p.circle_filled(at(0.74, 0.24), w * 0.8, c);
            }
        }
        Icon::Star | Icon::StarFilled => star(p, r.center(), s * 0.44, icon == Icon::StarFilled, c, w),
        Icon::History => {
            p.circle_stroke(at(0.5, 0.5), s * 0.36, st);
            p.add(Shape::line(vec![at(0.5, 0.28), at(0.5, 0.5), at(0.66, 0.62)], st));
        }
        Icon::Saves => {
            let b = Rect::from_min_max(at(0.16, 0.16), at(0.84, 0.84));
            p.add(Shape::closed_line(vec![b.left_top(), at(0.7, 0.16), b.right_top() + vec2(0.0, s * 0.14), b.right_bottom(), b.left_bottom()], st));
            p.rect_stroke(Rect::from_min_max(at(0.32, 0.16), at(0.62, 0.36)), 0.0, st, StrokeKind::Middle);
            p.rect_stroke(Rect::from_min_max(at(0.3, 0.56), at(0.7, 0.84)), 0.0, st, StrokeKind::Middle);
        }
        Icon::Settings => {
            let c0 = at(0.5, 0.5);
            for i in 0..8 {
                let a = (i as f32 * 45.0f32).to_radians();
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c0 + d * s * 0.26, c0 + d * s * 0.42], Stroke::new(w * 1.6, c));
            }
            p.circle_stroke(c0, s * 0.27, st);
            p.circle_stroke(c0, s * 0.1, st);
        }
        Icon::Search => {
            p.circle_stroke(at(0.43, 0.43), s * 0.25, st);
            p.line_segment([at(0.62, 0.62), at(0.86, 0.86)], Stroke::new(w * 1.3, c));
        }
        Icon::Lock => {
            let b = Rect::from_min_max(at(0.2, 0.44), at(0.8, 0.88));
            p.rect_filled(b, CornerRadius::same((s * 0.08) as u8), c);
            let mut arc = Vec::new();
            for i in 0..=10 {
                let a = std::f32::consts::PI * (1.0 + i as f32 / 10.0);
                arc.push(at(0.5, 0.42) + vec2(a.cos(), a.sin()) * s * 0.2);
            }
            arc.insert(0, at(0.3, 0.46));
            arc.push(at(0.7, 0.46));
            p.add(Shape::line(arc, st));
        }
        Icon::Refresh => {
            let mut arc = Vec::new();
            for i in 0..=14 {
                let a = (-60.0 + 280.0 * i as f32 / 14.0f32).to_radians();
                arc.push(at(0.5, 0.5) + vec2(a.cos(), a.sin()) * s * 0.32);
            }
            let tip = arc[0];
            p.add(Shape::line(arc, st));
            p.add(Shape::convex_polygon(vec![tip + vec2(-s * 0.2, -s * 0.06), tip + vec2(s * 0.06, -s * 0.2), tip + vec2(s * 0.04, s * 0.06)], c, Stroke::NONE));
        }
        Icon::Users => {
            p.circle_stroke(at(0.38, 0.34), s * 0.14, st);
            p.add(Shape::line(arc_pts(at(0.38, 0.86), s * 0.26, 180.0, 360.0), st));
            p.circle_stroke(at(0.7, 0.38), s * 0.11, Stroke::new(w * 0.8, c));
            p.add(Shape::line(arc_pts(at(0.72, 0.84), s * 0.2, 200.0, 340.0), Stroke::new(w * 0.8, c)));
        }
        Icon::Globe => {
            let c0 = at(0.5, 0.5);
            p.circle_stroke(c0, s * 0.38, st);
            p.line_segment([at(0.12, 0.5), at(0.88, 0.5)], st);
            let mut e = Vec::new();
            for i in 0..=20 {
                let a = (i as f32 / 20.0 * 360.0f32).to_radians();
                e.push(c0 + vec2(a.cos() * s * 0.16, a.sin() * s * 0.38));
            }
            p.add(Shape::line(e, st));
        }
        Icon::Lan => {
            p.rect_stroke(Rect::from_min_max(at(0.36, 0.12), at(0.64, 0.34)), 2.0, st, StrokeKind::Middle);
            p.line_segment([at(0.5, 0.34), at(0.5, 0.52)], st);
            p.line_segment([at(0.22, 0.52), at(0.78, 0.52)], st);
            for x in [0.22, 0.78] {
                p.line_segment([at(x, 0.52), at(x, 0.66)], st);
                p.rect_stroke(Rect::from_min_max(at(x - 0.14, 0.66), at(x + 0.14, 0.88)), 2.0, st, StrokeKind::Middle);
            }
        }
        Icon::Check => {
            p.add(Shape::line(vec![at(0.2, 0.52), at(0.42, 0.74), at(0.82, 0.28)], Stroke::new(w * 1.3, c)));
        }
        Icon::Cross => {
            p.line_segment([at(0.26, 0.26), at(0.74, 0.74)], Stroke::new(w * 1.3, c));
            p.line_segment([at(0.74, 0.26), at(0.26, 0.74)], Stroke::new(w * 1.3, c));
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(vec![at(0.3, 0.18), at(0.82, 0.5), at(0.3, 0.82)], c, Stroke::NONE));
        }
        Icon::Link => {
            p.line_segment([at(0.18, 0.5), at(0.78, 0.5)], st);
            p.add(Shape::line(vec![at(0.56, 0.28), at(0.8, 0.5), at(0.56, 0.72)], st));
        }
        Icon::List => {
            for y in [0.24, 0.5, 0.76] {
                p.line_segment([at(0.14, y), at(0.86, y)], st);
            }
        }
        Icon::Heart | Icon::HeartFilled => heart(p, r.center(), s * 0.42, icon == Icon::HeartFilled, c, w),
        Icon::Back => {
            p.line_segment([at(0.16, 0.5), at(0.84, 0.5)], st);
            p.add(Shape::line(vec![at(0.42, 0.22), at(0.16, 0.5), at(0.42, 0.78)], st));
        }
        Icon::Filter => {
            p.add(Shape::closed_line(vec![at(0.14, 0.18), at(0.86, 0.18), at(0.58, 0.52), at(0.58, 0.84), at(0.42, 0.74), at(0.42, 0.52)], st));
        }
        Icon::Sort => {
            for (i, x) in [0.3f32, 0.5, 0.7].into_iter().enumerate() {
                let len = 0.3 + 0.2 * i as f32;
                p.line_segment([at(0.16, x), at(0.16 + len, x)], st);
            }
            p.line_segment([at(0.8, 0.16), at(0.8, 0.84)], st);
            p.add(Shape::line(vec![at(0.68, 0.7), at(0.8, 0.84), at(0.92, 0.7)], st));
        }
        Icon::Trash => {
            p.line_segment([at(0.16, 0.24), at(0.84, 0.24)], st);
            p.add(Shape::line(vec![at(0.38, 0.24), at(0.4, 0.12), at(0.6, 0.12), at(0.62, 0.24)], st));
            p.add(Shape::line(vec![at(0.24, 0.3), at(0.3, 0.88), at(0.7, 0.88), at(0.76, 0.3)], st));
        }
        Icon::News => {
            p.add(Shape::closed_line(vec![at(0.14, 0.4), at(0.4, 0.4), at(0.8, 0.16), at(0.8, 0.84), at(0.4, 0.6), at(0.14, 0.6)], st));
            p.line_segment([at(0.3, 0.6), at(0.36, 0.86)], st);
        }
        Icon::Story => {
            p.circle_stroke(at(0.5, 0.5), s * 0.38, st);
            p.add(Shape::convex_polygon(vec![at(0.42, 0.32), at(0.7, 0.5), at(0.42, 0.68)], c, Stroke::NONE));
        }
    }
}

/// A heart, outlined or filled.
pub fn heart(p: &egui::Painter, c: Pos2, r: f32, filled: bool, col: Color32, w: f32) {
    let pts: Vec<Pos2> = (0..48)
        .map(|i| {
            let t = i as f32 / 48.0 * std::f32::consts::TAU;
            let x = 16.0 * t.sin().powi(3);
            let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
            c + vec2(x, -y - 2.0) * (r / 17.0)
        })
        .collect();
    if filled {
        let mut m = Mesh::default();
        m.colored_vertex(c + vec2(0.0, r * 0.1), col);
        for q in &pts {
            m.colored_vertex(*q, col);
        }
        let n = pts.len() as u32;
        for i in 0..n {
            m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
        }
        p.add(Shape::mesh(m));
    } else {
        // Two open halves: a closed line would put miter spikes at the two sharp points.
        let st = Stroke::new(w, col);
        p.add(Shape::line(pts[..=24].to_vec(), st));
        let mut right: Vec<Pos2> = pts[24..].to_vec();
        right.push(pts[0]);
        p.add(Shape::line(right, st));
    }
}

fn arc_pts(c: Pos2, r: f32, from: f32, to: f32) -> Vec<Pos2> {
    (0..=12).map(|i| from + (to - from) * i as f32 / 12.0).map(|a: f32| c + vec2(a.to_radians().cos(), a.to_radians().sin()) * r).collect()
}

/// A five-pointed star.
pub fn star(p: &egui::Painter, c: Pos2, r: f32, filled: bool, col: Color32, w: f32) {
    let pts: Vec<Pos2> = (0..10)
        .map(|i| {
            let a = (-90.0 + 36.0 * i as f32).to_radians();
            let rr = if i % 2 == 0 { r } else { r * 0.45 };
            c + vec2(a.cos(), a.sin()) * rr
        })
        .collect();
    if filled {
        // Not convex: a fan from the centre.
        let mut m = Mesh::default();
        m.colored_vertex(c, col);
        for q in &pts {
            m.colored_vertex(*q, col);
        }
        for i in 0..10u32 {
            m.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
        }
        p.add(Shape::mesh(m));
    } else {
        p.add(Shape::closed_line(pts, Stroke::new(w, col)));
    }
}

/// Four ping bars, `n` of them lit (green, amber or red by how many).
pub fn ping_bars(p: &egui::Painter, r: Rect, n: u8) {
    let col = match n {
        4 | 3 => GREEN,
        2 => AMBER,
        1 => RED,
        _ => FAINT,
    };
    let bw = r.width() / 4.0 - 2.0;
    for i in 0..4u8 {
        let h = r.height() * (0.35 + 0.65 * f32::from(i) / 3.0);
        let x = r.left() + f32::from(i) * (bw + 2.0);
        let b = Rect::from_min_max(pos2(x, r.bottom() - h), pos2(x + bw, r.bottom()));
        p.rect_filled(b, CornerRadius::same(1), if i < n { col } else { LINE });
    }
}

fn hash(s: &str) -> u32 {
    s.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// A steady colour for a name (tiles, banners, tags).
pub fn hue_of(s: &str) -> Color32 {
    const SET: [Color32; 8] = [PINK, CYAN, VIOLET, rgb(0xff, 0x8a, 0x3d), rgb(0x3d, 0x9b, 0xff), rgb(0x33, 0xd1, 0x9c), rgb(0xf2, 0x4d, 0xd6), rgb(0xff, 0xc8, 0x3d)];
    SET[(hash(s) % SET.len() as u32) as usize]
}

/// The colour of a `^n` code in a server name.
pub fn name_colour(code: u8) -> Color32 {
    match code {
        1 => rgb(0xff, 0x55, 0x55),
        2 => rgb(0x5c, 0xe0, 0x7a),
        3 => rgb(0xff, 0xd8, 0x4d),
        4 => rgb(0x4d, 0x8d, 0xff),
        5 => CYAN,
        6 => rgb(0xc0, 0x6c, 0xff),
        8 => rgb(0xff, 0x7a, 0x3d),
        9 => DIM,
        _ => TEXT,
    }
}

/// A server's tile: its initial on a gradient of its own colour.
pub fn initial_tile(p: &egui::Painter, r: Rect, name: &str, radius: f32) {
    let base = hue_of(name);
    rounded_gradient(p, r, radius, base, mix(base, rgb(0x20, 0x10, 0x30), 0.55));
    let initial: String = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
    p.text(r.center(), Align2::CENTER_CENTER, initial, bold_font(r.height() * 0.5), Color32::WHITE);
}

/// A banner drawn for a server with none: its colour into the theme's violet, with sun stripes.
pub fn drawn_banner(p: &egui::Painter, r: Rect, name: &str, radius: f32) {
    let base = hue_of(name);
    if radius > 0.0 {
        rounded_gradient(p, r, radius, base, mix(VIOLET, rgb(0x1a, 0x10, 0x26), 0.4));
    } else {
        gradient(p, r, [base, mix(base, VIOLET, 0.6), rgb(0x1a, 0x10, 0x26), mix(base, rgb(0x1a, 0x10, 0x26), 0.4)]);
    }
    // A low sun with stripes, Vice style.
    let sr = r.height() * 0.55;
    sun(&p.with_clip_rect(r), pos2(r.right() - r.width() * 0.22, r.bottom() - r.height() * 0.12), sr, mix(base, rgb(0x1a, 0x10, 0x26), 0.45));
    // Fade to the panel at the bottom.
    gradient(p, Rect::from_min_max(pos2(r.left(), r.bottom() - r.height() * 0.5), r.max), [Color32::TRANSPARENT, Color32::TRANSPARENT, PANEL, PANEL]);
}

/// A setting sun cut by stripes of `gap` colour (only across the sun).
pub fn sun(p: &egui::Painter, c: Pos2, r: f32, gap: Color32) {
    // The sun, yellow at the top and pink at the bottom.
    let mut m = Mesh::default();
    let col = |y: f32| mix(rgb(0xff, 0xd8, 0x70), rgb(0xff, 0x5c, 0x8a), ((y - (c.y - r)) / (2.0 * r)).clamp(0.0, 1.0));
    m.colored_vertex(c, col(c.y));
    let n = 72u32;
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let q = c + vec2(a.cos(), a.sin()) * r;
        m.colored_vertex(q, col(q.y));
    }
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(m));
    for i in 0..6 {
        let t = 0.12 + 0.13 * i as f32;
        let y = c.y - r * t;
        let h = 2.0 + 1.3 * (5 - i) as f32;
        let dy = (y - c.y).abs();
        let hw = (r * r - dy * dy).max(0.0).sqrt() + 1.0;
        p.rect_filled(Rect::from_center_size(pos2(c.x, y), vec2(hw * 2.0, h)), CornerRadius::ZERO, gap);
    }
}

/// A tag pill; returns its width.
pub fn tag_pill(p: &egui::Painter, left_center: Pos2, text: &str, size: f32) -> f32 {
    let col = hue_of(&text.to_lowercase());
    let g = p.layout_no_wrap(text.to_string(), font(size), mix(col, Color32::WHITE, 0.35));
    let pad = vec2(7.0, 2.0);
    let r = Rect::from_min_size(left_center - vec2(0.0, g.size().y / 2.0 + pad.y), g.size() + pad * 2.0);
    p.rect_filled(r, CornerRadius::same(4), col.gamma_multiply(0.18));
    p.galley(r.min + pad, g, TEXT);
    r.width()
}

/// A rounded card.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new().fill(glass(215)).corner_radius(CornerRadius::same(3)).inner_margin(egui::Margin::same(16)).show(ui, add).inner
}

/// A small dim heading in capitals.
pub fn section(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text.to_uppercase()).font(bold_font(11.5)).color(DIM));
}

/// An on/off filter chip.
pub fn chip(ui: &mut Ui, text: &str, on: bool) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), font(13.0), TEXT);
    let size = vec2(g.size().x + 26.0 + if on { 14.0 } else { 0.0 }, 28.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let hover = resp.hovered();
    let (fill, stroke, fg) = if on {
        (PINK.gamma_multiply(0.18), Stroke::new(1.0, PINK), Color32::WHITE)
    } else {
        (if hover { CARD_HI } else { CARD }, Stroke::new(1.0, if hover { FAINT } else { LINE }), DIM)
    };
    p.rect(r, CornerRadius::same(14), fill, stroke, StrokeKind::Inside);
    let mut x = r.left() + 13.0;
    if on {
        icon(p, Rect::from_center_size(pos2(x + 5.0, r.center().y), Vec2::splat(12.0)), Icon::Check, PINK);
        x += 14.0;
    }
    let g = ui.painter().layout_no_wrap(text.to_string(), font(13.0), fg);
    p.galley(pos2(x, r.center().y - g.size().y / 2.0), g, fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The big pink button (Connect, Host).
pub fn accent_button(ui: &mut Ui, text: &str, size: Vec2, enabled: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    if enabled {
        let (a, b) = if resp.is_pointer_button_down_on() { (PINK_DARK, mix(PINK_DARK, VIOLET, 0.5)) } else if resp.hovered() { (mix(PINK, Color32::WHITE, 0.12), mix(PINK, VIOLET, 0.35)) } else { (PINK, mix(PINK, VIOLET, 0.45)) };
        rounded_gradient(p, r, 8.0, a, b);
    } else {
        p.rect_filled(r, CornerRadius::same(8), CARD_HI);
    }
    p.text(r.center(), Align2::CENTER_CENTER, text, bold_font(15.0), if enabled { Color32::WHITE } else { FAINT });
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// A quiet button with an optional icon.
pub fn ghost_button(ui: &mut Ui, ic: Option<(Icon, Color32)>, text: &str, size: Vec2, enabled: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let hover = enabled && resp.hovered();
    p.rect(r, CornerRadius::same(8), if hover { CARD_HI } else { CARD }, Stroke::new(1.0, if hover { FAINT } else { LINE }), StrokeKind::Inside);
    let fg = if enabled { TEXT } else { FAINT };
    let g = p.layout_no_wrap(text.to_string(), font(14.0), fg);
    let iw = if ic.is_some() { 22.0 } else { 0.0 };
    let x0 = r.center().x - (g.size().x + iw) / 2.0;
    if let Some((i, c)) = ic {
        icon(p, Rect::from_min_size(pos2(x0, r.center().y - 8.0), Vec2::splat(16.0)), i, if enabled { c } else { FAINT });
    }
    p.galley(pos2(x0 + iw, r.center().y - g.size().y / 2.0), g, fg);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// A square icon button.
pub fn icon_button(ui: &mut Ui, ic: Icon, size: f32, tip: &str) -> Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(8), CARD_HI);
    }
    icon(p, r.shrink(size * 0.24), ic, if resp.hovered() { TEXT } else { DIM });
    resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small status dot and text, in a pill.
pub fn status_pill(ui: &mut Ui, dot: Color32, text: &str) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), font(12.5), TEXT);
    let size = vec2(g.size().x + 30.0, 26.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect(r, CornerRadius::same(13), CARD, Stroke::new(1.0, LINE), StrokeKind::Inside);
    p.circle_filled(pos2(r.left() + 13.0, r.center().y), 4.0, dot);
    p.galley(pos2(r.left() + 22.0, r.center().y - g.size().y / 2.0), g, TEXT);
    resp
}

/// A progress bar in the accent gradient.
pub fn progress(p: &egui::Painter, r: Rect, f: f32) {
    p.rect_filled(r, CornerRadius::same((r.height() / 2.0) as u8), LINE);
    let f = f.clamp(0.0, 1.0);
    if f > 0.0 {
        let w = (r.width() * f).max(r.height());
        let fill = Rect::from_min_size(r.min, vec2(w, r.height()));
        rounded_gradient(p, fill, r.height() / 2.0, PINK, CYAN);
    }
}

/// A flat button over the photo: `fill` (else the light glass), an optional icon and a label.
pub fn flat_button(ui: &mut Ui, r: Rect, id: impl std::hash::Hash + std::fmt::Debug, ic: Option<Icon>, text: &str, fill: Option<Color32>, size: f32, enabled: bool) -> Response {
    let resp = ui.interact(r, ui.scope_id().with(id), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let hover = enabled && resp.hovered();
    let base = fill.unwrap_or_else(|| glass_hi(205));
    let col = if !enabled { glass_hi(120) } else if hover { mix(base, Color32::WHITE, 0.1) } else { base };
    p.rect_filled(r, CornerRadius::same(3), col);
    let fg = if enabled { TEXT } else { FAINT };
    let g = p.layout_no_wrap(text.to_string(), font(size), fg);
    let iw = if ic.is_some() { size + 10.0 } else { 0.0 };
    let x0 = r.center().x - (g.size().x + iw) / 2.0;
    if let Some(i) = ic {
        icon(p, Rect::from_center_size(pos2(x0 + size / 2.0, r.center().y), Vec2::splat(size)), i, fg);
    }
    p.galley(pos2(x0 + iw, r.center().y - g.size().y / 2.0), g, fg);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// A small dark chip (a tag, a resource, a player); returns its width.
pub fn chip_box(p: &egui::Painter, left_center: Pos2, text: &str, size: f32, col: Color32) -> f32 {
    let g = p.layout_no_wrap(text.to_string(), font(size), col);
    let pad = vec2(8.0, 3.0);
    let r = Rect::from_min_size(left_center - vec2(0.0, g.size().y / 2.0 + pad.y), g.size() + pad * 2.0);
    p.rect_filled(r, CornerRadius::same(2), Color32::from_white_alpha(16));
    p.galley(r.min + pad, g, col);
    r.width()
}

/// How wide [`chip_box`] draws `text`.
pub fn chip_width(p: &egui::Painter, text: &str, size: f32) -> f32 {
    p.layout_no_wrap(text.to_string(), font(size), TEXT).size().x + 16.0
}

/// A PNG embedded in the launcher, as a texture.
pub fn texture(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::LINEAR))
}

/// `tex` drawn to cover `r` (cropped, not stretched), tinted.
pub fn cover(p: &egui::Painter, r: Rect, tex: &egui::TextureHandle, tint: Color32) {
    let [w, h] = tex.resolution();
    let (iw, ih) = (w as f32, h as f32);
    let scale = (r.width() / iw).max(r.height() / ih);
    let (sw, sh) = (r.width() / (iw * scale), r.height() / (ih * scale));
    let uv = Rect::from_min_max(pos2((1.0 - sw) / 2.0, (1.0 - sh) / 2.0), pos2((1.0 + sw) / 2.0, (1.0 + sh) / 2.0));
    p.image(tex.id(), r, uv, tint);
}
