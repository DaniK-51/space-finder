//! Main application window: overview, folder tree, files, visualization.

pub mod files;
pub mod tree;
pub mod treemap;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use eframe::egui::{self, Color32, RichText, Ui};

use crate::index::{Index, ScanInfo};
use crate::jobs::{self, Job, JobEvent, Jobs};
use crate::model::{
    format_time, human_size, percent, FileEntry, Metric, Prepared, ScanResult, ViewSpec,
};
use crate::scanner::{self, ScanHandle, ScanMsg};

pub use crate::model::SortKey;

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Tab {
    Files,
    Treemap,
    Exts,
}

const MIN_SIZE_CHOICES: [(&str, u64); 7] = [
    ("any size", 0),
    ("≥ 1 KB", 1024),
    ("≥ 10 KB", 10 * 1024),
    ("≥ 1 MB", 1024 * 1024),
    ("≥ 10 MB", 10 * 1024 * 1024),
    ("≥ 100 MB", 100 * 1024 * 1024),
    ("≥ 1 GB", 1024 * 1024 * 1024),
];

pub struct App {
    pub index: Option<Index>,
    pub scans: Vec<ScanInfo>,
    pub selected_scan: Option<i64>,
    index_status: Option<String>,

    scan: Option<ScanHandle>,
    progress: (u64, u64),
    /// Index save phase: total rows.
    save_phase: Option<u64>,
    pub status: String,

    /// Background jobs: snapshot loading and file list building.
    jobs: Jobs,
    /// A snapshot is being loaded from the index: expected row count.
    loading: Option<u64>,
    /// Sequence number of the last list request (stale-response guard).
    view_seq: u64,
    /// The file list is being recomputed in the background.
    view_pending: bool,

    pub result: Option<Arc<ScanResult>>,
    /// "Folder -> subfolders" index for the tree and the treemap.
    pub children: tree::Children,
    /// Extension statistics: (extension, size, on-disk, count).
    pub ext_stats: Vec<(String, u64, u64, u64)>,

    pub scope: PathBuf,
    pub expanded: HashSet<PathBuf>,

    pub filter_text: String,
    pub use_regex: bool,
    pub regex_err: Option<String>,
    pub min_size: u64,
    pub ext_filter: Option<String>,
    pub sort: SortKey,
    pub sort_desc: bool,
    /// Which size to display: logical or actual on-disk.
    pub metric: Metric,
    /// Filtered and sorted indices into `result.files`.
    pub view: Vec<u32>,
    pub view_dirty: bool,

