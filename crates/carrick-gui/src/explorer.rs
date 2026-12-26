//! How "Choose in PC" looks: like the file explorer of the system it runs
//! on, Windows' or Ubuntu's, in light or dark. The icons are drawn here:
//! nobody's artwork is copied.

use eframe::egui::{
    self, epaint::PathShape, pos2, vec2, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Response, Role,
    Sense, Shape, Stroke, StrokeKind, TextStyle, Ui, WidgetInfo,
};

/// Which explorer it looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Windows,
    Ubuntu,
}

impl Look {
    /// The one of this system.
    pub fn of_system() -> Look {
        if cfg!(windows) {
            Look::Windows
        } else {
            Look::Ubuntu
        }
    }
}

/// The colours and corners of one look.
#[derive(Debug, Clone, Copy)]
pub struct Skin {
    pub look: Look,
    /// Behind the files.
    pub files: Color32,
    /// Behind the places at the left, and the bars above and below.
    pub side: Color32,
    pub bar: Color32,
    /// Behind the trail and the search.
    pub field: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub line: Color32,
    pub hover: Color32,
    /// A button held or a place chosen.
    pub on: Color32,
    pub accent: Color32,
    /// The mark in a ticked box.
    pub mark: Color32,
    pub selected: Color32,
    pub error: Color32,
    pub radius: u8,
}

pub fn skin(look: Look, dark: bool) -> Skin {
    let c = Color32::from_rgb;
    let g = Color32::from_gray;
    let over = |a: u8| if dark { Color32::from_white_alpha(a) } else { Color32::from_black_alpha(a) };
    let error = if dark { c(0xff, 0x8a, 0x80) } else { c(0xb3, 0x1b, 0x1b) };
    match (look, dark) {
        (Look::Windows, false) => Skin {
            look,
            files: Color32::WHITE,
            side: g(0xf3),
            bar: g(0xf3),
            field: Color32::WHITE,
            text: g(0x1b),
            weak: g(0x5f),
            line: over(0x1c),
            hover: over(0x0d),
            on: over(0x16),
            accent: c(0x00, 0x67, 0xc0),
            mark: Color32::WHITE,
            selected: c(0xcc, 0xe4, 0xf7),
            error,
            radius: 5,
        },
        (Look::Windows, true) => Skin {
            look,
            files: g(0x19),
            side: g(0x20),
            bar: g(0x2b),
            field: g(0x1c),
            text: g(0xf5),
            weak: g(0xb0),
            line: over(0x1c),
            hover: over(0x10),
            on: over(0x1c),
            accent: c(0x4c, 0xb3, 0xff),
            mark: Color32::BLACK,
            selected: c(0x0f, 0x4c, 0x75),
            error,
            radius: 5,
        },
        (Look::Ubuntu, false) => Skin {
            look,
            files: g(0xfa),
            side: g(0xeb),
            bar: g(0xeb),
            field: g(0xdc),
            text: g(0x1b),
            weak: g(0x5a),
            line: over(0x1c),
            hover: over(0x0d),
            on: over(0x16),
            accent: c(0xe9, 0x54, 0x20),
            mark: Color32::WHITE,
            selected: c(0xf8, 0xd5, 0xc8),
            error,
            radius: 9,
        },
        (Look::Ubuntu, true) => Skin {
            look,
            files: g(0x24),
            side: g(0x33),
            bar: g(0x33),
            field: g(0x45),
            text: g(0xf5),
            weak: g(0xb8),
            line: over(0x1c),
            hover: over(0x10),
            on: over(0x1c),
            accent: c(0xe9, 0x54, 0x20),
            mark: Color32::WHITE,
            selected: c(0x6b, 0x33, 0x22),
            error,
            radius: 9,
        },
    }
}

/// The name of the font family the explorer is written with: the system's
/// own font when it is there, then the window's (see `i18n::apply`).
pub const FONT: &str = "explorer";

/// The font of the system's own explorer. It is read from the system, not
/// brought along.
pub fn system_font() -> Option<std::path::PathBuf> {
    let places: &[&str] = if cfg!(windows) {
        &[r"C:\Windows\Fonts\segoeui.ttf"]
    } else {
        &[
            "/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu[wdth,wght].ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        ]
    };
    places.iter().map(std::path::PathBuf::from).find(|p| p.is_file())
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT.into()))
}

pub const BODY: f32 = 13.5;
pub const SMALL: f32 = 12.5;

