//! "Choose in PC": Carrick's own file browser, where files and folders can be
//! ticked together. The system dialogs choose files or one folder, never both.
//!
//! It lists one folder at a time. What is ticked stays ticked while moving
//! between folders, and the size of a ticked folder is counted on a thread of
//! its own, so a large folder does not stop the window.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use eframe::egui::{self, vec2, Align, Layout, Rect, RichText, Role, ScrollArea, Sense, TextEdit, Ui, WidgetInfo};

use crate::{fmt, look};

/// One line of the folder on screen.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
    /// Files only: folders are counted when ticked.
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

/// What the browser asks the window to do after a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Open,
    Cancel,
    Add(Vec<PathBuf>),
}

/// Sizes of ticked folders: `None` while they are being counted.
type Sizes = Arc<Mutex<HashMap<PathBuf, Option<u64>>>>;

pub struct Browser {
    cwd: PathBuf,
    back: Vec<PathBuf>,
    entries: Vec<Entry>,
    problem: Option<String>,
    search: String,
    /// Ticked, in the order they were ticked, and whether each is a folder.
    picked: Vec<(PathBuf, bool)>,
    sizes: Sizes,
    places: Vec<(String, PathBuf)>,
    drives: Vec<(String, PathBuf)>,
    /// The title of its window.
    title: String,
    /// Where a Shift+click range starts: the line clicked last.
    anchor: Option<PathBuf>,
    /// What was ticked before the last plain click, so a double click on a
    /// folder only opens it.
    before_click: Option<Vec<(PathBuf, bool)>>,
    /// Its title bar was told the theme once it had the focus.
    title_bar_told: bool,
    /// The title bars are to be drawn again this frame (see `titlebar`).
    title_bar_redraw: bool,
}

/// What pressing Add to send with nothing ticked says, and for how long.
const NOTHING_PICKED: &str = "Please select files or folders first.";
const NOTE_SECONDS: f64 = 4.0;

const ROW: f32 = 28.0;
const SIZE_W: f32 = 90.0;
const DATE_W: f32 = 96.0;