    pub selected: Option<u32>,
    tab: Tab,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        // Fonts: the default egui set lacks many symbols
        // (▸▾▲▼☁ etc.) - add Noto Sans Symbols 2 (OFL) as a fallback.
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "symbols".to_owned(),
            std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
                "../fonts/NotoSansSymbols2-Regular.ttf"
            ))),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push("symbols".to_owned());
        }
        cc.egui_ctx.set_fonts(fonts);

        let mut visuals = egui::Visuals::dark();
        visuals.slider_trailing_fill = true;
        visuals.selection.bg_fill = Color32::from_rgb(45, 90, 140);
        cc.egui_ctx.set_visuals(visuals);
        let theme = cc.egui_ctx.theme();
        cc.egui_ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 4.0);
        });

        let mut app = App {
            index: None,
            scans: Vec::new(),
            selected_scan: None,
            index_status: None,
            scan: None,
            progress: (0, 0),
            save_phase: None,
            status: "Select a folder to scan".into(),
            jobs: jobs::start(),
            loading: None,
            view_seq: 0,
            view_pending: false,
            result: None,
            children: HashMap::new(),
            ext_stats: Vec::new(),
            scope: PathBuf::new(),
            expanded: HashSet::new(),
            filter_text: String::new(),
            use_regex: false,
            regex_err: None,
            min_size: 0,
            ext_filter: None,
            sort: SortKey::OnDisk,
            sort_desc: true,
            metric: Metric::OnDisk,
            view: Vec::new(),
            view_dirty: true,
            selected: None,
            tab: Tab::Files,
        };

        // Open the index; the latest snapshot loads in the background.
        match Index::open_default() {
            Ok(index) => {
                app.scans = index.list_scans(200);
                if let Some(first) = app.scans.first().cloned() {
                    app.status = format!(
                        "Loading snapshot from {}…",
                        format_time(Some(first.scanned_at_ms))
                    );
                    app.selected_scan = Some(first.id);
                    app.loading = Some(first.file_count);
                    let _ = app.jobs.tx.send(Job::LoadScan { id: first.id });
                }
                app.index = Some(index);
            }
            Err(e) => app.index_status = Some(format!("Index unavailable: {e}")),
        }

        app
    }

    // ------------------------------------------------------------------- scan

    fn pick_root(&mut self) {
        if let Some(dir) = rfd::FileDialog::new()
            .set_title("Select a folder to scan")
            .pick_folder()
        {
            self.begin_scan(dir);
        }
    }

    fn begin_scan(&mut self, root: PathBuf) {
        if let Some(scan) = &self.scan {
            scan.cancel();
        }
        self.status = format!("Scanning {}…", root.display());
        self.progress = (0, 0);
        self.save_phase = None;
        self.scan = Some(scanner::start_scan(root, true, true));
    }

    fn pump_scan(&mut self) {
        let mut finished: Option<ScanMsg> = None;
        if let Some(scan) = &self.scan {
            while let Ok(msg) = scan.rx.try_recv() {
                match msg {
                    ScanMsg::Progress { entries, bytes } => self.progress = (entries, bytes),
                    ScanMsg::Saving { total } => self.save_phase = Some(total),
                    other => finished = Some(other),
                }
            }
        }
        if let Some(msg) = finished {
            match msg {
                ScanMsg::Done {
                    prepared,
                    saved_id,
                    save_err,
                } => {
                    let entries = prepared.result.file_count;
                    let ms = prepared.result.duration_ms;
                    self.scan = None;
                    self.save_phase = None;
                    self.status = format!(
                        "Done: {} files, {} in {:.1} s",
                        entries,
                        human_size(prepared.result.total_size),
                        ms as f64 / 1000.0
                    );
                    match (saved_id, save_err) {
                        (Some(id), _) => {
                            self.selected_scan = Some(id);
                            if let Some(index) = &self.index {
                                self.scans = index.list_scans(200);
                            }
                            let status = std::mem::take(&mut self.status);
                            self.status = format!("{status} · saved to the index");
                        }
                        (None, Some(e)) => self.index_status = Some(e),
                        _ => {}
                    }
                    self.apply_prepared(*prepared);
                }
                ScanMsg::Cancelled => {
                    self.scan = None;
                    self.save_phase = None;
                    self.status = "Scan cancelled".into();
                }
                _ => {}
            }
        }
    }

    /// Events from the background job pool.
    fn pump_jobs(&mut self) {
        while let Ok(ev) = self.jobs.rx.try_recv() {
            match ev {
                JobEvent::Loaded(prepared) => {
                    self.loading = None;
                    self.status = format!(
                        "Snapshot from {} ({})",
                        format_time(Some(prepared.result.scanned_at_ms)),
                        prepared.result.root.display()
                    );
                    self.apply_prepared(*prepared);
                }
                JobEvent::LoadFailed(e) => {
                    self.loading = None;
                    self.status = format!("Snapshot load failed: {e}");
                }
                JobEvent::ViewDone { seq, view } => {
                    if seq == self.view_seq {
                        self.view = view;
                        self.view_pending = false;
                    }
                }
            }
        }
    }

    /// Accepts prepared data (all computation already done in the background).
    pub fn apply_prepared(&mut self, p: Prepared) {
        self.scope = p.result.root.clone();
        self.expanded.clear();
        self.expanded.insert(p.result.root.clone());
        self.selected = None;
        self.ext_stats = p.ext_stats;
        self.children = p.children;
        self.result = Some(Arc::new(p.result));
        self.view_dirty = true;
    }

    // ----------------------------------------------------------------- filters

    /// Asks the background thread to rebuild the list: filter + sort.
    pub fn request_view(&mut self) {
        self.view_dirty = false;

        // Validate regex right away for instant feedback.
        self.regex_err = None;
        if self.use_regex && !self.filter_text.is_empty() {
            if let Err(e) = regex::Regex::new(&self.filter_text) {
                self.regex_err = Some(format!("Regex error: {e}"));
                self.view.clear();
                self.view_pending = false;
                return;
            }
        }

        let Some(result) = self.result.clone() else {
            self.view.clear();
            self.view_pending = false;
            return;
        };
        self.view_seq += 1;
        self.view_pending = true;
        let spec = ViewSpec {
            scope: self.scope.clone(),
            filter_text: self.filter_text.clone(),
            use_regex: self.use_regex,
            min_size: self.min_size,
            ext_filter: self.ext_filter.clone(),
            metric: self.metric,
            sort: self.sort,
            sort_desc: self.sort_desc,
        };
        let _ = self.jobs.tx.send(Job::BuildView {
            result,
            spec,
            seq: self.view_seq,
        });
    }

    pub fn set_scope(&mut self, dir: PathBuf) {
        self.scope = dir;
        self.selected = None;
        self.view_dirty = true;
    }

    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort == key {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort = key;
            self.sort_desc = key != SortKey::Name;
        }
        self.view_dirty = true;
    }

    pub fn selected_file(&self) -> Option<&FileEntry> {
        let r = self.result.as_ref()?;
        r.files.get(self.selected? as usize)
    }

    fn load_index_scan(&mut self, id: i64) {
        let expected = self
            .scans
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.file_count)
            .unwrap_or(0);
        // Mark the selected snapshot immediately - the menu updates without delay.
        self.selected_scan = Some(id);
        self.status = "Loading snapshot from the index…".into();
        self.loading = Some(expected);
        let _ = self.jobs.tx.send(Job::LoadScan { id });
    }

    // ------------------------------------------------------------------ panels

    fn top_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Select folder…").clicked() {
                    self.pick_root();
                }
                let scanning = self.scan.is_some();
                if ui
                    .add_enabled(!scanning, egui::Button::new("Rescan"))
                    .clicked()
                {
                    let root = self
                        .result
                        .as_ref()
                        .map(|r| r.root.clone())
                        .unwrap_or_default();
                    if !root.as_os_str().is_empty() {
                        self.begin_scan(root);
                    }
                }
                if scanning {
                    if ui.button("Cancel").clicked() {
                        self.scan.as_ref().unwrap().cancel();
                    }
                    if let Some(total) = self.save_phase {
                        // Saving the snapshot to the index.
                        let saved = self
                            .scan
                            .as_ref()
                            .map(|s| s.save_progress.load(Relaxed))
                            .unwrap_or(0);
                        let frac = if total == 0 {
                            1.0
                        } else {
                            (saved as f32 / total as f32).min(1.0)
                        };
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(260.0)
                                .text(format!("Saving to index: {saved} / {total}")),
                        );
                    } else {
                        ui.add(
                            egui::ProgressBar::new(0.0)
                                .animate(true)
                                .desired_width(260.0)
                                .text(format!(
                                    "Scanning: {} files · {}",
                                    self.progress.0,
                                    human_size(self.progress.1)
                                )),
                        );
                    }
                } else if let Some(total) = self.loading {
                    let done = self.jobs.progress.load(Relaxed);
                    let frac = if total == 0 {
                        0.0
                    } else {
                        (done as f32 / total as f32).min(1.0)
                    };
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(260.0)
                            .text(format!("Loading snapshot: {done} / {total}")),
                    );
                }

                ui.separator();
                ui.label("Metric:");
                if ui
                    .selectable_value(&mut self.metric, Metric::Logical, "size")
                    .on_hover_text("How much the file weighs (logical size)")
                    .clicked()
                {
                    self.view_dirty = true;
                }
                if ui
                    .selectable_value(&mut self.metric, Metric::OnDisk, "on disk")
                    .on_hover_text(
                        "How much the file actually occupies on disk: compression, sparse, cloud offload",
                    )
                    .clicked()
                {
                    self.view_dirty = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.index.is_some() && !self.scans.is_empty() {
                        let cur = self
                            .selected_scan
                            .or_else(|| self.scans.first().map(|s| s.id));
                        let scans = self.scans.clone();
                        let label = scans
                            .iter()
                            .find(|s| Some(s.id) == cur)
                            .map(|s| {
                                format!(
                                    "{} · {} · {}",
                                    root_label(&s.root),
                                    format_time(Some(s.scanned_at_ms)),
                                    human_size(s.total_size)
                                )
                            })
                            .unwrap_or_else(|| "Index snapshots".into());
                        let mut to_load: Option<i64> = None;
                        let mut to_delete: Option<i64> = None;
                        egui::ComboBox::from_id_salt("scans")
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                for s in &scans {
                                    let text = format!(
                                        "{} · {} · {} · {} files",
                                        root_label(&s.root),
                                        format_time(Some(s.scanned_at_ms)),
                                        human_size(s.total_size),
                                        s.file_count
                                    );
                                    ui.horizontal(|ui| {
                                        if ui
                                            .selectable_label(Some(s.id) == cur, text)
                                            .on_hover_text(&s.root)
                                            .clicked()
                                        {
                                            to_load = Some(s.id);
                                        }
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Delete this snapshot from the index")
                                            .clicked()
                                        {
                                            to_delete = Some(s.id);
                                        }
                                    });
                                }
                            });
                        if let Some(id) = to_load {
                            self.load_index_scan(id);
                        }
                        if let Some(id) = to_delete {
                            if let Some(index) = &self.index {
                                let _ = index.delete_scan(id);
                                self.scans = index.list_scans(200);
                            }
                            if self.selected_scan == Some(id) {
                                self.selected_scan = None;
                            }
                        }
                    }
                });
            });

            ui.horizontal(|ui| {
                if let Some(err) = &self.index_status {
                    ui.label(
                        RichText::new(err)
                            .color(Color32::from_rgb(230, 130, 90))
                            .small(),
                    );
                } else {
                    ui.label(RichText::new(&self.status).small().weak());
                }
            });
            ui.add_space(2.0);
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("left")
            .resizable(true)
            .default_size(310.0)
            .size_range(240.0..=460.0)
            .show(ui, |ui| {
                let App {
                    result,
                    children,
                    expanded,
                    scope,
                    ..
                } = self;
                let Some(result) = result.as_ref() else {
                    ui.heading("Overview");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("No data yet.\nSelect a folder and press \"Rescan\".")
                            .weak(),
                    );
                    return;
                };

                ui.heading("Overview");
                ui.add_space(4.0);
                let metric = self.metric;
                let total = metric.pick(result.total_size, result.total_on_disk);
                ui.label(RichText::new(human_size(total)).size(30.0).strong());
                if result.total_on_disk != result.total_size {
                    ui.label(
                        RichText::new(format!(
                            "size {} · on disk {}",
                            human_size(result.total_size),
                            human_size(result.total_on_disk)
                        ))
                        .small()
                        .weak(),
                    );
                }
                ui.label(
                    RichText::new(format!(
                        "{} files · {} folders",
                        result.file_count, result.dir_count
                    ))
                    .weak(),
                );
                ui.label(
                    RichText::new(format!(
                        "Snapshot: {} · {:.1} s",
                        format_time(Some(result.scanned_at_ms)),
                        result.duration_ms as f64 / 1000.0
                    ))
                    .small()
                    .weak(),
                );
                ui.separator();

                let mut collapse = false;
                let mut clicked: Option<PathBuf> = None;
                ui.horizontal(|ui| {
                    ui.heading("Folders");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("collapse all").clicked() {
                            collapse = true;
                        }
                    });
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        clicked = tree::show(
                            ui,
                            children,
                            expanded,
                            &result.root,
                            0,
                            metric,
                            metric.pick(result.total_size, result.total_on_disk),
                        );
                    });
                if collapse {
                    expanded.clear();
                    expanded.insert(result.root.clone());
                }
                if let Some(dir) = clicked {
                    expand_to(expanded, &dir);
                    *scope = dir;
                    self.view_dirty = true;
                    self.selected = None;
                }
            });
    }

    fn details_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::right("right")
            .resizable(true)
            .default_size(330.0)
            .size_range(250.0..=520.0)
            .show(ui, |ui| {
                ui.heading("Details");
                ui.add_space(4.0);
                let Some(f) = self.selected_file().cloned() else {
                    let scope_info = self
                        .result
                        .as_ref()
                        .map(|r| {
                            format!(
                                "Current folder:\n{}\n{}",
                                self.scope.display(),
                                human_size(r.dir_agg(&self.scope).total_size)
                            )
                        })
                        .unwrap_or_default();
                    ui.label(
                        RichText::new(
                            "No file selected.\n\nClick a table row and its details will appear here.",
                        )
                        .weak(),
                    );
                    if !scope_info.is_empty() {
                        ui.add_space(12.0);
                        ui.label(RichText::new(scope_info).small().weak());
                    }
                    return;
                };

                let m = self.metric;
                let total = self
                    .result
                    .as_ref()
                    .map(|r| m.pick(r.total_size, r.total_on_disk))
                    .unwrap_or(0);
                let dir_total = self
                    .result
                    .as_ref()
                    .map(|r| m.pick_agg(&r.dir_agg(&self.scope)))
                    .unwrap_or(0);

                ui.label(RichText::new(&f.name).size(17.0).strong());
                if !f.ext.is_empty() {
                    ui.label(RichText::new(format!(".{}", f.ext)).small().weak());
                }
                ui.add_space(6.0);

                ui.label(RichText::new(human_size(f.size)).size(26.0).strong());
                ui.label(RichText::new(format!("{} bytes · size", f.size)).small().weak());
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("on disk: {}", human_size(f.on_disk)))
                        .size(15.0)
                        .strong(),
                );
                if f.size > 0 && f.on_disk == 0 {
                    ui.label(
                        RichText::new("Offloaded to the cloud - takes almost no disk space")
                            .small()
                            .color(Color32::from_rgb(120, 190, 240)),
                    );
                } else if f.on_disk < f.size {
                    ui.label(
                        RichText::new(format!(
                            "Compressed or sparse - saves {}",
                            human_size(f.size - f.on_disk)
                        ))
                        .small()
                        .weak(),
                    );
                }

                ui.add_space(8.0);
                egui::Grid::new("details")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Modified").weak());
                        ui.label(format_time(f.modified_ms));
                        ui.end_row();

                        ui.label(RichText::new("Share of root").weak());
                        ui.label(format!("{:.2} %", percent(m.pick(f.size, f.on_disk), total)));
                        ui.end_row();

                        ui.label(RichText::new("Share of folder").weak());
                        ui.label(format!("{:.2} %", percent(m.pick(f.size, f.on_disk), dir_total)));
                        ui.end_row();

                        ui.label(RichText::new("Path").weak());
                        ui.label(
                            RichText::new(f.path.display().to_string())
                                .monospace()
                                .small(),
                        )
                        .on_hover_text(f.path.display().to_string());
                        ui.end_row();
                    });

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Reveal in Explorer").clicked()
                        && !reveal_in_explorer(&f.path)
                    {
                        self.status =
                            "Failed to reveal in Explorer: file not found?".into();
                    }
                    if ui.button("Open").clicked() && !open_path(&f.path) {
                        self.status = "Failed to open the file".into();
                    }
                    if ui.button("Copy path").clicked() {
                        ui.ctx().copy_text(f.path.display().to_string());
                        self.status = "Path copied to clipboard".into();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Go to file's folder").clicked() {
                        if let Some(parent) = f.path.parent().map(|p| p.to_path_buf()) {
                            self.set_scope(parent.clone());
                            expand_to(&mut self.expanded, &parent);
                        }
                    }
                });
            });
    }

    fn central_panel(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            if self.view_dirty {
                self.request_view();
            }

            // Breadcrumbs.
            if let Some(root) = self.result.as_ref().map(|r| r.root.clone()) {
                let scope = self.scope.clone();
                breadcrumb(ui, &root, &scope, |dir| {
                    self.set_scope(dir);
                });
            }

            // Filter bar.
            ui.horizontal(|ui| {
                ui.label("Search:");
                let hint = if self.use_regex { "regex…" } else { "file name…" };
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter_text)
                        .hint_text(hint)
                        .desired_width(190.0),
                );
                if ui
                    .selectable_label(self.use_regex, "regex")
                    .on_hover_text("Filter by regular expression (matched against the file name)")
                    .clicked()
                {
                    self.use_regex = !self.use_regex;
                    self.view_dirty = true;
                }

                let min_label = MIN_SIZE_CHOICES
                    .iter()
                    .find(|(_, v)| *v == self.min_size)
                    .map(|(l, _)| *l)
                    .unwrap_or("size");
                egui::ComboBox::from_id_salt("min_size")
                    .selected_text(min_label)
                    .show_ui(ui, |ui| {
                        for (label, value) in MIN_SIZE_CHOICES {
                            if ui.selectable_label(self.min_size == value, label).clicked() {
                                self.min_size = value;
                                self.view_dirty = true;
                            }
                        }
                    });

                let ext_label = match &self.ext_filter {
                    None => "all types".to_string(),
                    Some(e) if e.is_empty() => "no extension".to_string(),
                    Some(e) => format!(".{e}"),
                };
                egui::ComboBox::from_id_salt("ext_filter")
                    .selected_text(ext_label)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(self.ext_filter.is_none(), "all types").clicked() {
                            self.ext_filter = None;
                            self.view_dirty = true;
                        }
                        if ui
                            .selectable_label(
                                self.ext_filter.as_deref() == Some(""),
                                "no extension",
                            )
                            .clicked()
                        {
                            self.ext_filter = Some(String::new());
                            self.view_dirty = true;
                        }
                        for (ext, _size, _od, count) in self.ext_stats.iter().take(40) {
                            let text = if ext.is_empty() {
                                "(no extension)".to_string()
                            } else {
                                format!(".{ext}  ·  {count}")
                            };
                            if ui
                                .selectable_label(self.ext_filter.as_deref() == Some(ext), text)
                                .clicked()
                            {
                                self.ext_filter = Some(ext.clone());
                                self.view_dirty = true;
                            }
                        }
                    });

                if ui.button("Reset").clicked() {
                    self.filter_text.clear();
                    self.use_regex = false;
                    self.min_size = 0;
                    self.ext_filter = None;
                    self.view_dirty = true;
                }
            });

            if let Some(err) = &self.regex_err {
                ui.label(
                    RichText::new(err)
                        .color(Color32::from_rgb(240, 120, 100))
                        .small(),
                );
            }

            // Tabs + list status indicator.
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Files, "Files");
                ui.selectable_value(&mut self.tab, Tab::Treemap, "Folder map");
                ui.selectable_value(&mut self.tab, Tab::Exts, "Extensions");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.view_pending {
                        ui.spinner();
                        ui.label(RichText::new("Rebuilding the list…").small().weak());
                    } else {
                        ui.label(
                            RichText::new(format!("{} files in the list", self.view.len()))
                                .small()
                                .weak(),
                        );
                    }
                });
            });
            ui.separator();

            if self.result.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Press \"Select folder…\" to start").weak());
                });
                return;
            }

            match self.tab {
                Tab::Files => files::show(ui, self),
                Tab::Treemap => self.treemap_tab(ui),
                Tab::Exts => self.exts_tab(ui),
            }
        });
    }

    fn treemap_tab(&mut self, ui: &mut Ui) {
        let App {
            result,
            children,
            expanded,
            scope,
            selected,
            tab,
            view_dirty,
            metric,
            ..
        } = self;
        let Some(result) = result.as_ref() else { return };

        // Map items: all subfolders and files of the current folder, by metric desc.
        enum Target {
            Dir(PathBuf),
            File(u32),
        }
        let mut entries: Vec<(u64, Target)> = Vec::new();
        for (p, agg) in children.get(scope).cloned().unwrap_or_default() {
            let v = metric.pick_agg(&agg);
            if v > 0 {
                entries.push((v, Target::Dir(p)));
            }
        }
        for (i, f) in result.files.iter().enumerate() {
            if f.path.parent().map(|p| p == scope).unwrap_or(false) {
                let v = metric.pick(f.size, f.on_disk);
                if v > 0 {
                    entries.push((v, Target::File(i as u32)));
                }
            }
        }
        entries.sort_by_key(|(value, _)| std::cmp::Reverse(*value));

        // Show big items by name, aggregate the tail -
        // every folder is on the map, proportional to its size.
        const MAX_ITEMS: usize = 28;
        let mut items: Vec<treemap::TmEntry> = Vec::new();
        let mut targets: Vec<Option<Target>> = Vec::new();
        let mut tail_value = 0u64;
        let mut tail_count = 0usize;
        for (value, target) in entries {
            if items.len() < MAX_ITEMS {
                let is_dir = matches!(target, Target::Dir(_));
                let label = match &target {
                    Target::Dir(p) => p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.display().to_string()),
                    Target::File(i) => result.files[*i as usize].name.clone(),
                };
                targets.push(Some(target));
                items.push(treemap::TmEntry {
                    label,
                    value,
                    tag: items.len(),
                    is_dir,
                });
            } else {
                tail_value += value;
                tail_count += 1;
            }
        }
        if tail_count > 0 {
            targets.push(None);
            items.push(treemap::TmEntry {
                label: format!("More: {tail_count}"),
                value: tail_value,
                tag: items.len(),
                is_dir: false,
            });
        }

        let height = (ui.available_height() - 30.0).max(180.0);
        if let Some(tag) = treemap::show(ui, &items, height) {
            match targets.get(tag).and_then(|t| t.as_ref()) {
                Some(Target::Dir(p)) => {
                    let dir = p.clone();
                    expand_to(expanded, &dir);
                    *scope = dir;
                    *selected = None;
                    *view_dirty = true;
                }
                Some(Target::File(i)) => {
                    *selected = Some(*i);
                    *tab = Tab::Files;
                }
                None => {}
            }
        }
    }

    fn exts_tab(&mut self, ui: &mut Ui) {
        let m = self.metric;
        let mut rows: Vec<(String, u64, u64)> = self
            .ext_stats
            .iter()
            .map(|(ext, size, on_disk, count)| (ext.clone(), m.pick(*size, *on_disk), *count))
            .collect();
        rows.sort_by_key(|(_, value, _)| std::cmp::Reverse(*value));
        if rows.is_empty() {
            ui.label(RichText::new("No data").weak());
            return;
        }
        let max = rows.first().map(|r| r.1).unwrap_or(1).max(1);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (ext, val, count) in rows.iter().take(30) {
                    let mut clicked = false;
                    ui.horizontal(|ui| {
                        let label = if ext.is_empty() {
                            "(no extension)".to_string()
                        } else {
                            format!(".{ext}")
                        };
                        ui.add_sized(
                            [110.0, 18.0],
                            egui::Label::new(RichText::new(label).monospace()),
                        );
                        let avail = (ui.available_width() - 210.0).max(40.0);
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(avail, 16.0), egui::Sense::click());
                        let frac = *val as f32 / max as f32;
                        let bar = egui::Rect::from_min_size(
                            rect.min,
                            egui::vec2(rect.width() * frac, rect.height()),
                        );
                        let hue = (ext.len() as f32 * 0.13
                            + ext.chars().next().unwrap_or('a') as u32 as f32 * 0.02)
                            % 1.0;
                        ui.painter().rect_filled(
                            bar,
                            3.0,
                            Color32::from(egui::epaint::Hsva::new(hue, 0.5, 0.65, 1.0)),
                        );
                        if resp.clicked() {
                            clicked = true;
                        }
                        ui.label(RichText::new(format!("{} · {}", human_size(*val), count)).small());
                    });
                    if clicked {
                        self.ext_filter = Some(ext.clone());
                        self.view_dirty = true;
                        self.tab = Tab::Files;
                    }
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Click a bar to filter files by extension")
                        .small()
                        .weak(),
                );
            });
    }
}

