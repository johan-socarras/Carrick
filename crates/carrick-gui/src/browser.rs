//! "Choose in PC": Carrick's own file browser, where files and folders can be
//! ticked together. The system dialogs choose files or one folder, never both.
//!
//! It looks and works like the system's file explorer (`explorer` has the
//! looks): Windows' File Explorer, or Ubuntu's Files. It also makes folders,
//! renames, and moves to the bin, never deleting for good (`trash`).
//!
//! It lists one folder at a time. What is ticked stays ticked while moving
//! between folders, and the size of a ticked folder is counted on a thread of
//! its own, so a large folder does not stop the window.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use eframe::egui::{
    self,
    emath::Rangef,
    pos2,
    text::{CCursorRange, LayoutJob, TextWrapping},
    vec2, Align, Color32, Frame, Layout, Popup, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, WidgetInfo,
};

use crate::{
    explorer::{self, Line, Look, Skin},
    fmt,
    i18n::{self, k, t, tf, tn},
    look,
    trash::{self, Problem},
};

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

/// How something on its way to the bin ended, once it has.
type Moving = Arc<Mutex<Option<Result<(), Problem>>>>;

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
    /// The system's explorer it looks like. The tests draw both anywhere.
    pub look: Look,
    /// What moves files to the bin. The tests put their own.
    pub to_bin: fn(&[PathBuf]) -> Result<(), Problem>,
    view: View,
    view_loaded: bool,
    asking: Option<Asking>,
    moving: Option<Moving>,
    /// A ticked folder changed its name: its size is counted again.
    recount: bool,
}

/// What pressing Add to send with nothing ticked says, and for how long.
const NOTHING_PICKED: &str = k("Please select files or folders first.");
const NOTE_SECONDS: f64 = 4.0;

