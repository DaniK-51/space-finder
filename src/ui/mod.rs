//! Основное окно приложения: обзор, дерево папок, файлы, визуализация.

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
    ("любой размер", 0),
    ("≥ 1 КБ", 1024),
    ("≥ 10 КБ", 10 * 1024),
    ("≥ 1 МБ", 1024 * 1024),
    ("≥ 10 МБ", 10 * 1024 * 1024),
    ("≥ 100 МБ", 100 * 1024 * 1024),
    ("≥ 1 ГБ", 1024 * 1024 * 1024),
];

pub struct App {
    pub index: Option<Index>,
    pub scans: Vec<ScanInfo>,
    pub selected_scan: Option<i64>,
    index_status: Option<String>,

    scan: Option<ScanHandle>,
    progress: (u64, u64),
    /// Фаза сохранения в индекс: всего строк.
    save_phase: Option<u64>,
    pub status: String,

    /// Фоновые задачи: загрузка снимков и построение списка файлов.
    jobs: Jobs,
    /// Идёт загрузка снимка из индекса: ожидаемое число строк.
    loading: Option<u64>,
    /// Номер последнего запроса списка (защита от устаревших ответов).
    view_seq: u64,
    /// Список файлов пересчитывается в фоне.
    view_pending: bool,

    pub result: Option<Arc<ScanResult>>,
    /// Индекс «папка → подпапки» для дерева и карты.
    pub children: tree::Children,
    /// Статистика по расширениям: (расширение, размер, на диске, количество).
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
    /// Какой размер показывать: логический или реально на диске.
    pub metric: Metric,
    /// Отфильтрованные и отсортированные индексы в `result.files`.
    pub view: Vec<u32>,
    pub view_dirty: bool,

    pub selected: Option<u32>,
    tab: Tab,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        // Шрифты: базовый набор egui не содержит многих символов
        // (▸▾▲▼☁ и др.) — добавляем Noto Sans Symbols 2 (OFL) как fallback.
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
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        cc.egui_ctx.set_style(style);

        let mut app = App {
            index: None,
            scans: Vec::new(),
            selected_scan: None,
            index_status: None,
            scan: None,
            progress: (0, 0),
            save_phase: None,
            status: "Выберите папку для сканирования".into(),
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

        // Открываем индекс; последний снимок загружается в фоне.
        match Index::open_default() {
            Ok(index) => {
                app.scans = index.list_scans(200);
                if let Some(first) = app.scans.first().cloned() {
                    app.status = format!(
                        "Загрузка снимка от {}…",
                        format_time(Some(first.scanned_at_ms))
                    );
                    app.selected_scan = Some(first.id);
                    app.loading = Some(first.file_count);
                    let _ = app.jobs.tx.send(Job::LoadScan { id: first.id });
                }
                app.index = Some(index);
            }
            Err(e) => app.index_status = Some(format!("Индекс недоступен: {e}")),
        }

        app
    }

    // ----------------------------------------------------------------- скан

    fn pick_root(&mut self) {
        if let Some(dir) = rfd::FileDialog::new()
            .set_title("Выберите папку для сканирования")
            .pick_folder()
        {
            self.begin_scan(dir);
        }
    }

