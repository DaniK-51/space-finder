//! Дерево папок с полосками объёма.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{self, pos2, Color32, FontId, Rect, Sense, Ui};

use crate::model::{human_size, percent, DirAgg, Metric};

pub use crate::model::Children;

/// Рисует дерево подпапок `dir`. Возвращает папку, выбранную кликом.
pub fn show(
    ui: &mut Ui,
    children: &Children,
    expanded: &mut HashSet<PathBuf>,
    dir: &Path,
    depth: usize,
    metric: Metric,
    root_total: u64,
) -> Option<PathBuf> {
    let mut clicked = None;
    let mut subdirs = children.get(dir).cloned().unwrap_or_default();
    subdirs.sort_by(|a, b| metric.pick_agg(&b.1).cmp(&metric.pick_agg(&a.1)));
    for (child, agg) in &subdirs {
        if let Some(c) = row(ui, children, expanded, child, *agg, depth, metric, root_total) {
            clicked = Some(c);
        }
    }
    clicked
}

#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut Ui,
    children: &Children,
    expanded: &mut HashSet<PathBuf>,
    child: &Path,
    agg: DirAgg,
    depth: usize,
    metric: Metric,
    root_total: u64,
) -> Option<PathBuf> {
    let height = 21.0;
    let indent = (depth as f32) * 13.0;

    let (full_rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(60.0), height),
        Sense::click(),
    );
    let rect = Rect::from_min_max(
        pos2(full_rect.min.x + indent, full_rect.min.y),
        full_rect.max,
    );
    let painter = ui.painter();

    // Полоса объёма на фоне строки.
    let val = metric.pick_agg(&agg);
    let frac = if root_total == 0 {
        0.0
    } else {
        (val as f32 / root_total as f32).clamp(0.0, 1.0)
    };
    let bar = Rect::from_min_max(rect.min, pos2(rect.min.x + rect.width() * frac, rect.max.y));
    painter.rect_filled(bar, 3.0, Color32::from_rgba_unmultiplied(70, 130, 180, 36));
    if resp.hovered() {
        painter.rect_filled(rect, 3.0, Color32::from_white_alpha(12));
    }

    let is_expanded = expanded.contains(child);
    let has_children = children.get(child).map(|c| !c.is_empty()).unwrap_or(false);

    // Стрелка.
    let arrow_rect = Rect::from_min_size(rect.min, egui::vec2(16.0, height));
    let arrow = if has_children {
        if is_expanded {
            "▾"
        } else {
            "▸"
        }
    } else {
        "·"
    };
    painter.text(
        arrow_rect.center(),
        egui::Align2::CENTER_CENTER,
        arrow,
        FontId::proportional(11.0),
        Color32::from_gray(150),
    );

    // Имя папки (обрезаем, если не влезает).
    let name = child
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| child.display().to_string());
    let size_text = format!(
        "{} · {:.1}%",
        human_size(val),
        percent(val, root_total)
    );
    let text_x = rect.min.x + 20.0;
    let max_chars = (((rect.max.x - 120.0) - text_x) / 6.3).max(3.0) as usize;
    let mut label = name;
    if label.chars().count() > max_chars {
        let cut: String = label.chars().take(max_chars.saturating_sub(1)).collect();
        label = format!("{cut}…");
    }
    painter.text(
        pos2(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        Color32::from_gray(215),
    );

    // Размер справа.
    painter.text(
        pos2(rect.max.x - 6.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        size_text,
        FontId::proportional(11.5),
        Color32::from_gray(150),
    );

    if resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            if arrow_rect.contains(p) && has_children {
                if is_expanded {
                    expanded.remove(child);
                } else {
                    expanded.insert(child.to_path_buf());
                }
                return None;
            }
        }
        return Some(child.to_path_buf());
    }

    // Рекурсия: только развёрнутые узлы.
    if is_expanded {
        if let Some(c) = show(ui, children, expanded, child, depth + 1, metric, root_total) {
            return Some(c);
        }
    }
    None
}