impl Browser {
    /// Opens at `start` if it is still there, else on the Desktop or home.
    /// The same browser, for adding to a send already offered.
    pub fn titled(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn new(start: Option<PathBuf>) -> Self {
        let places = places();
        let first = start
            .filter(|p| p.is_dir())
            .or_else(|| {
                places
                    .iter()
                    .find(|(n, _)| n == "Desktop")
                    .map(|(_, p)| p.clone())
            })
            .or_else(|| places.first().map(|(_, p)| p.clone()))
            .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" }));
        let mut browser = Self {
            cwd: first.clone(),
            back: Vec::new(),
            entries: Vec::new(),
            problem: None,
            search: String::new(),
            picked: Vec::new(),
            sizes: Arc::default(),
            places,
            drives: drives(),
            title: "Carrick explorer - Choose what to send".into(),
            anchor: None,
            before_click: None,
            title_bar_told: false,
            title_bar_redraw: false,
        };
        browser.load(first);
        browser
    }

    /// The folder on screen, to open there next time.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Goes into `dir`, remembering where it was for Back.
    pub fn go(&mut self, dir: PathBuf) {
        if dir == self.cwd {
            return;
        }
        let from = self.cwd.clone();
        if self.load(dir) {
            self.back.push(from);
        }
    }

    fn go_back(&mut self) {
        while let Some(dir) = self.back.pop() {
            if self.load(dir) {
                return;
            }
        }
    }

    fn up(&mut self) {
        if let Some(parent) = self.cwd.parent().map(Path::to_path_buf) {
            self.go(parent);
        }
    }

    /// Reads `dir`. Hidden and system files are left out, folders first.
    fn load(&mut self, dir: PathBuf) -> bool {
        match list(&dir) {
            Ok(entries) => {
                self.entries = entries;
                self.cwd = dir;
                self.problem = None;
                self.search.clear();
                true
            }
            Err(e) => {
                self.problem = Some(format!("Could not open {}: {e}", dir.display()));
                false
            }
        }
    }

    pub fn is_picked(&self, path: &Path) -> bool {
        self.picked.iter().any(|(p, _)| p == path)
    }

    /// Ticks or unticks one line. A ticked folder starts being counted.
    pub fn set_picked(&mut self, path: &Path, dir: bool, on: bool, ctx: &egui::Context) {
        if on == self.is_picked(path) {
            return;
        }
        if !on {
            self.picked.retain(|(p, _)| p != path);
            return;
        }
        self.picked.push((path.to_path_buf(), dir));
        if dir && !self.sizes.lock().expect("sizes").contains_key(path) {
            self.sizes
                .lock()
                .expect("sizes")
                .insert(path.to_path_buf(), None);
            let (sizes, path, ctx) = (self.sizes.clone(), path.to_path_buf(), ctx.clone());
            std::thread::spawn(move || {
                let total = folder_size(&path);
                sizes.lock().expect("sizes").insert(path, Some(total));
                ctx.request_repaint();
            });
        }
    }

    /// Unticks what is ticked in the folder on screen; what was ticked in
    /// other folders stays.
    fn clear_here(&mut self) {
        let cwd = self.cwd.clone();
        self.picked.retain(|(p, _)| p.parent() != Some(cwd.as_path()));
    }

    /// A click on a line, as in Windows' File Explorer: alone it selects only
    /// that line, Ctrl adds or removes it, Shift selects from the line clicked
    /// before to this one (with Ctrl, adding to what was selected).
    pub fn click(&mut self, shown: &[Entry], at: usize, ctrl: bool, shift: bool, ctx: &egui::Context) {
        let Some(entry) = shown.get(at) else { return };
        self.before_click = None;
        if shift {
            let from = self
                .anchor
                .as_ref()
                .and_then(|a| shown.iter().position(|e| &e.path == a))
                .unwrap_or(at);
            if !ctrl {
                self.clear_here();
            }
            let (lo, hi) = (from.min(at), from.max(at));
            for e in &shown[lo..=hi] {
                self.set_picked(&e.path, e.dir, true, ctx);
            }
            return;
        }
        if ctrl {
            let on = !self.is_picked(&entry.path);
            self.set_picked(&entry.path, entry.dir, on, ctx);
        } else {
            self.before_click = Some(self.picked.clone());
            self.clear_here();
            self.set_picked(&entry.path, entry.dir, true, ctx);
        }
        self.anchor = Some(entry.path.clone());
    }

    /// What goes to the send list: everything ticked, except what is already
    /// inside a ticked folder (it goes with the folder).
    pub fn chosen(&self) -> Vec<PathBuf> {
        let folders: HashSet<&Path> = self
            .picked
            .iter()
            .filter(|(_, d)| *d)
            .map(|(p, _)| p.as_path())
            .collect();
        self.picked
            .iter()
            .filter(|(p, _)| !p.ancestors().skip(1).any(|a| folders.contains(a)))
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// "3 selected — 1 file, 2 folders · 38.0 GiB".
    pub fn summary(&self) -> String {
        if self.picked.is_empty() {
            return "Click to select, Ctrl or Shift for more. Double-click a folder to open it.".to_string();
        }
        let folders = self.picked.iter().filter(|(_, d)| *d).count();
        let files = self.picked.len() - folders;
        let sizes = self.sizes.lock().expect("sizes");
        let mut total = 0;
        let mut counting = false;
        for (path, dir) in &self.picked {
            if *dir {
                match sizes.get(path).copied().flatten() {
                    Some(n) => total += n,
                    None => counting = true,
                }
            } else if let Some(n) = self
                .entries
                .iter()
                .find(|e| &e.path == path)
                .and_then(|e| e.size)
            {
                total += n;
            } else {
                total += std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            }
        }
        let plural = |n: usize, one: &str| {
            if n == 1 {
                format!("1 {one}")
            } else {
                format!("{n} {one}s")
            }
        };
        let size = if counting {
            "counting…".to_string()
        } else {
            fmt::bytes(total)
        };
        format!(
            "{} selected — {}, {} · {size}",
            self.picked.len(),
            plural(files, "file"),
            plural(folders, "folder")
        )
    }

    /// Draws the browser in a window of its own, beside Carrick's. Where the
    /// system gives no second window (the tests), inside Carrick's instead.
    /// Closing it, Escape or Cancel add nothing.
    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let icon = egui::IconData {
            rgba: include_bytes!("icon-64.rgba").to_vec(),
            width: 64,
            height: 64,
        };
        let builder = egui::ViewportBuilder::default()
            .with_title(self.title.clone())
            .with_inner_size([860.0, 580.0])
            .with_min_inner_size([520.0, 360.0])
            .with_icon(Arc::new(icon));
        let id = egui::ViewportId::from_hash_of("choose-in-pc");
        ctx.show_viewport_immediate(id, builder, |ui, class| {
            // A window of its own starts with the system's title bar, like
            // Carrick's: it gets the theme chosen once it has the focus.
            if class != egui::ViewportClass::EmbeddedWindow {
                crate::titlebar::keep_in(ui.ctx(), std::mem::take(&mut self.title_bar_redraw));
                if look::tell_title_bar(ui.ctx(), &mut self.title_bar_told) {
                    self.title_bar_redraw = true;
                    ui.ctx().request_repaint();
                }
            }
            let closing = ui
                .ctx()
                .input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
            let outcome = if class == egui::ViewportClass::EmbeddedWindow {
                let screen = ui.ctx().content_rect();
                ui.set_width((screen.width() - 60.0).clamp(320.0, 820.0));
                ui.set_height((screen.height() - 140.0).clamp(300.0, 520.0));
                self.contents(ui)
            } else {
                egui::CentralPanel::default()
                    .show(ui, |ui| self.contents(ui))
                    .inner
            };
            if closing && outcome == Outcome::Open {
                Outcome::Cancel
            } else {
                outcome
            }
        })
    }

    fn contents(&mut self, ui: &mut Ui) -> Outcome {
        let mut outcome = Outcome::Open;
        let mut add_now = false;
        let width = ui.available_width();
        self.top_bar(ui);
        if let Some(problem) = &self.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        // What is left, less the line of buttons at the bottom.
        let body = (ui.available_height() - 60.0).max(150.0);
        // A box of fixed height: the separator between the two sides
        // would otherwise grow as tall as the screen allows.
        ui.allocate_ui_with_layout(vec2(width, body), Layout::left_to_right(Align::Min), |ui| {
            ui.set_max_height(body);
            ui.allocate_ui_with_layout(vec2(170.0, body), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(170.0, body));
                ScrollArea::vertical()
                    .id_salt("places")
                    .max_height(body)
                    .show(ui, |ui| self.places(ui));
            });
            ui.separator();
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), body),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_size(vec2(ui.available_width(), body));
                    add_now = self.list(ui, body);
                },
            );
        });
        if add_now && !self.picked.is_empty() {
            outcome = Outcome::Add(self.chosen());
        }
        ui.separator();
        let note_id = egui::Id::unique("carrick-browser-nothing-picked");
        let now = ui.input(|i| i.time);
        let note = ui
            .data(|d| d.get_temp::<f64>(note_id))
            .filter(|until| now < *until && self.picked.is_empty());
        ui.horizontal(|ui| {
            if let Some(until) = note {
                ui.label(RichText::new(format!("⚠ {NOTHING_PICKED}")).color(ui.visuals().error_fg_color));
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(until - now));
            } else {
                ui.label(RichText::new(self.summary()).color(look::weak(ui)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (add, pressed_anyway) =
                    look::gradient_pressable(ui, !self.picked.is_empty(), "Add to send", vec2(0.0, 30.0));
                if add.clicked() {
                    outcome = Outcome::Add(self.chosen());
                }
                if pressed_anyway {
                    ui.data_mut(|d| d.insert_temp(note_id, now + NOTE_SECONDS));
                }
                if ui.button("Cancel").clicked() {
                    outcome = Outcome::Cancel;
                }
                if ui
                    .add_enabled(!self.picked.is_empty(), egui::Button::new("Clear"))
                    .clicked()
                {
                    self.picked.clear();
                }
            });
        });
        outcome
    }
    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.back.is_empty(), egui::Button::new("⬅"))
                .on_hover_text("Back")
                .clicked()
            {
                self.go_back();
            }
            if ui
                .add_enabled(self.cwd.parent().is_some(), egui::Button::new("⬆"))
                .on_hover_text("Up one folder")
                .clicked()
            {
                self.up();
            }
            // As in Windows' File Explorer: the trail takes the middle and the
            // search box sits at the right edge, named after the folder.
            let search_w = (ui.available_width() * 0.3).clamp(160.0, 280.0);
            let hint = format!("🔍 Search {}", crumb(&self.cwd));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(
                    TextEdit::singleline(&mut self.search)
                        .hint_text(hint)
                        .desired_width(search_w),
                );
                let crumbs_w = (ui.available_width() - 8.0).max(60.0);
                ui.allocate_ui_with_layout(
                    vec2(crumbs_w, ROW),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ScrollArea::horizontal()
                            .id_salt("crumbs")
                            .stick_to_right(true)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    let mut chain: Vec<PathBuf> =
                                        self.cwd.ancestors().map(Path::to_path_buf).collect();
                                    chain.reverse();
                                    let mut go = None;
                                    for (i, dir) in chain.iter().enumerate() {
                                        if i > 0 {
                                            ui.label(RichText::new("›").color(look::weak(ui)));
                                        }
                                        if ui
                                            .add(egui::Button::new(crumb(dir)).frame(false))
                                            .clicked()
                                        {
                                            go = Some(dir.clone());
                                        }
                                    }
                                    if let Some(dir) = go {
                                        self.go(dir);
                                    }
                                });
                            });
                    },
                );
            });
        });
    }

    fn places(&mut self, ui: &mut Ui) {
        let mut go = None;
        for (title, list) in [("Quick", &self.places), ("Drives", &self.drives)] {
            if list.is_empty() {
                continue;
            }
            ui.label(RichText::new(title).small().color(look::weak(ui)));
            for (name, path) in list {
                let icon = if title == "Drives" { "🖴" } else { "🗀" };
                if ui
                    .selectable_label(&self.cwd == path, format!("{icon} {name}"))
                    .clicked()
                {
                    go = Some(path.clone());
                }
            }
            ui.add_space(6.0);
        }
        if let Some(dir) = go {
            self.go(dir);
        }
    }

    /// The lines of the folder. True when a file was double-clicked: it goes
    /// to the send at once, as Add to send does.
    fn list(&mut self, ui: &mut Ui, height: f32) -> bool {
        let needle = self.search.to_lowercase();
        let shown: Vec<Entry> = self
            .entries
            .iter()
            .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .cloned()
            .collect();
        let weak = look::weak(ui);
        let ctx = ui.ctx().clone();
        // The header, with a box that ticks everything shown.
        ui.horizontal(|ui| {
            let mut all = !shown.is_empty() && shown.iter().all(|e| self.is_picked(&e.path));
            let select_all = egui::Checkbox::new(&mut all, RichText::new("Select all").small().color(weak));
            if ui.add_enabled(!shown.is_empty(), select_all).changed() {
                for e in &shown {
                    self.set_picked(&e.path, e.dir, all, &ctx);
                }
            }
            columns(
                ui,
                RichText::new(""),
                RichText::new("Size").small().color(weak),
                RichText::new("Modified").small().color(weak),
            );
        });
        ui.separator();
        if shown.is_empty() {
            ui.label(
                RichText::new(if self.entries.is_empty() {
                    "This folder is empty."
                } else {
                    "Nothing here matches."
                })
                .color(weak),
            );
            return false;
        }
        let mut open = None;
        let mut add_now = false;
        let mut clicked: Option<(usize, bool, bool)> = None;
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let sizes = self.sizes.lock().expect("sizes").clone();
        ScrollArea::vertical()
            .id_salt("entries")
            .max_height(height - 50.0)
            .auto_shrink(false)
            .show_rows(ui, ROW, shown.len(), |ui, rows| {
                for at in rows {
                    let e = &shown[at];
                    let on = self.is_picked(&e.path);
                    // The whole line answers clicks, as in File Explorer; the
                    // box, drawn over it, still ticks on its own.
                    let line = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), ROW));
                    let row = ui.interact(line, ui.scope_id().with(("line", &e.path)), Sense::click());
                    let label = format!("{} {}", if e.dir { "🗀" } else { "🗋" }, e.name);
                    row.widget_info(|| WidgetInfo::selected(Role::ListItem, true, on, &label));
                    if on {
                        ui.painter().rect_filled(line, 4, look::accent(ui).gamma_multiply(0.14));
                    } else if row.hovered() {
                        ui.painter().rect_filled(line, 4, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    if row.double_clicked() {
                        if e.dir {
                            // The first click selected it: only opening was meant.
                            if let Some(before) = self.before_click.take() {
                                self.picked = before;
                            }
                            open = Some(e.path.clone());
                        } else {
                            add_now = true;
                        }
                    } else if row.clicked() {
                        clicked = Some((at, ctrl, shift));
                    }
                    ui.horizontal(|ui| {
                        ui.set_height(ROW);
                        let mut ticked = on;
                        if ui.add(egui::Checkbox::without_text(&mut ticked)).changed() {
                            self.set_picked(&e.path, e.dir, ticked, &ctx);
                            self.anchor = Some(e.path.clone());
                            self.before_click = None;
                        }
                        let size = match (e.dir, e.size) {
                            (false, Some(n)) => fmt::bytes(n),
                            (true, _) if on => match sizes.get(&e.path).copied().flatten() {
                                Some(n) => fmt::bytes(n),
                                None => "counting…".to_string(),
                            },
                            _ => String::new(),
                        };
                        let date = e.modified.map(day).unwrap_or_default();
                        columns(ui, RichText::new(label.clone()), RichText::new(size).color(weak), RichText::new(date).color(weak));
                    });
                }
            });
        if let Some((at, ctrl, shift)) = clicked {
            self.click(&shown, at, ctrl, shift, &ctx);
        }
        if let Some(dir) = open {
            self.go(dir);
        }
        add_now
    }
}

