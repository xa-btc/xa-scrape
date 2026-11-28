use super::*;

const SIZES: [(u16, &str); 4] = [
    (96, "Small"),
    (170, "Medium"),
    (256, "Large"),
    (384, "Extra large"),
];
const SIZE_FILE: &str = "monitor-data/media-thumbnail-size.json";
pub(super) fn saved_size(root: &std::path::Path) -> u16 {
    let saved = settings::read(&root.join(SIZE_FILE))
        .ok()
        .and_then(|v| v.as_u64());
    SIZES
        .iter()
        .find(|(size, _)| Some(u64::from(*size)) == saved)
        .map_or(170, |(size, _)| *size)
}

fn grid(available: f32, target: u16, gap: f32) -> (usize, f32) {
    let size = f32::from(target).min(available);
    let columns = ((available + gap) / (size + gap)).floor().max(1.) as usize;
    (columns, size)
}

// Keep tile references in archive order. Multiple attachments can point to one card.
impl App {
    pub(super) fn gallery(&mut self, ui: &mut egui::Ui) {
        if let Some(id) = self.gallery_post.as_deref() {
            let index = self.data.posts.iter().position(|p| p["id"] == id);
            if ui.button("Back to media").clicked() || index.is_none() {
                self.gallery_post = None;
            } else if let Some(i) = index {
                self.post_detail(ui, i, false);
                return;
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.heading("Media");
            ui.weak(format!("{} attachments", self.gallery_items.len()));
            ui.separator();
            ui.label("Thumbnail size");
            for (size, label) in SIZES {
                if ui
                    .selectable_value(&mut self.gallery_size, size, label)
                    .changed()
                {
                    if let Err(err) =
                        settings::atomic(&self.root.join(SIZE_FILE), size.to_string().as_bytes())
                    {
                        self.status = format!("Could not save thumbnail size: {err}");
                    }
                }
            }
        });
        if self.gallery_items.is_empty() {
            ui.label("Captured post attachments appear here.");
            return;
        }
        ui.add_space(6.);
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        let available = (ui.available_width() - ui.spacing().scroll.allocated_width()).max(120.);
        let gap = 4.;
        let (columns, size) = grid(available, self.gallery_size, gap);
        ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .id_salt("media_grid")
            .show_rows(
                ui,
                size,
                self.gallery_items.len().div_ceil(columns),
                |ui, rows| {
                    for row in rows {
                        ui.horizontal(|ui| {
                            for n in
                                row * columns..((row + 1) * columns).min(self.gallery_items.len())
                            {
                                let (i, j) = self.gallery_items[n];
                                let p = &self.data.posts[i];
                                let im = &p["images"][j];
                                let url = im["url"].as_str().unwrap_or("").to_owned();
                                let hover = format!(
                                    "@{}  |  {}\n{}",
                                    p["author"].as_str().unwrap_or(""),
                                    im["kind"].as_str().unwrap_or("Attachment"),
                                    im["alt"].as_str().unwrap_or("")
                                );
                                let id = p["id"].as_str().unwrap_or("").to_owned();
                                let (r, response) = ui.allocate_exact_size(
                                    egui::vec2(size, size),
                                    egui::Sense::click(),
                                );
                                ui.painter()
                                    .rect_filled(r, 3., Color32::from_rgb(22, 34, 42));
                                let thumbnail = size * ui.ctx().pixels_per_point() <= 320.;
                                if let Some(t) = self.texture_for(ui.ctx(), &url, thumbnail) {
                                    let dims = t.size_vec2();
                                    let half = egui::vec2(
                                        (dims.y / dims.x).min(1.),
                                        (dims.x / dims.y).min(1.),
                                    ) * 0.5;
                                    let center = egui::pos2(0.5, 0.5);
                                    ui.painter().image(
                                        t.id(),
                                        r,
                                        egui::Rect::from_min_max(center - half, center + half),
                                        Color32::WHITE,
                                    );
                                } else {
                                    let label = if self.media.contains_key(&if thumbnail {
                                        format!("thumb:{url}")
                                    } else {
                                        url.clone()
                                    }) {
                                        "Preview unavailable"
                                    } else {
                                        "Loading"
                                    };
                                    ui.painter().text(
                                        r.center(),
                                        egui::Align2::CENTER_CENTER,
                                        label,
                                        egui::FontId::proportional(13.),
                                        Color32::GRAY,
                                    );
                                }
                                if response.hovered() {
                                    ui.painter().rect_stroke(
                                        r,
                                        2.,
                                        egui::Stroke::new(2_f32, Color32::from_rgb(128, 228, 209)),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                if response
                                    .on_hover_text(hover.trim())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    self.gallery_post = Some(id);
                                }
                            }
                        });
                    }
                },
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_fit_and_round_trip() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(saved_size(root.path()), 170);
        for (size, _) in SIZES {
            settings::atomic(&root.path().join(SIZE_FILE), size.to_string().as_bytes()).unwrap();
            assert_eq!(saved_size(root.path()), size);
            for w in [220., 600., 950.] {
                let (cols, side) = grid(w, size, 4.);
                assert!(cols >= 1 && cols as f32 * side + (cols - 1) as f32 * 4. <= w);
                assert_eq!(side, f32::from(size).min(w));
            }
        }
    }
}
