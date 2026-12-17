//! Таблица файлов: сортировка, выбор, действия.

use std::path::PathBuf;

use eframe::egui::{self, Color32, RichText, Sense};
use egui_extras::{Column, TableBuilder};

use super::{open_path, reveal_in_explorer, App, SortKey};
use crate::model::{format_time, human_size, percent};

/// Действия, накопленные при отрисовке таблицы (применяются после).
#[derive(Default)]
struct Actions {
    sort: Option<SortKey>,
    open: Option<PathBuf>,
    reveal: Option<PathBuf>,
    copy: Option<PathBuf>,
    select: Option<u32>,
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    let mut actions = Actions::default();
    {
        let App {
            result,
            view,
            selected,
            sort,
            sort_desc,
            ..
        } = app;
        let Some(result) = result.as_ref() else {
            return;
        };
        let files = &result.files;
        let total = result.total_size;

        let mut header_click: Option<SortKey> = None;
        let sel_color = Color32::from_rgba_unmultiplied(45, 90, 140, 90);

        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(170.0)) // Имя
            .column(Column::exact(96.0)) // Размер
            .column(Column::exact(96.0)) // На диске
            .column(Column::exact(58.0)) // %
            .column(Column::exact(88.0)) // Тип
            .column(Column::exact(116.0)) // Изменён
            .column(Column::remainder().at_least(130.0)) // Папка
            .header(24.0, |mut header| {
                header.col(|ui| {
                    if sort_label(ui, "Имя", SortKey::Name, *sort, *sort_desc).clicked() {
                        header_click = Some(SortKey::Name);
                    }
                });
                header.col(|ui| {
                    if sort_label(ui, "Размер", SortKey::Size, *sort, *sort_desc).clicked() {
                        header_click = Some(SortKey::Size);
                    }
                });
                header.col(|ui| {
                    if sort_label(ui, "На диске", SortKey::OnDisk, *sort, *sort_desc)
                        .on_hover_text("Сколько файл реально занимает на диске")
                        .clicked()
                    {
                        header_click = Some(SortKey::OnDisk);
                    }
                });
                header.col(|ui| {
                    ui.label(RichText::new("%").strong());
                });
                header.col(|ui| {
                    if sort_label(ui, "Тип", SortKey::Ext, *sort, *sort_desc).clicked() {
                        header_click = Some(SortKey::Ext);
                    }
                });
                header.col(|ui| {
                    if sort_label(ui, "Изменён", SortKey::Modified, *sort, *sort_desc).clicked() {
                        header_click = Some(SortKey::Modified);
                    }
                });
                header.col(|ui| {
                    ui.label(RichText::new("Папка").strong());
                });
            })
            .body(|body| {
                body.rows(20.0, view.len(), |mut row| {
                    let fi = view[row.index()] as usize;
                    let f = &files[fi];
                    let is_sel = *selected == Some(fi as u32);
                    let parent = f
                        .path
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();

                    // Имя + контекстное меню.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        let name_text = if f.size > 0 && f.on_disk == 0 {
                            format!("☁ {}", f.name)
                        } else {
                            f.name.clone()
                        };
                        let name = truncate(&name_text, ui.available_width(), 12.5);
                        let resp = ui.add(
                            egui::Label::new(RichText::new(name).size(12.5)).sense(Sense::click()),
                        );
                        let resp = match disk_note(f) {
                            Some(note) => resp.on_hover_text(note),
                            None => resp,
                        };
                        if resp.clicked() {
                            actions.select = Some(fi as u32);
                        }
                        if resp.double_clicked() {
                            actions.open = Some(f.path.clone());
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Показать в проводнике").clicked() {
                                actions.reveal = Some(f.path.clone());
                                ui.close_menu();
                            }
                            if ui.button("Открыть").clicked() {
                                actions.open = Some(f.path.clone());
                                ui.close_menu();
                            }
                            if ui.button("Копировать путь").clicked() {
                                actions.copy = Some(f.path.clone());
                                ui.close_menu();
                            }
                        });
                    });

                    // Размер.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(human_size(f.size)).monospace(),
                                    )
                                    .sense(Sense::click()),
                                )
                                .clicked()
                            {
                                actions.select = Some(fi as u32);
                            }
                        });
                    });

                    // На диске.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let color = if f.size > 0 && f.on_disk == 0 {
                                Color32::from_rgb(120, 190, 240)
                            } else if f.on_disk < f.size {
                                Color32::from_rgb(150, 215, 150)
                            } else {
                                ui.visuals().text_color()
                            };
                            let cell = ui.add(
                                egui::Label::new(
                                    RichText::new(human_size(f.on_disk))
                                        .monospace()
                                        .color(color),
                                )
                                .sense(Sense::click()),
                            );
                            let cell = match disk_note(f) {
                                Some(note) => cell.on_hover_text(note),
                                None => cell,
                            };
                            if cell.clicked() {
                                actions.select = Some(fi as u32);
                            }
                        });
                    });

                    // % от корня.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        ui.label(
                            RichText::new(format!("{:.1}", percent(f.size, total)))
                                .monospace()
                                .weak()
                                .small(),
                        );
                    });

                    // Тип.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        let t = if f.ext.is_empty() {
                            "—".to_string()
                        } else {
                            format!(".{}", f.ext)
                        };
                        ui.label(RichText::new(t).monospace().weak().small());
                    });

                    // Изменён.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        ui.label(
                            RichText::new(format_time(f.modified_ms))
                                .monospace()
                                .weak()
                                .small(),
                        );
                    });

                    // Папка.
                    row.col(|ui| {
                        paint_sel(ui, is_sel, sel_color);
                        let p = truncate(&parent, ui.available_width(), 11.5);
                        if ui
                            .add(egui::Label::new(RichText::new(p).small().weak()).sense(Sense::click()))
                            .on_hover_text(&parent)
                            .clicked()
                        {
                            actions.select = Some(fi as u32);
                        }
                    });
                });
            });

        if let Some(k) = header_click {
            actions.sort = Some(k);
        }
    }

    if let Some(k) = actions.sort {
        app.set_sort(k);
    }
    if let Some(idx) = actions.select {
        app.selected = Some(idx);
    }
    if let Some(p) = actions.copy {
        ui.ctx().copy_text(p.display().to_string());
        app.status = "Путь скопирован в буфер обмена".into();
    }
    if let Some(p) = actions.reveal {
        if !reveal_in_explorer(&p) {
            app.status = "Не удалось показать в проводнике: файл не найден?".into();
        }
    }
    if let Some(p) = actions.open {
        if !open_path(&p) {
            app.status = "Не удалось открыть файл".into();
        }
    }
}