/// Name, size and date in their columns. Only words: the line under them
/// takes the clicks.
fn columns(ui: &mut Ui, name: RichText, size: RichText, date: RichText) {
    let name_w = (ui.available_width() - SIZE_W - DATE_W - 16.0).max(80.0);
    ui.allocate_ui_with_layout(
        vec2(name_w, ROW),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(name_w);
            ui.add(egui::Label::new(name).truncate().selectable(false).sense(Sense::hover()));
        },
    );
    ui.allocate_ui_with_layout(
        vec2(SIZE_W, ROW),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.set_width(SIZE_W);
            ui.add(egui::Label::new(size).selectable(false));
        },
    );
    ui.allocate_ui_with_layout(
        vec2(DATE_W, ROW),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(DATE_W);
            ui.add(egui::Label::new(date).selectable(false));
        },
    );
}

/// The last part of a path for the trail: `C:` for a drive, `/` for the root.
fn crumb(dir: &Path) -> String {
    match dir.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => {
            let root = dir.display().to_string();
            let trimmed = root.trim_end_matches(['\\', '/']);
            if trimmed.is_empty() {
                "/".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

/// The folder's lines: folders first, then files, each by name.
pub fn list(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        // Follows links, so a link to a folder opens like a folder.
        let Ok(meta) = std::fs::metadata(item.path()) else {
            continue;
        };
        if hidden(&name, &meta) {
            continue;
        }
        let dir = meta.is_dir();
        entries.push(Entry {
            name,
            path: item.path(),
            dir,
            size: (!dir).then_some(meta.len()),
            modified: meta.modified().ok(),
        });
    }
    entries.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

#[cfg(windows)]
fn hidden(_name: &str, meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}

#[cfg(not(windows))]
fn hidden(name: &str, _meta: &std::fs::Metadata) -> bool {
    name.starts_with('.')
}

/// Everything inside a folder, without following links.
fn folder_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut todo = vec![dir.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let Ok(items) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in items.flatten() {
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                todo.push(item.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

/// Home and the usual folders of the person, those that exist.
fn places() -> Vec<(String, PathBuf)> {
    let Some(dirs) = directories::UserDirs::new() else {
        return Vec::new();
    };
    let mut places = vec![("Home".to_string(), dirs.home_dir().to_path_buf())];
    for (name, dir) in [
        ("Desktop", dirs.desktop_dir()),
        ("Documents", dirs.document_dir()),
        ("Downloads", dirs.download_dir()),
        ("Pictures", dirs.picture_dir()),
        ("Videos", dirs.video_dir()),
        ("Music", dirs.audio_dir()),
    ] {
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            places.push((name.to_string(), dir.to_path_buf()));
        }
    }
    places
}

/// The drives of this PC: `C:` to `Z:` on Windows; on Linux the root and
/// what is mounted under /media and /run/media.
fn drives() -> Vec<(String, PathBuf)> {
    if cfg!(windows) {
        // A and B are left out: an old floppy drive can take seconds to answer.
        (b'C'..=b'Z')
            .map(|l| PathBuf::from(format!("{}:\\", l as char)))
            .filter(|p| p.is_dir())
            .map(|p| {
                (
                    format!("Disk ({})", p.display().to_string().trim_end_matches('\\')),
                    p,
                )
            })
            .collect()
    } else {
        let mut drives = vec![("Computer".to_string(), PathBuf::from("/"))];
        let user = std::env::var("USER").unwrap_or_default();
        for base in [
            PathBuf::from("/media").join(&user),
            PathBuf::from("/run/media").join(&user),
        ] {
            if let Ok(items) = std::fs::read_dir(base) {
                for item in items.flatten().filter(|i| i.path().is_dir()) {
                    drives.push((item.file_name().to_string_lossy().into_owned(), item.path()));
                }
            }
        }
        drives
    }
}

/// The day of a time, `2026-12-12` (UTC: close enough for a list of files).
fn day(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_read_as_dates() {
        assert_eq!(day(UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            day(UNIX_EPOCH + std::time::Duration::from_secs(1_765_497_600)),
            "2025-12-12"
        );
    }

    #[test]
    fn lists_folders_first_and_hides_dot_files_on_linux() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.txt"), b"12345").unwrap();
        std::fs::create_dir(dir.path().join("a folder")).unwrap();
        std::fs::create_dir(dir.path().join("Z folder")).unwrap();
        let names: Vec<_> = list(dir.path())
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.dir, e.size))
            .collect();
        assert_eq!(
            names,
            vec![
                ("a folder".into(), true, None),
                ("Z folder".into(), true, None),
                ("b.txt".into(), false, Some(5))
            ]
        );
    }

    #[test]
    fn what_is_inside_a_ticked_folder_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("one.jpg"), b"x").unwrap();
        std::fs::write(dir.path().join("note.txt"), b"x").unwrap();
        let ctx = egui::Context::default();
        let mut browser = Browser::new(Some(dir.path().to_path_buf()));
        browser.set_picked(&folder.join("one.jpg"), false, true, &ctx);
        browser.set_picked(&folder, true, true, &ctx);
        browser.set_picked(&dir.path().join("note.txt"), false, true, &ctx);
        assert_eq!(
            browser.chosen(),
            vec![folder.clone(), dir.path().join("note.txt")]
        );
        assert!(browser
            .summary()
            .starts_with("3 selected — 2 files, 1 folder"));
    }

    #[test]
    fn counts_a_folder_with_what_is_inside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/one"), [0; 10]).unwrap();
        std::fs::write(dir.path().join("a/b/two"), [0; 32]).unwrap();
        assert_eq!(folder_size(&dir.path().join("a")), 42);
    }
}