const ROW: f32 = 28.0;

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
            title: t("Carrick explorer - Choose what to send").into(),
            anchor: None,
            before_click: None,
            title_bar_told: false,
            title_bar_redraw: false,
            look: Look::of_system(),
            to_bin: trash::move_to_bin,
            view: View { by: By::Name, down: false, list: false },
            view_loaded: false,
            asking: None,
            moving: None,
            recount: false,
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
            Ok(mut entries) => {
                sort(&mut entries, self.view);
                self.entries = entries;
                self.cwd = dir;
                self.problem = None;
                self.search.clear();
                true
            }
            Err(e) => {
                self.problem = Some(tf("Could not open {0}: {1}", &[&dir.display(), &e]));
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
            self.count(path, ctx);
        }
    }

    /// Counts what a folder holds, on a thread of its own.
    fn count(&self, path: &Path, ctx: &egui::Context) {
        self.sizes.lock().expect("sizes").insert(path.to_path_buf(), None);
        let (sizes, path, ctx) = (self.sizes.clone(), path.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let total = folder_size(&path);
            sizes.lock().expect("sizes").insert(path, Some(total));
            ctx.request_repaint();
        });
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
            return t("Click to select, Ctrl or Shift for more. Double-click a folder to open it.").to_string();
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
        let size = if counting { t("counting…").to_string() } else { fmt::bytes(total) };
        format!(
            "{} — {}, {} · {size}",
            tn(self.picked.len() as u64, "1 selected", "{0} selected", &[]),
            fmt::files(files as u64),
            tn(folders as u64, "1 folder", "{0} folders", &[])
        )
    }

    /// The lines of the folder on screen that the search lets through.
    fn shown(&self) -> Vec<Entry> {
        let needle = self.search.to_lowercase();
        self.entries
            .iter()
            .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .cloned()
            .collect()
    }

    /// What Rename and Delete act on: what is ticked among what is on
    /// screen, never what was ticked in another folder.
    fn ticked_here(&self, shown: &[Entry]) -> Vec<(PathBuf, bool)> {
        shown.iter().filter(|e| self.is_picked(&e.path)).map(|e| (e.path.clone(), e.dir)).collect()
    }

    /// Orders by `by`; asked again, the other way round.
    fn order(&mut self, by: By) {
        self.view.down = self.view.by == by && !self.view.down;
        self.view.by = by;
        sort(&mut self.entries, self.view);
    }

    /// Reads the folder again, keeping the search and what is ticked.
    fn refresh(&mut self) {
        let search = std::mem::take(&mut self.search);
        self.load(self.cwd.clone());
        self.search = search;
    }

    /// Makes a folder here.
    fn make_folder(&mut self, name: &str) -> Result<(), String> {
        let path = self.free_name(name, None)?;
        std::fs::create_dir(&path).map_err(|e| tf("Could not create it: {0}", &[&e]))?;
        self.refresh();
        Ok(())
    }

    /// Gives `path` another name in its folder. What was ticked stays so.
    fn rename(&mut self, path: &Path, name: &str) -> Result<(), String> {
        if path.file_name().is_some_and(|n| n.to_string_lossy() == name.trim()) {
            return Ok(());
        }
        let to = self.free_name(name, Some(path))?;
        std::fs::rename(path, &to).map_err(|e| tf("Could not rename it: {0}", &[&e]))?;
        for (picked, _) in &mut self.picked {
            if let Ok(rest) = picked.strip_prefix(path) {
                *picked = if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) };
            }
        }
        let mut sizes = self.sizes.lock().expect("sizes");
        if let Some(size) = sizes.remove(path).flatten() {
            sizes.insert(to, Some(size));
        }
        drop(sizes);
        // A folder still being counted is counted again under its new name.
        self.recount = true;
        self.refresh();
        Ok(())
    }

    /// `name` in the folder on screen, if it can be a name and nothing has it
    /// yet: renaming would otherwise write over what is there. `from` is what
    /// is being renamed: only its capitals may change.
    fn free_name(&self, name: &str, from: Option<&Path>) -> Result<PathBuf, String> {
        let name = name.trim();
        let banned = if cfg!(windows) { "\\ / : * ? \" < > |" } else { "/" };
        let bad = |c: char| c.is_control() || (c != ' ' && banned.contains(c));
        if name.is_empty() || name == "." || name == ".." || name.contains(bad) || (cfg!(windows) && name.ends_with('.')) {
            return Err(tf("That name cannot be used. It cannot be empty or have any of these: {0}", &[&banned]));
        }
        let path = self.cwd.join(name);
        let same = cfg!(windows)
            && from.is_some_and(|f| f.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name.to_lowercase()));
        if !same && path.symlink_metadata().is_ok() {
            return Err(t("There is already something with that name here.").into());
        }
        Ok(path)
    }

    /// Sends `paths` to the bin on a thread of its own.
    fn start_moving(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let gone = |p: &Path| paths.iter().any(|d| p.starts_with(d));
        self.picked.retain(|(p, _)| !gone(p));
        self.problem = None;
        let done = Arc::new(Mutex::new(None));
        self.moving = Some(done.clone());
        let (to_bin, ctx) = (self.to_bin, ctx.clone());
        std::thread::spawn(move || {
            let result = to_bin(&paths);
            *done.lock().expect("moving") = Some(result);
            ctx.request_repaint();
        });
    }

    /// Whether something is on its way to the bin.
    pub fn is_moving(&self) -> bool {
        self.moving.is_some()
    }

    fn finish_moving(&mut self) {
        let Some(result) = self.moving.as_ref().and_then(|m| m.lock().expect("moving").take()) else { return };
        self.moving = None;
        self.refresh();
        let ubuntu = self.look == Look::Ubuntu;
        match result {
            Ok(()) => {}
            Err(Problem::NoBin) => self.problem = Some(t("This place has no Recycle Bin, so it was not deleted.").into()),
            Err(Problem::Other(e)) if ubuntu => self.problem = Some(tf("Could not move it to the Trash: {0}", &[&e])),
            Err(Problem::Other(e)) => self.problem = Some(tf("Could not move it to the Recycle Bin: {0}", &[&e])),
        }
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
            // Escape closes a menu or a question first, and only them.
            let inside = self.asking.is_some() || Popup::is_any_open(ui.ctx());
            let closing = ui
                .ctx()
                .input(|i| i.viewport().close_requested() || (!inside && i.key_pressed(egui::Key::Escape)));
            let outcome = if class == egui::ViewportClass::EmbeddedWindow {
                let screen = ui.ctx().content_rect();
                ui.set_width((screen.width() - 60.0).clamp(320.0, 820.0));
                ui.set_height((screen.height() - 140.0).clamp(300.0, 520.0));
                self.contents(ui)
            } else {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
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
        // How it was last ordered and seen, while Carrick is open.
        let view_id = egui::Id::unique("carrick-browser-view");
        if !std::mem::replace(&mut self.view_loaded, true) {
            if let Some(view) = ui.data(|d| d.get_temp::<View>(view_id)) {
                self.view = view;
                sort(&mut self.entries, view);
            }
        }
        self.finish_moving();
        if std::mem::take(&mut self.recount) {
            self.count_missing(ui.ctx());
        }

        let skin = explorer::skin(self.look, ui.visuals().dark_mode);
        let all = Rect::from_min_size(ui.max_rect().min, ui.available_size());
        ui.allocate_rect(all, Sense::hover());
        let mut ui = ui.new_child(UiBuilder::new().max_rect(all));
        ui.set_clip_rect(all.intersect(ui.clip_rect()));
        skin.dress(&mut ui);
        let ui = &mut ui;

        let shown = self.shown();
        let here = self.ticked_here(&shown);
        let windows = self.look == Look::Windows;
        let mut act = None;

        // Above, the bars; below, the buttons; between them, the places and
        // the files.
        let bars = if windows { 46.0 + 38.0 } else { 48.0 };
        let (above, rest) = all.split_top_bottom_at_y(all.top() + bars);
        let (middle, below) = rest.split_top_bottom_at_y(rest.bottom() - 50.0);
        let side_w = if all.width() < 640.0 { 150.0 } else { 180.0 };
        let (side, files) = middle.split_left_right_at_x(middle.left() + side_w);
        let painter = ui.painter();
        painter.rect_filled(above, 0, skin.bar);
        painter.rect_filled(below, 0, skin.bar);
        painter.rect_filled(side, 0, skin.side);
        painter.rect_filled(files, 0, skin.files);
        let line = Stroke::new(1.0, skin.line);
        if windows {
            painter.hline(all.x_range(), above.bottom() - 0.5, line);
        }
        painter.hline(all.x_range(), below.top() + 0.5, line);
        painter.vline(side.right() - 0.5, middle.y_range(), line);

        let row = |ui: &mut Ui, rect: Rect, salt: &str| {
            let layout = Layout::left_to_right(Align::Center);
            let mut ui = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(rect).layout(layout));
            ui.spacing_mut().item_spacing.x = 4.0;
            ui
        };
        let (nav, commands) = above.split_top_bottom_at_y(above.top() + if windows { 46.0 } else { 48.0 });
        self.nav(&mut row(ui, nav.shrink2(vec2(9.0, 7.0)), "nav"), &skin, &mut act);
        if windows {
            let mut ui = row(ui, commands.shrink2(vec2(9.0, 3.0)), "commands");
            self.commands(&mut ui, &skin, &here, &mut act);
        }

        let mut places = ui.new_child(UiBuilder::new().id_salt("side").max_rect(side.shrink2(vec2(6.0, 0.0))));
        ScrollArea::vertical().id_salt("places").auto_shrink(false).show(&mut places, |ui| self.places(ui, &skin, &mut act));

        let mut list = ui.new_child(UiBuilder::new().id_salt("files").max_rect(files));
        list.set_clip_rect(files.intersect(ui.clip_rect()));
        list.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if let Some(problem) = &self.problem {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)).show(&mut list, |ui| {
                ui.colored_label(skin.error, problem);
            });
        }
        if shown.is_empty() {
            let empty = if self.entries.is_empty() { t("This folder is empty.") } else { t("Nothing here matches.") };
            egui::Frame::new().inner_margin(egui::Margin::same(18)).show(&mut list, |ui| {
                ui.label(RichText::new(empty).color(skin.weak));
            });
        } else if windows || self.view.list {
            self.list(&mut list, &skin, &shown, &mut act);
        } else {
            self.grid(&mut list, &skin, &shown, &mut act);
        }

        let mut outcome = self.foot(&mut row(ui, below.shrink2(vec2(12.0, 9.0)), "foot"), &skin);
        self.ask(ui.ctx(), &skin);

        match act {
            None => {}
            Some(Act::Go(dir)) => self.go(dir),
            Some(Act::Back) => self.go_back(),
            Some(Act::Up) => self.up(),
            Some(Act::Refresh) => {
                self.refresh();
                // What is ticked may have changed inside too.
                self.sizes.lock().expect("sizes").clear();
                self.count_missing(ui.ctx());
            }
            Some(Act::Order(by)) => self.order(by),
            Some(Act::Seen(list)) => self.view.list = list,
            Some(Act::Click(at, ctrl, shift)) => self.click(&shown, at, ctrl, shift, ui.ctx()),
            Some(Act::Tick(at)) => {
                let e = &shown[at];
                self.set_picked(&e.path, e.dir, !self.is_picked(&e.path), ui.ctx());
                self.anchor = Some(e.path.clone());
                self.before_click = None;
            }
            Some(Act::TickAll(on)) => {
                for e in &shown {
                    self.set_picked(&e.path, e.dir, on, ui.ctx());
                }
            }
            Some(Act::Open(at)) => {
                let e = &shown[at];
                if e.dir {
                    // The first click selected it: only opening was meant.
                    if let Some(before) = self.before_click.take() {
                        self.picked = before;
                    }
                    self.go(e.path.clone());
                } else if !self.picked.is_empty() {
                    // A file goes to the send at once, as Add to send does.
                    outcome = Outcome::Add(self.chosen());
                }
            }
            Some(Act::NewFolder) => self.asking = Some(Asking::new(Question::NewFolder, t("New folder").into())),
            Some(Act::Rename) => {
                if let [(path, dir)] = here.as_slice() {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.asking = Some(Asking::new(Question::Rename(path.clone(), *dir), name));
                }
            }
            Some(Act::Delete) if !here.is_empty() => {
                let paths = here.into_iter().map(|(p, _)| p).collect();
                self.asking = Some(Asking::new(Question::Delete(paths), String::new()));
            }
            Some(Act::Delete) => {}
        }
        ui.data_mut(|d| d.insert_temp(view_id, self.view));
        outcome
    }

    /// Counts the ticked folders whose size is not known.
    fn count_missing(&mut self, ctx: &egui::Context) {
        for (path, dir) in self.picked.clone() {
            if dir && !self.sizes.lock().expect("sizes").contains_key(&path) {
                self.count(&path, ctx);
            }
        }
    }

    /// Back, up, the trail and the search; in Ubuntu's look, also how the
    /// files are seen and the menu.
    fn nav(&mut self, ui: &mut Ui, skin: &Skin, act: &mut Option<Act>) {
        let ubuntu = self.look == Look::Ubuntu;
        if explorer::flat(ui, skin, !self.back.is_empty(), Some(Line::Back), None, t("Back")).on_hover_text(t("Back")).clicked() {
            *act = Some(Act::Back);
        }
        let up = t("Up one folder");
        if explorer::flat(ui, skin, self.cwd.parent().is_some(), Some(Line::Up), None, up).on_hover_text(up).clicked() {
            *act = Some(Act::Up);
        }
        if !ubuntu && explorer::flat(ui, skin, true, Some(Line::Refresh), None, t("Refresh")).on_hover_text(t("Refresh")).clicked() {
            *act = Some(Act::Refresh);
        }
        // The trail takes the middle and the search box sits at the right
        // edge, named after the folder.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ubuntu {
                let more = explorer::flat(ui, skin, true, Some(Line::More), None, t("More")).on_hover_text(t("More"));
                Popup::menu(&more).frame(skin.popup(5)).show(|ui| {
                    skin.dress(ui);
                    for (name, what) in [
                        (t("New folder"), Act::NewFolder),
                        (t("Select all"), Act::TickAll(true)),
                        (t("Refresh"), Act::Refresh),
                    ] {
                        if item(ui, true, name) {
                            *act = Some(what);
                        }
                    }
                    ui.separator();
                    ui.label(RichText::new(t("Sort")).small().color(skin.weak));
                    self.orders(ui, act);
                });
                let (icon, name) = if self.view.list { (Line::Grid, t("Icons")) } else { (Line::List, t("List")) };
                if explorer::flat(ui, skin, true, Some(icon), None, name).on_hover_text(name).clicked() {
                    *act = Some(Act::Seen(!self.view.list));
                }
            }
            let search_w = (ui.available_width() * 0.3).clamp(130.0, 200.0);
            let hint = tf("Search {0}", &[&crumb(&self.cwd)]);
            let field = Frame::new().fill(skin.field).corner_radius(skin.radius).inner_margin(egui::Margin::symmetric(10, 6));
            let field = if ubuntu { field } else { field.stroke(Stroke::new(1.0, skin.line)) };
            let edit = TextEdit::singleline(&mut self.search)
                .hint_text(RichText::new(hint).color(skin.weak))
                .frame(field);
            ui.add_sized(vec2(search_w, 31.0), edit);
            let (trail, _) = ui.allocate_exact_size(vec2(ui.available_width(), 31.0), Sense::hover());
            ui.painter().rect_filled(trail, skin.radius, skin.field);
            if !ubuntu {
                ui.painter().rect_stroke(trail, skin.radius, Stroke::new(1.0, skin.line), StrokeKind::Inside);
            }
            let inside = trail.shrink2(vec2(5.0, 0.0));
            let layout = Layout::left_to_right(Align::Center);
            let mut ui = ui.new_child(UiBuilder::new().id_salt("trail").max_rect(inside).layout(layout));
            ui.set_clip_rect(inside.intersect(ui.clip_rect()));
            ScrollArea::horizontal().id_salt("crumbs").stick_to_right(true).show(&mut ui, |ui| {
                ui.spacing_mut().item_spacing.x = 1.0;
                ui.spacing_mut().button_padding = vec2(5.0, 3.0);
                for (i, (name, dir)) in self.trail().into_iter().enumerate() {
                    if i > 0 {
                        ui.label(RichText::new(if ubuntu { "/" } else { "›" }).color(skin.weak));
                    }
                    if ui.button(name).clicked() {
                        *act = Some(Act::Go(dir));
                    }
                }
            });
        });
    }

    /// The folders from the top to this one. Ubuntu's Files starts at Home
    /// when it is inside it.
    fn trail(&self) -> Vec<(String, PathBuf)> {
        let home = self.places.first().map(|(_, p)| p.as_path()).filter(|_| self.look == Look::Ubuntu);
        let mut trail = Vec::new();
        for dir in self.cwd.ancestors() {
            if Some(dir) == home {
                trail.push((t("Home").to_string(), dir.to_path_buf()));
                break;
            }
            trail.push((crumb(dir), dir.to_path_buf()));
        }
        trail.reverse();
        trail
    }

    /// Windows' bar: New folder, Rename, Delete and Sort.
    fn commands(&mut self, ui: &mut Ui, skin: &Skin, here: &[(PathBuf, bool)], act: &mut Option<Act>) {
        let free = self.moving.is_none();
        for (icon, name, on, what) in [
            (Line::Add, t("New folder"), free, Act::NewFolder),
            (Line::Rename, t("Rename"), free && here.len() == 1, Act::Rename),
            (Line::Delete, t("Delete"), free && !here.is_empty(), Act::Delete),
        ] {
            if explorer::flat(ui, skin, on, Some(icon), Some(name), name).clicked() {
                *act = Some(what);
            }
        }
        let sort = explorer::flat(ui, skin, true, Some(Line::Sort), Some(t("Sort")), t("Sort"));
        Popup::menu(&sort).frame(skin.popup(5)).show(|ui| {
            skin.dress(ui);
            self.orders(ui, act);
        });
    }

    /// The ways to order, with an arrow at the one in use.
    fn orders(&self, ui: &mut Ui, act: &mut Option<Act>) {
        for by in By::ALL {
            if item(ui, true, &self.with_arrow(by)) {
                *act = Some(Act::Order(by));
            }
        }
    }

    /// The arrows are of the window's own fonts: Ubuntu's has no `↑`.
    fn with_arrow(&self, by: By) -> String {
        match (self.view.by == by, self.view.down) {
            (false, _) => by.name().to_string(),
            (true, false) => format!("{} ⏶", by.name()),
            (true, true) => format!("{} ⏷", by.name()),
        }
    }

    fn places(&self, ui: &mut Ui, skin: &Skin, act: &mut Option<Act>) {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add_space(8.0);
        let height = if self.look == Look::Ubuntu { 33.0 } else { 29.0 };
        for (drive, list) in [(false, &self.places), (true, &self.drives)] {
            if drive && !list.is_empty() {
                let (gap, _) = ui.allocate_exact_size(vec2(ui.available_width(), 15.0), Sense::hover());
                ui.painter().hline(gap.shrink(8.0).x_range(), gap.center().y, Stroke::new(1.0, skin.line));
            }
            for (name, path) in list {
                let name = i18n::t_any(name);
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
                let on = &self.cwd == path;
                response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &name));
                if on || response.hovered() || response.has_focus() {
                    ui.painter().rect_filled(rect, skin.radius, if on { skin.on } else { skin.hover });
                }
                let icon = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(18.0, 18.0));
                if drive {
                    explorer::disk_icon(ui, icon);
                } else {
                    explorer::folder_icon(ui, icon, self.look);
                }
                let words = Rect::from_min_max(pos2(rect.left() + 35.0, rect.top()), rect.max - vec2(6.0, 0.0));
                words_in(ui, words, &name, skin.text, Align::Min);
                if response.clicked() {
                    *act = Some(Act::Go(path.clone()));
                }
            }
        }
        ui.add_space(8.0);
    }

    /// What a line or an icon of the folder answers to, alike in both views:
    /// clicks, double clicks and the menu of the right button.
    fn answer(&self, response: &Response, skin: &Skin, shown: &[Entry], at: usize, act: &mut Option<Act>) {
        let e = &shown[at];
        let on = self.is_picked(&e.path);
        response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, on, &e.name));
        if response.double_clicked() {
            *act = Some(Act::Open(at));
        } else if response.clicked() {
            let (ctrl, shift) = response.ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
            *act = Some(Act::Click(at, ctrl, shift));
        } else if response.secondary_clicked() && !on {
            // The menu is about what is under it.
            *act = Some(Act::Click(at, false, false));
        }
        Popup::context_menu(response).frame(skin.popup(5)).show(|ui| {
            skin.dress(ui);
            let free = self.moving.is_none();
            if e.dir && item(ui, true, t("Open")) {
                *act = Some(Act::Open(at));
            }
            let one = self.ticked_here(shown).len() == 1;
            if one && item(ui, free, t("Rename")) {
                *act = Some(Act::Rename);
            }
            let delete = if self.look == Look::Ubuntu { t("Move to Trash") } else { t("Delete") };
            if item(ui, free, delete) {
                *act = Some(Act::Delete);
            }
        });
    }

    /// The box of an entry: there when it is ticked or under the pointer,
    /// and always for a screen reader.
    fn tick(&self, ui: &Ui, skin: &Skin, rect: Rect, over: bool, (at, e): (usize, &Entry), act: &mut Option<Act>) {
        let on = self.is_picked(&e.path);
        let response = ui.interact(rect.expand(5.0), ui.scope_id().with(("tick", &e.path)), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, &e.name));
        if on || over || response.hovered() || response.has_focus() {
            explorer::tick(ui, rect, on, skin);
        }
        if response.clicked() {
            *act = Some(Act::Tick(at));
        }
    }

    /// The folder in lines: name, date, type and size.
    fn list(&self, ui: &mut Ui, skin: &Skin, shown: &[Entry], act: &mut Option<Act>) {
        let columns = Columns::of(ui.max_rect().x_range());
        // The header: a box that ticks everything shown, and the columns,
        // which order by themselves when pressed.
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
        let all = shown.iter().all(|e| self.is_picked(&e.path));
        let tick = Rect::from_center_size(pos2(columns.tick, head.center().y), vec2(15.0, 15.0));
        let select_all = ui.interact(tick.expand(5.0), ui.scope_id().with("select all"), Sense::click());
        select_all.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, all, t("Select all")));
        explorer::tick(ui, tick, all, skin);
        if select_all.on_hover_text(t("Select all")).clicked() {
            *act = Some(Act::TickAll(!all));
        }
        for by in By::ALL {
            let Some(range) = columns.range(by) else { continue };
            let rect = Rect::from_x_y_ranges(range, head.y_range());
            let response = ui.interact(rect, ui.scope_id().with(("column", by.name())), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::ColumnHeader, true, by.name()));
            if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, 0, skin.hover);
            }
            let side = if by == By::Size { Align::Max } else { Align::Min };
            words_in(ui, rect.shrink2(vec2(6.0, 0.0)), &self.with_arrow(by), skin.weak, side);
            if response.clicked() {
                *act = Some(Act::Order(by));
            }
        }
        ui.painter().hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, skin.line));

        let sizes = self.sizes.lock().expect("sizes").clone();
        ScrollArea::vertical().id_salt("entries").auto_shrink(false).show_rows(ui, ROW, shown.len(), |ui, rows| {
            for at in rows {
                let e = &shown[at];
                let on = self.is_picked(&e.path);
                let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                // The whole line answers clicks, as in File Explorer; the
                // box, over it, still ticks on its own.
                let row = ui.interact(line, ui.scope_id().with(("line", &e.path)), Sense::click());
                self.answer(&row, skin, shown, at, act);
                let over = row.contains_pointer();
                if on || over || row.has_focus() {
                    ui.painter().rect_filled(line, 0, if on { skin.selected } else { skin.hover });
                }
                let y = line.center().y;
                self.tick(ui, skin, Rect::from_center_size(pos2(columns.tick, y), vec2(15.0, 15.0)), over, (at, e), act);
                let icon = Rect::from_center_size(pos2(columns.name.min + 15.0, y), vec2(18.0, 18.0));
                self.icon(ui, icon, e);
                let weak = if on { skin.text } else { skin.weak };
                let cell = |range: Rangef| Rect::from_x_y_ranges(range, line.y_range()).shrink2(vec2(6.0, 0.0));
                let mut name = cell(columns.name);
                name.min.x = icon.right() + 8.0;
                if words_in(ui, name, &e.name, skin.text, Align::Min) {
                    row.on_hover_text(&e.name);
                }
                if let Some(range) = columns.date {
                    words_in(ui, cell(range), &e.modified.map(when).unwrap_or_default(), weak, Align::Min);
                }
                if let Some(range) = columns.kind {
                    words_in(ui, cell(range), &self.kind(e), weak, Align::Min);
                }
                // A folder has a size once it is ticked.
                let size = match (e.dir, e.size) {
                    (false, Some(n)) => fmt::bytes(n),
                    (true, _) if on => match sizes.get(&e.path).copied().flatten() {
                        Some(n) => fmt::bytes(n),
                        None => t("counting…").to_string(),
                    },
                    _ => String::new(),
                };
                words_in(ui, cell(columns.size), &size, weak, Align::Max);
            }
        });
    }

    /// The folder in large icons, as Ubuntu's Files.
    fn grid(&self, ui: &mut Ui, skin: &Skin, shown: &[Entry], act: &mut Option<Act>) {
        const GAP: f32 = 6.0;
        const EDGE: f32 = 12.0;
        let width = ui.available_width() - 2.0 * EDGE;
        let across = (((width + GAP) / (112.0 + GAP)).floor() as usize).max(1);
        let cell = vec2((width - GAP * (across - 1) as f32) / across as f32, 118.0);
        ui.add_space(8.0);
        ScrollArea::vertical().id_salt("icons").auto_shrink(false).show_rows(ui, cell.y + GAP, shown.len().div_ceil(across), |ui, rows| {
            for row in rows {
                let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), cell.y + GAP), Sense::hover());
                for at in row * across..((row + 1) * across).min(shown.len()) {
                    let e = &shown[at];
                    let on = self.is_picked(&e.path);
                    let left = strip.left() + EDGE + (at - row * across) as f32 * (cell.x + GAP);
                    let rect = Rect::from_min_size(pos2(left, strip.top() + GAP / 2.0), cell);
                    let response = ui.interact(rect, ui.scope_id().with(("icon", &e.path)), Sense::click());
                    self.answer(&response, skin, shown, at, act);
                    let over = response.contains_pointer();
                    if on || over || response.has_focus() {
                        ui.painter().rect_filled(rect, 10, if on { skin.selected } else { skin.hover });
                    }
                    let icon = Rect::from_center_size(pos2(rect.center().x, rect.top() + 39.0), vec2(58.0, 58.0));
                    self.icon(ui, icon, e);
                    let tick = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(15.0, 15.0));
                    self.tick(ui, skin, tick, over, (at, e), act);
                    // The name in two lines at most.
                    let mut job = LayoutJob::simple(e.name.clone(), explorer::font(explorer::SMALL), skin.text, cell.x - 10.0);
                    job.wrap.max_rows = 2;
                    job.wrap.break_anywhere = false;
                    job.halign = Align::Center;
                    let galley = ui.painter().layout_job(job);
                    let elided = galley.elided;
                    ui.painter().galley(pos2(rect.center().x, rect.top() + 74.0), galley, skin.text);
                    if elided {
                        response.on_hover_text(&e.name);
                    }
                }
            }
        });
    }

    fn icon(&self, ui: &Ui, rect: Rect, e: &Entry) {
        if e.dir {
            explorer::folder_icon(ui, rect, self.look);
        } else {
            explorer::file_icon(ui, rect);
        }
    }

    /// "File folder", "XLSX file".
    fn kind(&self, e: &Entry) -> String {
        match (e.dir, extension(&e.name)) {
            (true, _) if self.look == Look::Windows => t("File folder").to_string(),
            (true, _) => t("Folder").to_string(),
            (false, Some(x)) => tf("{0} file", &[&x.to_uppercase()]),
            (false, None) => t("File").to_string(),
        }
    }

    /// What is ticked, and the buttons that end this.
    fn foot(&mut self, ui: &mut Ui, skin: &Skin) -> Outcome {
        let mut outcome = Outcome::Open;
        let note_id = egui::Id::unique("carrick-browser-nothing-picked");
        let now = ui.input(|i| i.time);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (add, pressed_anyway) =
                look::gradient_pressable(ui, !self.picked.is_empty(), t("Add to send"), vec2(0.0, 30.0));
            if add.clicked() {
                outcome = Outcome::Add(self.chosen());
            }
            if pressed_anyway && self.asking.is_none() {
                ui.data_mut(|d| d.insert_temp(note_id, now + NOTE_SECONDS));
            }
            if explorer::flat(ui, skin, true, None, Some(t("Cancel")), t("Cancel")).clicked() {
                outcome = Outcome::Cancel;
            }
            if explorer::flat(ui, skin, !self.picked.is_empty(), None, Some(t("Clear")), t("Clear")).clicked() {
                self.picked.clear();
            }
            let note = ui.data(|d| d.get_temp::<f64>(note_id)).filter(|until| now < *until && self.picked.is_empty());
            let (words, color) = if let Some(until) = note {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(until - now));
                (format!("⚠ {}", t(NOTHING_PICKED)), skin.error)
            } else if self.moving.is_some() {
                let words = if self.look == Look::Ubuntu { t("Moving to the Trash…") } else { t("Moving to the Recycle Bin…") };
                (words.to_string(), skin.weak)
            } else {
                (self.summary(), skin.weak)
            };
            let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            if words_in(ui, rect, &words, color, Align::Min) {
                response.on_hover_text(words);
            }
        });
        outcome
    }

    /// The question on screen, if there is one: a name, or whether to delete.
    fn ask(&mut self, ctx: &egui::Context, skin: &Skin) {
        let Some(mut asking) = self.asking.take() else { return };
        let ubuntu = self.look == Look::Ubuntu;
        let (title, yes) = match &asking.question {
            Question::NewFolder => (t("Name of the new folder").to_string(), t("Create")),
            Question::Rename(..) => (t("New name").to_string(), t("Rename")),
            Question::Delete(paths) => {
                let one = match paths.as_slice() {
                    [path] => path.file_name().map(|n| n.to_string_lossy().into_owned()),
                    _ => None,
                };
                let n = paths.len() as u64;
                let title = match (one, ubuntu) {
                    (Some(name), true) => tf("Move “{0}” to the Trash?", &[&name]),
                    (Some(name), false) => tf("Move “{0}” to the Recycle Bin?", &[&name]),
                    (None, true) => tn(n, "Move 1 item to the Trash?", "Move {0} items to the Trash?", &[]),
                    (None, false) => tn(n, "Move 1 item to the Recycle Bin?", "Move {0} items to the Recycle Bin?", &[]),
                };
                (title, t("Move"))
            }
        };
        let (mut go, mut leave) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("carrick-browser-question")).frame(skin.popup(18)).show(ctx, |ui| {
            skin.dress(ui);
            ui.set_width(350.0);
            ui.label(title);
            ui.add_space(4.0);
            if !matches!(asking.question, Question::Delete(_)) {
                let field = Frame::new()
                    .fill(skin.field)
                    .stroke(Stroke::new(1.0, skin.accent))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(9, 6));
                let mut edit = TextEdit::singleline(&mut asking.name).desired_width(f32::INFINITY).frame(field).show(ui);
                if !std::mem::replace(&mut asking.focused, true) {
                    // The name ready to be typed over; a file keeps its ending.
                    let stem = match (&asking.question, extension(&asking.name)) {
                        (Question::Rename(_, false), Some(x)) => &asking.name[..asking.name.len() - x.len() - 1],
                        _ => &asking.name,
                    };
                    edit.state.cursor.set_char_range(Some(CCursorRange::select_all_str(stem)));
                    edit.state.store(ui.ctx(), edit.response.id);
                    edit.response.request_focus();
                }
                go = edit.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if let Some(problem) = &asking.problem {
                    ui.colored_label(skin.error, problem);
                }
            }
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                go |= explorer::flat(ui, skin, true, None, Some(yes), yes).clicked();
                leave = explorer::flat(ui, skin, true, None, Some(t("Cancel")), t("Cancel")).clicked();
            });
        });
        if go {
            let result = match &asking.question {
                Question::NewFolder => self.make_folder(&asking.name),
                Question::Rename(path, _) => self.rename(path, &asking.name),
                Question::Delete(paths) => {
                    self.start_moving(paths.clone(), ctx);
                    Ok(())
                }
            };
            match result {
                Ok(()) => return,
                Err(problem) => {
                    asking.problem = Some(problem);
                    asking.focused = false;
                }
            }
        } else if leave || modal.should_close() {
            return;
        }
        self.asking = Some(asking);
    }
}

