//! Treemap visualization: what takes space in the current folder.

use eframe::egui::{self, pos2, Color32, FontId, Rect, Sense, Ui};

/// A map item: a subfolder or a file.
pub struct TmEntry {
    pub label: String,
    pub value: u64,
    /// Identifier returned on click (assigned by the caller).
    pub tag: usize,
    pub is_dir: bool,
}

/// Renders the treemap; returns the `tag` of the clicked item.
pub fn show(ui: &mut Ui, entries: &[TmEntry], height: f32) -> Option<usize> {
    let (response, painter) =
        ui.allocate_painter(egui::vec2(ui.available_width(), height), Sense::click());
    let rect = response.rect.shrink(2.0);
    if rect.width() < 8.0 || rect.height() < 8.0 || entries.is_empty() {
        return None;
    }

    let total: u64 = entries.iter().map(|e| e.value).sum();
    if total == 0 {
        return None;
    }

    let mut out: Vec<(Rect, usize)> = Vec::with_capacity(entries.len());
    layout(entries, rect, &mut out);

    let hover_pos = response.hover_pos();
    let mut hovered: Option<usize> = None;
    let mut clicked: Option<usize> = None;

    for (r, tag) in &out {
        let e = &entries[*tag];
        let is_hover = hover_pos.map(|p| r.contains(p)).unwrap_or(false);
        if is_hover {
            hovered = Some(*tag);
        }
        if is_hover && response.clicked() {
            clicked = Some(e.tag);
        }

        let h = if e.is_dir {
            (*tag as f32 * 0.17 + 0.02) % 1.0
        } else {
            (*tag as f32 * 0.11 + 0.55) % 1.0
        };
        let sat = if e.is_dir { 0.52 } else { 0.22 };
        let val = if is_hover { 0.82 } else if e.is_dir { 0.62 } else { 0.42 };
        let color = Color32::from(egui::epaint::Hsva::new(h, sat, val, 1.0));

        painter.rect_filled(*r, 6.0, color);
        if is_hover {
            painter.rect_stroke(
                *r,
                6.0,
                egui::Stroke::new(1.5_f32, Color32::from_white_alpha(120)),
                egui::StrokeKind::Outside,
            );
        }

        // Labels, if the item is big enough.
        if r.width() > 52.0 && r.height() > 26.0 {
            let text_color = Color32::from_gray(20);
            let mut label = e.label.clone();
            let max_chars = ((r.width() - 12.0) / 6.2) as usize;
            if label.chars().count() > max_chars && max_chars > 2 {
                let cut: String = label.chars().take(max_chars.saturating_sub(1)).collect();
                label = format!("{cut}…");
            }
            painter.text(
                r.min + egui::vec2(6.0, 4.0),
                egui::Align2::LEFT_TOP,
                label,
                FontId::proportional(12.5),
                text_color,
            );
            if r.height() > 42.0 {
                painter.text(
                    r.min + egui::vec2(6.0, 20.0),
                    egui::Align2::LEFT_TOP,
                    crate::model::human_size(e.value),
                    FontId::proportional(11.5),
                    Color32::from_black_alpha(170),
                );
            }
        }
    }

    // Hint below the map.
    if let Some(tag) = hovered {
        let e = &entries[tag];
        ui.label(
            egui::RichText::new(format!(
                "{} — {} ({:.1}%)",
                e.label,
                crate::model::human_size(e.value),
                e.value as f64 * 100.0 / total as f64
            ))
            .weak(),
        );
    } else {
        ui.label(egui::RichText::new("Click to open a subfolder / select a file").weak());
    }

    clicked
}

/// Binary treemap: recursively split the list near the half of the value sum
/// and the rectangle along its longer side. Output: (rectangle, index).
fn layout(entries: &[TmEntry], rect: Rect, out: &mut Vec<(Rect, usize)>) {
    if entries.is_empty() || rect.area() <= 1.0 {
        return;
    }
    if entries.len() == 1 {
        out.push((rect, entries[0].tag));
        return;
    }
    let total: u64 = entries.iter().map(|e| e.value).sum();
    if total == 0 {
        return;
    }

    // Split the list so that the first part is close to total/2.
    let half = total as f64 / 2.0;
    let mut acc = 0u64;
    let mut k = 0usize;
    while k < entries.len() - 1 && (acc + entries[k].value) as f64 <= half {
        acc += entries[k].value;
        k += 1;
    }
    if k == 0 {
        // If the first item exceeds half the sum, give it its share,
        // otherwise frac would be 0 and its rectangle would vanish.
        k = 1;
        acc = entries[0].value;
    }
    let frac = acc as f64 / total as f64;

    // The two halves with a gap between them.
    let gap = 1.5;
    let (a, b) = if rect.width() >= rect.height() {
        let split_x = rect.min.x + rect.width() * frac as f32;
        (
            Rect::from_min_max(rect.min, pos2(split_x - gap, rect.max.y)),
            Rect::from_min_max(pos2(split_x + gap, rect.min.y), rect.max),
        )
    } else {
        let split_y = rect.min.y + rect.height() * frac as f32;
        (
            Rect::from_min_max(rect.min, pos2(rect.max.x, split_y - gap)),
            Rect::from_min_max(pos2(rect.min.x, split_y + gap), rect.max),
        )
    };
    layout(&entries[..k], a, out);
    layout(&entries[k..], b, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(i: usize, value: u64) -> TmEntry {
        TmEntry {
            label: format!("e{i}"),
            value,
            tag: i,
            is_dir: true,
        }
    }

    #[test]
    fn every_item_gets_a_rect_and_biggest_is_proportional() {
        // The first item exceeds half the sum - historically broke the layout.
        let values = [90u64, 5, 3, 2];
        let entries: Vec<TmEntry> = values
            .iter()
            .enumerate()
            .map(|(i, v)| entry(i, *v))
            .collect();
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 600.0));
        let mut out = Vec::new();
        layout(&entries, rect, &mut out);

        // Every item is on the map.
        assert_eq!(out.len(), values.len());
        for (r, tag) in &out {
            assert!(r.area() > 0.0, "item {tag} got a zero rectangle");
        }

        // The biggest item takes a proportional share of the area.
        let total: u64 = values.iter().sum();
        let (big_rect, big_tag) = out
            .iter()
            .max_by(|a, b| a.0.area().total_cmp(&b.0.area()))
            .unwrap();
        assert_eq!(*big_tag, 0);
        let expected = values[0] as f32 / total as f32 * rect.area();
        assert!(
            (big_rect.area() - expected).abs() < rect.area() * 0.03,
            "area {} instead of {expected}",
            big_rect.area()
        );
    }

    #[test]
    fn two_items_split_area_in_half() {
        let entries = vec![entry(0, 50), entry(1, 50)];
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 400.0));
        let mut out = Vec::new();
        layout(&entries, rect, &mut out);
        assert_eq!(out.len(), 2);
        for (r, _) in &out {
            let expected = rect.area() / 2.0;
            assert!((r.area() - expected).abs() < rect.area() * 0.03);
        }
    }
}