impl Skin {
    /// Puts this skin on egui's own widgets inside `ui`: text boxes, menus,
    /// scroll bars. The Terminal style of the rest of Carrick stays out.
    pub fn dress(&self, ui: &mut Ui) {
        let style = ui.style_mut();
        for (kind, size) in [
            (TextStyle::Body, BODY),
            (TextStyle::Button, BODY),
            (TextStyle::Small, SMALL),
            (TextStyle::Heading, 15.0),
        ] {
            style.text_styles.insert(kind, font(size));
        }
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.interact_size.y = 28.0;
        let v = &mut style.visuals;
        v.override_text_color = None;
        v.weak_text_color = Some(self.weak);
        v.text_edit_bg_color = Some(self.field);
        v.extreme_bg_color = self.field;
        v.selection.bg_fill = self.accent.gamma_multiply(0.5);
        v.selection.stroke = Stroke::new(1.0, self.text);
        v.error_fg_color = self.error;
        let radius = CornerRadius::same(self.radius);
        let w = &mut v.widgets;
        for (state, fill) in [
            (&mut w.noninteractive, Color32::TRANSPARENT),
            (&mut w.inactive, Color32::TRANSPARENT),
            (&mut w.hovered, self.on),
            (&mut w.active, self.on),
            (&mut w.open, self.on),
        ] {
            state.corner_radius = radius;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, self.text);
            state.expansion = 0.0;
        }
        // The line between the parts of a menu.
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
        // The scroll bar's handle is painted with these.
        w.inactive.bg_fill = self.weak.gamma_multiply(0.5);
        w.hovered.bg_fill = self.weak.gamma_multiply(0.7);
        w.active.bg_fill = self.weak;
    }

    /// The box of a menu or a question.
    pub fn popup(&self, margin: i8) -> Frame {
        Frame::new()
            .fill(self.bar)
            .stroke(Stroke::new(1.0, self.line))
            .corner_radius(9)
            .inner_margin(Margin::same(margin))
            .shadow(egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(90) })
    }
}

/// What the icons drawn with a line stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Back,
    Up,
    Refresh,
    Add,
    Rename,
    Delete,
    Sort,
    List,
    Grid,
    More,
}

/// The strokes of a line icon, on a square of 24 by 24.
fn strokes(icon: Line) -> Vec<Vec<(f32, f32)>> {
    match icon {
        Line::Back => vec![vec![(15., 5.), (8., 12.), (15., 19.)]],
        Line::Up => vec![vec![(12., 19.), (12., 6.)], vec![(6., 11.), (12., 5.), (18., 11.)]],
        Line::Refresh => {
            // Most of a circle, open where the arrow is.
            let arc = (0..=20)
                .map(|i| {
                    let a = (-10.0 + 310.0 * i as f32 / 20.0).to_radians();
                    (12. + 8. * a.cos(), 12. + 8. * a.sin())
                })
                .collect();
            vec![arc, vec![(20., 5.), (20., 10.8), (14.4, 10.8)]]
        }
        Line::Add => vec![vec![(12., 5.), (12., 19.)], vec![(5., 12.), (19., 12.)]],
        Line::Rename => vec![vec![(4., 21.), (20., 21.)], vec![(6., 15.), (16., 5.), (19., 8.), (9., 18.), (5., 19.), (6., 15.)]],
        Line::Delete => vec![
            vec![(5., 7.), (19., 7.)],
            vec![(9., 7.), (9., 4.), (15., 4.), (15., 7.)],
            vec![(7., 7.), (8., 20.), (16., 20.), (17., 7.)],
        ],
        Line::Sort => vec![
            vec![(7., 5.), (7., 19.)],
            vec![(4., 16.), (7., 19.), (10., 16.)],
            vec![(17., 19.), (17., 5.)],
            vec![(14., 8.), (17., 5.), (20., 8.)],
        ],
        Line::List => [6., 12., 18.]
            .into_iter()
            .flat_map(|y| [vec![(8., y), (20., y)], vec![(3.6, y), (4.6, y)]])
            .collect(),
        Line::Grid => [(4., 4.), (14., 4.), (4., 14.), (14., 14.)]
            .into_iter()
            .map(|(x, y)| vec![(x, y), (x + 6., y), (x + 6., y + 6.), (x, y + 6.), (x, y)])
            .collect(),
        Line::More => Vec::new(),
    }
}

/// A point of the 24 by 24 square, in `rect`.
fn at(rect: Rect, (x, y): (f32, f32)) -> Pos2 {
    rect.min + vec2(x, y) * (rect.width() / 24.0)
}

pub fn line_icon(ui: &Ui, rect: Rect, icon: Line, color: Color32) {
    let scale = rect.width() / 24.0;
    if icon == Line::More {
        for y in [5., 12., 19.] {
            ui.painter().circle_filled(at(rect, (12., y)), 1.7 * scale, color);
        }
        return;
    }
    for stroke in strokes(icon) {
        let points = stroke.into_iter().map(|p| at(rect, p)).collect();
        ui.painter().add(Shape::line(points, Stroke::new((1.8 * scale).max(1.2), color)));
    }
}

