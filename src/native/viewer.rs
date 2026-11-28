use super::*;
use egui::{Rect, Vec2};
use std::path::Path;

pub(super) struct Viewer {
    texture: egui::TextureHandle,
    pending: Option<Receiver<Result<egui::ColorImage>>>,
    status: &'static str,
    zoom: f32,
    offset: Vec2,
}

impl Viewer {
    pub(super) fn open(
        ctx: &egui::Context,
        root: &Path,
        url: String,
        preview: egui::TextureHandle,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let max_side = ctx.input(|i| i.max_texture_side) as u32;
        let path = root
            .join("monitor-data/originals")
            .join(render::image_path(root, &url).file_stem().unwrap());
        thread::spawn(move || {
            let load = || -> Result<_> {
                let img = match fs::read(&path)
                    .ok()
                    .and_then(|b| image::load_from_memory(&b).ok())
                {
                    Some(img) => img,
                    None => {
                        let bytes = xa_scrape::fetch(&url).map_err(anyhow::Error::msg)?;
                        let img = image::load_from_memory(&bytes)?;
                        let _ = settings::atomic(&path, &bytes);
                        img
                    }
                };
                let img = if img.width().max(img.height()) > max_side {
                    img.thumbnail(max_side, max_side)
                } else {
                    img
                }
                .into_rgba8();
                Ok(egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    &img,
                ))
            };
            let _ = tx.send(load());
            ctx.request_repaint();
        });
        Self {
            texture: preview,
            pending: Some(rx),
            status: "Loading source image...",
            zoom: 1.,
            offset: Vec2::ZERO,
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some(result) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.pending = None;
            match result {
                Ok(image) => {
                    self.texture = ctx.load_texture("Attachment", image, Default::default());
                    self.status = "";
                }
                Err(_) => self.status = "Source unavailable. Showing archived preview.",
            }
        }
        let modal = egui::Modal::new("attachment_viewer".into()).show(ctx, |ui| {
            let available = (ctx.screen_rect().size() - Vec2::new(56., 108.)).max(Vec2::splat(64.));
            let close = ui
                .horizontal_wrapped(|ui| {
                    let close = ui.button("Close").clicked();
                    if ui.button("Fit").clicked() {
                        self.zoom = 1.;
                        self.offset = Vec2::ZERO;
                    }
                    ui.label(format!("{:.0}% of fit", self.zoom * 100.));
                    ui.weak("Scroll to zoom  |  Drag to pan");
                    if !self.status.is_empty() {
                        ui.weak(self.status);
                    }
                    close
                })
                .inner;
            let (canvas, response) =
                ui.allocate_exact_size(available, egui::Sense::click_and_drag());
            let dims = self.texture.size_vec2();
            let fitted = dims * (available.x / dims.x).min(available.y / dims.y);
            if response.hovered() {
                if let Some(pointer) = response.hover_pos() {
                    let scroll = ui.input(|i| i.raw_scroll_delta.y);
                    let next = (self.zoom * (scroll * 0.004).exp()).clamp(1., 32.);
                    let anchor = pointer - canvas.center();
                    self.offset = anchor + (self.offset - anchor) * (next / self.zoom);
                    self.zoom = next;
                }
            }
            if response.dragged() {
                self.offset += response.drag_delta();
            }
            let size = fitted * self.zoom;
            let limit = ((size - available) * 0.5).max(Vec2::ZERO);
            self.offset = self.offset.clamp(-limit, limit);
            let painter = ui.painter_at(canvas);
            painter.rect_filled(canvas, 0., Color32::BLACK);
            painter.image(
                self.texture.id(),
                Rect::from_center_size(canvas.center() + self.offset, size),
                Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                Color32::WHITE,
            );
            response.on_hover_cursor(if self.zoom > 1. {
                egui::CursorIcon::Grab
            } else {
                egui::CursorIcon::ZoomIn
            });
            close
        });
        modal.inner || modal.should_close()
    }
}