impl eframe::App for App {
    /// Non-UI work: pump background results, drive repainting.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_scan();
        self.pump_jobs();

        // Keep repainting while background work runs, to refresh progress.
        if self.scan.is_some() || self.loading.is_some() || self.view_pending {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.top_panel(ui);
        self.side_panel(ui);
        self.details_panel(ui);
        self.central_panel(ui);
    }
}

/// Short name of the scan root (the last path component).
fn root_label(root: &str) -> String {
    Path::new(root)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_string())
}

/// Expands the chain of folders up to `dir` in the tree.
pub fn expand_to(expanded: &mut HashSet<PathBuf>, dir: &Path) {
    let mut cur = dir.to_path_buf();
    loop {
        expanded.insert(cur.clone());
        match cur.parent() {
            Some(p) => cur = p.to_path_buf(),
            None => break,
        }
    }
}

/// Breadcrumbs: root -> current folder.
fn breadcrumb(ui: &mut Ui, root: &Path, scope: &Path, mut on_nav: impl FnMut(PathBuf)) {
    ui.horizontal_wrapped(|ui| {
        let root_name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        if ui
            .selectable_label(scope == root, RichText::new(root_name).strong())
            .clicked()
        {
            on_nav(root.to_path_buf());
        }
        let mut cur = root.to_path_buf();
        if let Ok(rest) = scope.strip_prefix(root) {
            for comp in rest.components() {
                cur.push(comp);
                ui.label(RichText::new("›").weak());
                let name = comp.as_os_str().to_string_lossy().into_owned();
                if ui.selectable_label(scope == cur, name).clicked() {
                    on_nav(cur.clone());
                }
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .button("Open in Explorer")
                .on_hover_text("Open the current folder in Windows Explorer")
                .clicked()
            {
                open_path(scope);
            }
        });
    });
}