fn filled(ui: &Ui, rect: Rect, points: &[(f32, f32)], color: Color32) {
    let points = points.iter().map(|p| at(rect, *p)).collect();
    ui.painter().add(Shape::Path(PathShape::convex_polygon(points, color, Stroke::NONE)));
}

/// A folder: yellow in Windows' look, orange in Ubuntu's.
pub fn folder_icon(ui: &Ui, rect: Rect, look: Look) {
    let c = Color32::from_rgb;
    let (behind, front) = match look {
        Look::Windows => (c(0xe2, 0xa5, 0x2c), c(0xff, 0xd4, 0x61)),
        Look::Ubuntu => (c(0xc4, 0x40, 0x1a), c(0xf0, 0x7a, 0x4b)),
    };
    filled(ui, rect, &[(2., 5.5), (9., 5.5), (11., 8.), (11., 12.), (2., 12.)], behind);
    filled(ui, rect, &[(9., 8.), (22., 8.), (22., 12.), (9., 12.)], behind);
    let front_rect = Rect::from_min_max(at(rect, (2., 9.8)), at(rect, (22., 19.5)));
    ui.painter().rect_filled(front_rect, rect.width() / 24.0, front);
}

/// A sheet with a folded corner.
pub fn file_icon(ui: &Ui, rect: Rect) {
    let c = Color32::from_rgb;
    let edge = Stroke::new((rect.width() / 30.0).clamp(0.8, 1.4), c(0x9a, 0xa6, 0xba));
    let sheet = [(5., 2.), (15., 2.), (19., 6.), (19., 22.), (5., 22.)].map(|p| at(rect, p)).to_vec();
    ui.painter().add(Shape::Path(PathShape::convex_polygon(sheet, c(0xf4, 0xf6, 0xfb), edge)));
    filled(ui, rect, &[(15., 2.), (19., 6.), (15., 6.)], c(0xb9, 0xc3, 0xd6));
    for (y, to) in [(11., 16.), (14., 16.), (17., 13.)] {
        ui.painter().line_segment([at(rect, (8., y)), at(rect, (to, y))], Stroke::new(rect.width() / 24.0, c(0x8a, 0x97, 0xb0)));
    }
}

pub fn disk_icon(ui: &Ui, rect: Rect) {
    let body = Rect::from_min_max(at(rect, (2., 8.)), at(rect, (22., 17.)));
    ui.painter().rect_filled(body, rect.width() / 12.0, Color32::from_rgb(0x94, 0xa1, 0xb5));
    ui.painter().circle_filled(at(rect, (18., 12.5)), rect.width() / 17.0, Color32::from_rgb(0x2b, 0xd5, 0x76));
}

/// The box of a line, drawn: ticked, or empty.
pub fn tick(ui: &Ui, rect: Rect, on: bool, skin: &Skin) {
    let painter = ui.painter();
    if on {
        painter.rect_filled(rect, 4, skin.accent);
        let points = [(5., 12.5), (10., 17.5), (19., 7.)].map(|p| at(rect, p)).to_vec();
        painter.add(Shape::line(points, Stroke::new(1.7, skin.mark)));
    } else {
        painter.rect(rect, 4, skin.files, Stroke::new(1.0, skin.weak), StrokeKind::Inside);
    }
}

/// A flat button of the bars: an icon, words or both. Its name for screen
/// readers and tests is `name`.
pub fn flat(ui: &mut Ui, skin: &Skin, enabled: bool, icon: Option<Line>, words: Option<&str>, name: &str) -> Response {
    let height = 30.0;
    let color = if enabled { skin.text } else { skin.text.gamma_multiply(0.4) };
    let galley = words.map(|w| ui.painter().layout_no_wrap(w.to_owned(), font(BODY), color));
    let width = match (&icon, &galley) {
        (Some(_), Some(g)) => 10.0 + 16.0 + 7.0 + g.size().x + 10.0,
        (None, Some(g)) => 14.0 + g.size().x + 14.0,
        _ => 32.0,
    };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    let fill = if enabled && (response.hovered() || response.has_focus()) {
        Some(skin.on)
    } else if icon.is_none() {
        // A button of words alone always shows its shape.
        Some(skin.on.gamma_multiply(if enabled { 0.8 } else { 0.5 }))
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, skin.radius, fill);
    }
    let mut x = rect.left() + if words.is_none() { 8.0 } else if icon.is_some() { 10.0 } else { 14.0 };
    if let Some(icon) = icon {
        let color = match (words.is_some(), enabled) {
            (true, true) => skin.accent,
            (true, false) => skin.accent.gamma_multiply(0.4),
            _ => color,
        };
        line_icon(ui, Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0)), icon, color);
        x += 23.0;
    }
    if let Some(galley) = galley {
        let y = rect.center().y - galley.size().y / 2.0;
        ui.painter().galley(pos2(x, y), galley, color);
    }
    response
}