/// What a press on the browser asks for, done once it is drawn.
#[derive(Debug, Clone)]
enum Act {
    Go(PathBuf),
    Back,
    Up,
    Refresh,
    Order(By),
    /// In lines, or in icons.
    Seen(bool),
    /// The entry, and whether Ctrl and Shift were held.
    Click(usize, bool, bool),
    Tick(usize),
    TickAll(bool),
    Open(usize),
    NewFolder,
    Rename,
    Delete,
}

/// What the folder is ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Name,
    Date,
    Kind,
    Size,
}

impl By {
    const ALL: [By; 4] = [By::Name, By::Date, By::Kind, By::Size];

    fn name(self) -> &'static str {
        match self {
            By::Name => t("Name"),
            By::Date => t("Date modified"),
            By::Kind => t("Type"),
            By::Size => t("Size"),
        }
    }
}

/// How the folder is seen: by what it is ordered, the largest first or not,
/// and, in Ubuntu's look, in lines instead of icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    by: By,
    down: bool,
    list: bool,
}

/// Folders first, then files, each by what `view` says; equals by name.
fn sort(entries: &mut [Entry], view: View) {
    let name = |e: &Entry| e.name.to_lowercase();
    let kind = |e: &Entry| extension(&e.name).map(str::to_lowercase);
    entries.sort_by(|a, b| {
        let order = match view.by {
            By::Name => name(a).cmp(&name(b)),
            By::Date => a.modified.cmp(&b.modified),
            By::Kind if a.dir => Ordering::Equal,
            By::Kind => kind(a).cmp(&kind(b)),
            By::Size => a.size.cmp(&b.size),
        };
        let order = if view.down { order.reverse() } else { order };
        b.dir.cmp(&a.dir).then(order).then_with(|| name(a).cmp(&name(b)))
    });
}