/// Reveal a file/folder in Windows Explorer (selected).
/// Returns `false` on failure (e.g. the file is gone).
pub fn reveal_in_explorer(path: &Path) -> bool {
    #[cfg(windows)]
    {
        win::reveal(path)
    }
    #[cfg(not(windows))]
    {
        let dir = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .is_ok()
    }
}

/// Open a file/folder with the default app. Returns `false` on failure.
pub fn open_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        win::open(path)
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .is_ok()
    }
}

/// Win32 Explorer integration (more reliable than shelling out to `explorer`).
#[cfg(windows)]
mod win {
    use std::ffi::{c_void, OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::Path;

    #[link(name = "shell32")]
    extern "system" {
        fn ILCreateFromPathW(path: *const u16) -> *mut c_void;
        fn ILFree(pidl: *mut c_void);
        fn SHOpenFolderAndSelectItems(
            pidl_folder: *mut c_void,
            cidl: u32,
            apidl: *const *const c_void,
            flags: u32,
        ) -> i32;
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> *mut c_void;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Opens Explorer and selects the file/folder.
    pub fn reveal(path: &Path) -> bool {
        unsafe {
            // Shell functions need COM initialized; repeated calls are safe.
            let hr = CoInitializeEx(std::ptr::null_mut(), 0x2); // COINIT_APARTMENTTHREADED
            let need_uninit = hr >= 0;
            let mut ok = false;
            let w = wide(path.as_os_str());
            let pidl = ILCreateFromPathW(w.as_ptr());
            if !pidl.is_null() {
                // cidl = 0: select the item itself, described by pidl.
                ok = SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0) >= 0;
                ILFree(pidl);
            }
            if need_uninit {
                CoUninitialize();
            }
            if ok {
                return true;
            }
        }
        // Fallback with correct quoting: explorer /select,"path".
        let mut arg = OsString::from("/select,\"");
        arg.push(path.as_os_str());
        arg.push("\"");
        std::process::Command::new("explorer")
            .raw_arg(arg)
            .spawn()
            .is_ok()
    }

    /// Opens a file/folder with the default app (ShellExecuteW).
    pub fn open(path: &Path) -> bool {
        let file = wide(path.as_os_str());
        let verb = wide(OsStr::new("open"));
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            )
        };
        (r as isize) > 32
    }
}