fn paint_sel(ui: &mut egui::Ui, is_sel: bool, color: Color32) {
    if is_sel {
        ui.painter().rect_filled(ui.max_rect(), 0.0, color);
    }
}

/// Пояснение про размер на диске (для подсказки).
fn disk_note(f: &crate::model::FileEntry) -> Option<&'static str> {
    if f.size > 0 && f.on_disk == 0 {
        Some("Выгружен в облако — почти не занимает места на диске")
    } else if f.on_disk < f.size {
        Some("Занимает на диске меньше: сжат или разреженный")
    } else {
        None
    }
}

/// Подпись заголовка с маркером сортировки.
fn sort_label(
    ui: &mut egui::Ui,
    text: &str,
    key: SortKey,
    cur: SortKey,
    desc: bool,
) -> egui::Response {
    let t = if cur == key {
        format!("{text} {}", if desc { "▼" } else { "▲" })
    } else {
        text.to_string()
    };
    ui.add(
        egui::Label::new(RichText::new(t).strong())
            .sense(Sense::click())
            .selectable(false),
    )
}

/// Обрезает строку по числу символов, примерно влезающему в `width`.
fn truncate(s: &str, width: f32, font_size: f32) -> String {
    let max_chars = ((width - 10.0) / (font_size * 0.52)).max(3.0) as usize;
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{cut}…")
}