/// The ending of a file's name, without the dot.
fn extension(name: &str) -> Option<&str> {
    Path::new(name).extension().and_then(|x| x.to_str()).filter(|x| !x.is_empty())
}

fn when(time: SystemTime) -> String {
    let secs = time.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    fmt::day_and_time(&fmt::local(secs))
}

/// A question over the browser.
struct Asking {
    question: Question,
    name: String,
    /// Why the name typed did not do.
    problem: Option<String>,
    focused: bool,
}

enum Question {
    NewFolder,
    /// What is renamed, and whether it is a folder.
    Rename(PathBuf, bool),
    Delete(Vec<PathBuf>),
}

impl Asking {
    fn new(question: Question, name: String) -> Self {
        Self { question, name, problem: None, focused: false }
    }
}

/// Where each column of the list goes. In a narrow window the type goes
/// first, then the date: the name keeps its room.
struct Columns {
    tick: f32,
    name: Rangef,
    date: Option<Rangef>,
    kind: Option<Rangef>,
    size: Rangef,
}

impl Columns {
    fn of(x: Rangef) -> Self {
        const DATE: f32 = 165.0;
        const KIND: f32 = 105.0;
        const SIZE: f32 = 92.0;
        let start = x.min + 34.0;
        // The scroll bar goes at the edge.
        let mut end = x.max - 8.0;
        let mut take = |w: f32| {
            end -= w;
            Rangef::new(end, end + w)
        };
        let size = take(SIZE);
        let kind = (x.span() > 560.0).then(|| take(KIND));
        let date = (x.span() > 360.0).then(|| take(DATE));
        Self { tick: x.min + 18.0, name: Rangef::new(start, end), date, kind, size }
    }