    fn begin_scan(&mut self, root: PathBuf) {
        if let Some(scan) = &self.scan {
            scan.cancel();
        }
        self.status = format!("Сканирование {}…", root.display());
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
                        "Готово: {} файлов, {} за {:.1} с",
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
                            self.status = format!("{status} · сохранено в индекс");
                        }
                        (None, Some(e)) => self.index_status = Some(e),
                        _ => {}
                    }
                    self.apply_prepared(*prepared);
                }
                ScanMsg::Cancelled => {
                    self.scan = None;
                    self.save_phase = None;
                    self.status = "Сканирование отменено".into();
                }
                _ => {}
            }
        }
    }

    /// События фонового пула задач.
    fn pump_jobs(&mut self) {
        while let Ok(ev) = self.jobs.rx.try_recv() {
            match ev {
                JobEvent::Loaded(prepared) => {
                    self.loading = None;
                    self.status = format!(
                        "Снимок из индекса от {} ({})",
                        format_time(Some(prepared.result.scanned_at_ms)),
                        prepared.result.root.display()
                    );
                    self.apply_prepared(*prepared);
                }
                JobEvent::LoadFailed(e) => {
                    self.loading = None;
                    self.status = format!("Ошибка загрузки снимка: {e}");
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

    /// Принимает готовые данные (все вычисления уже сделаны в фоне).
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

    // -------------------------------------------------------------- фильтры

    /// Просит фоновый поток пересчитать список: фильтр + сортировка.
    pub fn request_view(&mut self) {
        self.view_dirty = false;

        // Regex проверяем сразу — мгновенная обратная связь об ошибках.
        self.regex_err = None;
        if self.use_regex && !self.filter_text.is_empty() {
            if let Err(e) = regex::Regex::new(&self.filter_text) {
                self.regex_err = Some(format!("Ошибка regex: {e}"));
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
        // Сразу отмечаем выбранный снимок — меню обновляется без задержки.
        self.selected_scan = Some(id);
        self.status = "Загрузка снимка из индекса…".into();
        self.loading = Some(expected);
        let _ = self.jobs.tx.send(Job::LoadScan { id });
    }

    // ---------------------------------------------------------------- панели

    fn top_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Выбрать папку…").clicked() {
                    self.pick_root();
                }
                let scanning = self.scan.is_some();
                if ui
                    .add_enabled(!scanning, egui::Button::new("Пересканировать"))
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
                    if ui.button("Отмена").clicked() {
                        self.scan.as_ref().unwrap().cancel();
                    }
                    if let Some(total) = self.save_phase {
                        // Фаза сохранения снимка в индекс.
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
                                .text(format!("Сохранение в индекс: {saved} / {total}")),
                        );
                    } else {
                        ui.add(
                            egui::ProgressBar::new(0.0)
                                .animate(true)
                                .desired_width(260.0)
                                .text(format!(
                                    "Сканирование: {} файлов · {}",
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
                            .text(format!("Загрузка снимка: {done} / {total}")),
                    );
                }

                ui.separator();
                ui.label("Метрика:");
                if ui
                    .selectable_value(&mut self.metric, Metric::Logical, "размер")
                    .on_hover_text("Сколько файл весит (логический размер)")
                    .clicked()
                {
                    self.view_dirty = true;
                }
                if ui
                    .selectable_value(&mut self.metric, Metric::OnDisk, "на диске")
                    .on_hover_text(
                        "Сколько файл реально занимает на диске: сжатие, sparse, выгрузка в облако",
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
                            .unwrap_or_else(|| "Снимки индекса".into());
                        let mut to_load: Option<i64> = None;
                        let mut to_delete: Option<i64> = None;
                        egui::ComboBox::from_id_salt("scans")
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                for s in &scans {
                                    let text = format!(
                                        "{} · {} · {} · {} файлов",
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
                                            .on_hover_text("Удалить снимок из индекса")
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

    fn side_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("left")
            .resizable(true)
            .default_width(310.0)
            .width_range(240.0..=460.0)
            .show(ctx, |ui| {
                let App {
                    result,
                    children,
                    expanded,
                    scope,
                    ..
                } = self;
                let Some(result) = result.as_ref() else {
                    ui.heading("Обзор");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Нет данных.\nВыберите папку и нажмите «Пересканировать».")
                            .weak(),
                    );
                    return;
                };

                ui.heading("Обзор");
                ui.add_space(4.0);
                let metric = self.metric;
                let total = metric.pick(result.total_size, result.total_on_disk);
                ui.label(RichText::new(human_size(total)).size(30.0).strong());
                if result.total_on_disk != result.total_size {
                    ui.label(
                        RichText::new(format!(
                            "размер {} · на диске {}",
                            human_size(result.total_size),
                            human_size(result.total_on_disk)
                        ))
                        .small()
                        .weak(),
                    );
                }
                ui.label(
                    RichText::new(format!(
                        "{} файлов · {} папок",
                        result.file_count, result.dir_count
                    ))
                    .weak(),
                );
                ui.label(
                    RichText::new(format!(
                        "Снимок: {} · {:.1} с",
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
                    ui.heading("Папки");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("свернуть всё").clicked() {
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

    fn details_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("right")
            .resizable(true)
            .default_width(330.0)
            .width_range(250.0..=520.0)
            .show(ctx, |ui| {
                ui.heading("Детали");
                ui.add_space(4.0);
                let Some(f) = self.selected_file().cloned() else {
                    let scope_info = self
                        .result
                        .as_ref()
                        .map(|r| {
                            format!(
                                "Текущая папка:\n{}\n{}",
                                self.scope.display(),
                                human_size(r.dir_agg(&self.scope).total_size)
                            )
                        })
                        .unwrap_or_default();
                    ui.label(
                        RichText::new(
                            "Файл не выбран.\n\nКликните по строке в таблице — здесь появятся детали.",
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
                ui.label(RichText::new(format!("{} байт · размер", f.size)).small().weak());
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("на диске: {}", human_size(f.on_disk)))
                        .size(15.0)
                        .strong(),
                );
                if f.size > 0 && f.on_disk == 0 {
                    ui.label(
                        RichText::new("Выгружен в облако — почти не занимает места на диске")
                            .small()
                            .color(Color32::from_rgb(120, 190, 240)),
                    );
                } else if f.on_disk < f.size {
                    ui.label(
                        RichText::new(format!(
                            "Сжат или разреженный — экономия {}",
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
                        ui.label(RichText::new("Изменён").weak());
                        ui.label(format_time(f.modified_ms));
                        ui.end_row();

                        ui.label(RichText::new("Доля от корня").weak());
                        ui.label(format!("{:.2} %", percent(m.pick(f.size, f.on_disk), total)));
                        ui.end_row();

                        ui.label(RichText::new("Доля от папки").weak());
                        ui.label(format!("{:.2} %", percent(m.pick(f.size, f.on_disk), dir_total)));
                        ui.end_row();

                        ui.label(RichText::new("Путь").weak());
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
                    if ui.button("Показать в проводнике").clicked() {
                        if !reveal_in_explorer(&f.path) {
                            self.status =
                                "Не удалось показать в проводнике: файл не найден?".into();
                        }
                    }
                    if ui.button("Открыть").clicked() {
                        if !open_path(&f.path) {
                            self.status = "Не удалось открыть файл".into();
                        }
                    }
                    if ui.button("Копировать путь").clicked() {
                        ui.ctx().copy_text(f.path.display().to_string());
                        self.status = "Путь скопирован в буфер обмена".into();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("В папку файла").clicked() {
                        if let Some(parent) = f.path.parent().map(|p| p.to_path_buf()) {
                            self.set_scope(parent.clone());
                            expand_to(&mut self.expanded, &parent);
                        }
                    }
                });
            });
    }

    fn central_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.view_dirty {
                self.request_view();
            }

            // Хлебные крошки.
            if let Some(root) = self.result.as_ref().map(|r| r.root.clone()) {
                let scope = self.scope.clone();
                breadcrumb(ui, &root, &scope, |dir| {
                    self.set_scope(dir);
                });
            }

            // Панель фильтров.
            ui.horizontal(|ui| {
                ui.label("Поиск:");
                let hint = if self.use_regex { "regex…" } else { "имя файла…" };
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter_text)
                        .hint_text(hint)
                        .desired_width(190.0),
                );
                if ui
                    .selectable_label(self.use_regex, "regex")
                    .on_hover_text("Фильтр по регулярному выражению (по имени файла)")
                    .clicked()
                {
                    self.use_regex = !self.use_regex;
                    self.view_dirty = true;
                }

                let min_label = MIN_SIZE_CHOICES
                    .iter()
                    .find(|(_, v)| *v == self.min_size)
                    .map(|(l, _)| *l)
                    .unwrap_or("размер");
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
                    None => "все типы".to_string(),
                    Some(e) if e.is_empty() => "без расширения".to_string(),
                    Some(e) => format!(".{e}"),
                };
                egui::ComboBox::from_id_salt("ext_filter")
                    .selected_text(ext_label)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(self.ext_filter.is_none(), "все типы").clicked() {
                            self.ext_filter = None;
                            self.view_dirty = true;
                        }
                        if ui
                            .selectable_label(
                                self.ext_filter.as_deref() == Some(""),
                                "без расширения",
                            )
                            .clicked()
                        {
                            self.ext_filter = Some(String::new());
                            self.view_dirty = true;
                        }
                        for (ext, _size, _od, count) in self.ext_stats.iter().take(40) {
                            let text = if ext.is_empty() {
                                "(без расширения)".to_string()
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

                if ui.button("Сброс").clicked() {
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

            // Вкладки + индикатор состояния списка.
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Files, "Файлы");
                ui.selectable_value(&mut self.tab, Tab::Treemap, "Карта папок");
                ui.selectable_value(&mut self.tab, Tab::Exts, "Расширения");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.view_pending {
                        ui.spinner();
                        ui.label(RichText::new("Пересчёт списка…").small().weak());
                    } else {
                        ui.label(
                            RichText::new(format!("{} файлов в списке", self.view.len()))
                                .small()
                                .weak(),
                        );
                    }
                });
            });
            ui.separator();

            if self.result.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Нажмите «Выбрать папку…» для начала").weak());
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

        // Элементы карты: все подпапки и файлы текущей папки, по убыванию метрики.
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
        entries.sort_by(|a, b| b.0.cmp(&a.0));

        // Крупные объекты показываем поимённо, хвост агрегируем —
        // все папки представлены на карте пропорционально размеру.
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
                label: format!("Ещё: {tail_count} шт."),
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
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        if rows.is_empty() {
            ui.label(RichText::new("Нет данных").weak());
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
                            "(без расширения)".to_string()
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
                    RichText::new("Клик по полосе — фильтровать файлы по расширению")
                        .small()
                        .weak(),
                );
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_scan();
        self.pump_jobs();
        self.top_panel(ctx);
        self.side_panel(ctx);
        self.details_panel(ctx);
        self.central_panel(ctx);

        // Пока идёт фоновая работа — перерисовываемся, чтобы обновлять прогресс.
        if self.scan.is_some() || self.loading.is_some() || self.view_pending {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

/// Короткое имя корня сканирования (последняя компонента пути).
fn root_label(root: &str) -> String {
    Path::new(root)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_string())
}

/// Разворачивает цепочку папок до `dir` в дереве.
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

/// Хлебные крошки: корень → текущая папка.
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
                .button("В проводнике")
                .on_hover_text("Открыть текущую папку в проводнике Windows")
                .clicked()
            {
                open_path(scope);
            }
        });
    });
}

/// Показать файл/папку в проводнике Windows (выделенным).
/// `false` — не удалось (например, файл удалён).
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

/// Открыть файл/папку стандартным приложением. `false` — не удалось.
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

/// Win32-интеграция с проводником (надёжнее, чем вызов `explorer` с аргументами).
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

    /// Открывает проводник и выделяет файл/папку.
    pub fn reveal(path: &Path) -> bool {
        unsafe {
            // Shell-функции требуют инициализации COM; повторный вызов безопасен.
            let hr = CoInitializeEx(std::ptr::null_mut(), 0x2); // COINIT_APARTMENTTHREADED
            let need_uninit = hr >= 0;
            let mut ok = false;
            let w = wide(path.as_os_str());
            let pidl = ILCreateFromPathW(w.as_ptr());
            if !pidl.is_null() {
                // cidl = 0: выделить сам элемент, указанный в pidl.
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
        // Запасной вариант с корректным форматом кавычек: explorer /select,"путь".
        let mut arg = OsString::from("/select,\"");
        arg.push(path.as_os_str());
        arg.push("\"");
        std::process::Command::new("explorer")
            .raw_arg(arg)
            .spawn()
            .is_ok()
    }

    /// Открывает файл/папку стандартным приложением (ShellExecuteW).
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