    fn range(&self, by: By) -> Option<Rangef> {
        match by {
            By::Name => Some(self.name),
            By::Date => self.date,
            By::Kind => self.kind,
            By::Size => Some(self.size),
        }
    }
}

/// A line of a menu, which closes when it is chosen, also from the keyboard
/// or a screen reader.
fn item(ui: &mut Ui, enabled: bool, name: &str) -> bool {
    let clicked = ui.add_enabled(enabled, egui::Button::new(name)).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// One line of words in `rect`, cut with … when they do not fit. Returns
/// whether they were cut.
fn words_in(ui: &Ui, rect: Rect, words: &str, color: Color32, side: Align) -> bool {
    let mut job = LayoutJob::simple_singleline(words.to_owned(), explorer::font(explorer::BODY), color);
    job.wrap = TextWrapping::truncate_at_width(rect.width().max(0.0));
    let galley = ui.painter().layout_job(job);
    let x = if side == Align::Max { rect.right() - galley.size().x } else { rect.left() };
    let cut = galley.elided;
    ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
    cut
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
    sort(&mut entries, View { by: By::Name, down: false, list: false });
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
    let mut places = vec![(k("Home").to_string(), dirs.home_dir().to_path_buf())];
    for (name, dir) in [
        (k("Desktop"), dirs.desktop_dir()),
        (k("Documents"), dirs.document_dir()),
        (k("Downloads"), dirs.download_dir()),
        (k("Pictures"), dirs.picture_dir()),
        (k("Videos"), dirs.video_dir()),
        (k("Music"), dirs.audio_dir()),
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
                    tf("Disk ({0})", &[&p.display().to_string().trim_end_matches('\\')]),
                    p,
                )
            })
            .collect()
    } else {
        let mut drives = vec![(k("Computer").to_string(), PathBuf::from("/"))];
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

#[cfg(test)]
mod tests {
    use super::*;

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
