use super::*;
use egui::{Align2, FontId, Vec2};

const MUTED: Color32 = Color32::from_rgb(142, 151, 158);
const X_BLUE: Color32 = Color32::from_rgb(29, 155, 240);

impl App {
    pub(super) fn texture_for(
        &mut self,
        ctx: &egui::Context,
        url: &str,
        thumbnail: bool,
    ) -> Option<egui::TextureHandle> {
        if !url.starts_with("https://pbs.twimg.com/") {
            return None;
        }
        let key = if thumbnail {
            format!("thumb:{url}")
        } else {
            url.to_owned()
        };
        self.visible_media.insert(key.clone());
        if let Some(texture) = self.media.to_back(&key) {
            return texture.clone();
        }
        if self.requested.len() >= 12 || self.requested.contains(&key) {
            return None;
        }
        // Leave worker slots available for local previews during slow downloads.
        if !render::image_path(&self.root, url).is_file() {
            if self.network_requests.len() >= 4 {
                return None;
            }
            self.network_requests.insert(key.clone());
        }
        self.requested.insert(key.clone());
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        let url = url.to_string();
        let root = self.root.clone();
        thread::spawn(move || {
            let r = (|| -> Result<_> {
                let img = if thumbnail {
                    render::thumbnail(&root, &url)?
                } else {
                    render::cached_image(&root, &url)?
                };
                Ok(egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    &img,
                ))
            })();
            let _ = tx.send(Event::Picture(key, r));
            ctx.request_repaint();
        });
        None
    }

    pub(super) fn post_detail(&mut self, ui: &mut egui::Ui, i: usize, deleted: bool) {
        let Some(mut p) = (if deleted {
            self.data.deleted.get(i)
        } else {
            self.data.posts.get(i)
        })
        .cloned() else {
            return;
        };
        if self.tab != 5 {
            let kind = if self.kind == "Everything" {
                postlist::kind(&p, &self.feed)
            } else {
                &self.kind
            };
            p["type"] = serde_json::json!(kind);
        }
        for key in ["author", "quote"] {
            let identity = if key == "author" {
                &mut p
            } else {
                &mut p["quote"]
            };
            if identity["avatar"].is_null() {
                if let Some(handle) = identity["author"].as_str().map(str::to_ascii_lowercase) {
                    match self.quote_avatars.entry(handle.clone()) {
                        std::collections::hash_map::Entry::Occupied(entry) => {
                            if let Some(url) = entry.get() {
                                identity["avatar"] = serde_json::json!(url);
                            }
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(None);
                            let tx = self.tx.clone();
                            let root = self.root.clone();
                            thread::spawn(move || {
                                let avatar = profiles::quote_avatar(&root, &handle);
                                let _ = tx.send(Event::QuoteAvatar(handle, avatar));
                            });
                        }
                    }
                }
            }
        }
        if reply::needed(&p) && p["parent"].is_null() {
            let id = p["id"].as_str().unwrap_or("").to_owned();
            match self.parents.entry(id.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    if let Some(parent) = entry.get() {
                        p["parent"] = parent.clone();
                    }
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(None);
                    let root = self.root.clone();
                    let tx = self.tx.clone();
                    let child = p.clone();
                    thread::spawn(move || {
                        let parent = reply::resolve(&root, &child);
                        let _ = tx.send(Event::ReplyParent(id, parent));
                    });
                }
            }
        }
        let id = p["id"].as_str().unwrap_or("");
        ui.horizontal_wrapped(|ui| {
            if self.tab != 5 && !self.focus && ui.button("Focus card").clicked() {
                self.focus = true
            }
            if let Some(url) = p["url"].as_str() {
                if ui.button("Copy post link").clicked() {
                    ui.ctx().copy_text(url.to_owned());
                }
                if ui.button("Open in browser").on_hover_text(url).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
            if let Some(url) = p["quote"]["url"].as_str() {
                if ui.button("Open quoted post").on_hover_text(url).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
        });
        ui.add_space(6.);
        egui::ScrollArea::vertical()
            .id_salt("card_area")
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(610.));
                let ctx = ui.ctx().clone();
                let (_, opened) = draw(ui, &p, deleted, self.border_highlights, |url| {
                    self.texture_for(&ctx, url, false)
                });
                if let Some((url, preview)) = opened {
                    self.viewer = Some(viewer::Viewer::open(&ctx, &self.root, url, preview));
                }
                if ui
                    .add_enabled(!self.job, egui::Button::new("Save card as PNG"))
                    .clicked()
                {
                    let root = self.root.clone();
                    let post = p.clone();
                    let id = id.to_owned();
                    self.job(move || {
                        let bytes = super::render::png(&root, &post, deleted)?;
                        let path = root
                            .join("exports")
                            .join(format!("{id}-{}.png", Local::now().format("%Y%m%d-%H%M%S")));
                        settings::atomic(&path, &bytes)?;
                        Ok(format!("Saved {}", path.display()))
                    });
                }
                if ui
                    .add_enabled(!self.job, egui::Button::new("Copy card image"))
                    .clicked()
                {
                    let root = self.root.clone();
                    let post = p.clone();
                    self.job(move || {
                        let bytes = super::render::png(&root, &post, deleted)?;
                        copy_image(image::load_from_memory(&bytes)?.into_rgba8())
                    });
                }
                for (i, im) in p["images"].as_array().into_iter().flatten().enumerate() {
                    if let Some(url) = im["url"].as_str() {
                        if ui
                            .add_enabled(
                                !self.job,
                                egui::Button::new(format!("Copy attached image {}", i + 1)),
                            )
                            .clicked()
                        {
                            let root = self.root.clone();
                            let url = url.to_owned();
                            self.job(move || copy_image(super::render::cached_image(&root, &url)?));
                        }
                    }
                }
                if self.focus {
                    ui.weak(&self.status);
                }
            });
    }
}

pub(super) fn draw(
    ui: &mut egui::Ui,
    p: &serde_json::Value,
    deleted: bool,
    border_highlights: bool,
    mut texture: impl FnMut(&str) -> Option<egui::TextureHandle>,
) -> (egui::Rect, Option<(String, egui::TextureHandle)>) {
    let mut opened = None;
    let frame = egui::Frame::new().fill(Color32::BLACK).inner_margin(16);
    let rect = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let author = p["author"].as_str().unwrap_or("");
            if postlist::kind(p, "") == "Repost"
                || (p["type"].is_null()
                    && p["summary"]
                        .as_str()
                        .and_then(postlist::repost_actor)
                        .is_some())
            {
                ui.label(
                    RichText::new(postlist::repost_label(p))
                        .strong()
                        .color(postlist::color("Repost")),
                );
                ui.add_space(5.);
            }
            ui.horizontal(|ui| {
                let avatar = texture(p["avatar"].as_str().unwrap_or(""));
                if let Some(tex) = avatar {
                    ui.add(
                        egui::Image::new(&tex)
                            .fit_to_exact_size(Vec2::splat(42.))
                            .corner_radius(21),
                    );
                } else {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(42.), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(r.center(), 21., Color32::from_rgb(36, 57, 67));
                    ui.painter().text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        author.chars().next().unwrap_or('?').to_ascii_uppercase(),
                        FontId::proportional(20.),
                        Color32::WHITE,
                    );
                }
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(p["display_name"].as_str().unwrap_or(author))
                            .strong()
                            .size(17.)
                            .color(Color32::WHITE),
                    );
                    ui.label(RichText::new(format!("@{author}")).color(MUTED));
                });
            });
            ui.add_space(10.);
            let text = p["post_text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(p["summary"].as_str())
                .unwrap_or("");
            post_text(ui, text);
            if let Some(images) = p["images"].as_array() {
                for im in images {
                    if !quoted::has_image(&p["quote"], im) {
                        draw_image(ui, im, &mut texture, &mut opened);
                    }
                }
            }
            if let Some(preview) = p.get("link_preview") {
                ui.label(
                    RichText::new(preview["title"].as_str().unwrap_or(""))
                        .strong()
                        .size(14.),
                );
                if let Some(host) = preview["url"]
                    .as_str()
                    .and_then(|s| url::Url::parse(s).ok())
                    .and_then(|u| u.host_str().map(str::to_owned))
                {
                    ui.label(RichText::new(format!("From {host}")).color(MUTED).size(12.));
                }
            }
            for key in ["quote", "parent"] {
                let Some(q) = p[key].as_object() else {
                    if key == "parent" && reply::needed(p) {
                        ui.weak("Original post preview unavailable");
                    }
                    continue;
                };
                if key == "parent" {
                    ui.add_space(6.);
                    ui.label(
                        RichText::new("Replying to")
                            .color(postlist::color("Reply"))
                            .strong(),
                    );
                }
                ui.add_space(8.);
                egui::Frame::new()
                    .stroke(egui::Stroke::new(1_f32, Color32::from_rgb(58, 64, 69)))
                    .corner_radius(12)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let handle = q["author"].as_str().unwrap_or("");
                        let name = q["name"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(handle);
                        ui.horizontal_wrapped(|ui| {
                            if let Some(tex) = q
                                .get("avatar")
                                .and_then(|v| v.as_str())
                                .and_then(&mut texture)
                            {
                                ui.add(
                                    egui::Image::new(&tex)
                                        .fit_to_exact_size(Vec2::splat(26.))
                                        .corner_radius(13),
                                );
                            }
                            ui.strong(name);
                            ui.hyperlink_to(format!("@{handle}"), q["url"].as_str().unwrap_or(""));
                        });
                        let text = q["text"].as_str().unwrap_or("");
                        if text.is_empty() {
                            ui.weak("Quoted text unavailable");
                        } else {
                            post_text(ui, text);
                        }
                        for im in q["images"].as_array().into_iter().flatten() {
                            draw_image(ui, im, &mut texture, &mut opened);
                        }
                        publication_time(ui, &p[key]);
                    });
            }
            ui.add_space(8.);
            publication_time(ui, p);
            if deleted {
                if let Some(time) = p["observed"]
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                {
                    ui.separator();
                    ui.colored_label(
                        Color32::from_rgb(255, 175, 107),
                        format!(
                            "Deletion Detected - {}",
                            time.with_timezone(&chrono::Utc)
                                .format("%Y-%m-%d %H:%M:%S UTC")
                        ),
                    );
                }
            }
        })
        .response
        .rect;
    let kind = p["type"]
        .as_str()
        .unwrap_or_else(|| postlist::classify(p, p["summary"].as_str().unwrap_or("")));
    if border_highlights {
        ui.painter().rect_stroke(
            rect.shrink(2.),
            3.,
            egui::Stroke::new(2_f32, postlist::color(kind)),
            egui::StrokeKind::Inside,
        );
    }
    (rect, opened)
}
fn publication_time(ui: &mut egui::Ui, post: &serde_json::Value) {
    let label = post["published"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| {
            t.with_timezone(&chrono::Utc)
                .format("%-I:%M %p · %b %-d, %Y UTC")
                .to_string()
        })
        .unwrap_or_else(|| "Publication time unavailable".to_owned());
    ui.label(RichText::new(label).size(13.).color(MUTED));
}

fn draw_image(
    ui: &mut egui::Ui,
    im: &serde_json::Value,
    texture: &mut impl FnMut(&str) -> Option<egui::TextureHandle>,
    opened: &mut Option<(String, egui::TextureHandle)>,
) {
    let url = im["url"].as_str().unwrap_or("");
    if let Some(tex) = texture(url) {
        let size = tex.size_vec2();
        let scale = (ui.available_width() / size.x).min(310. / size.y).min(1.);
        ui.add_space(4.);
        if ui
            .add(
                egui::Image::new(&tex)
                    .fit_to_exact_size(size * scale)
                    .corner_radius(12)
                    .sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::ZoomIn)
            .on_hover_text(
                im["alt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("View image"),
            )
            .clicked()
        {
            *opened = Some((url.to_owned(), tex));
        }
    } else {
        ui.weak("Media preview unavailable");
    }
}
fn post_text(ui: &mut egui::Ui, text: &str) {
    let mut job = egui::text::LayoutJob::default();
    for word in text.split_inclusive(char::is_whitespace) {
        let link = word.starts_with('@')
            || word.starts_with('#')
            || word.starts_with('$')
            || word.starts_with("http")
            || word
                .split('/')
                .next()
                .is_some_and(|s| s.contains('.') && word.contains('/'));
        job.append(
            word,
            0.,
            egui::TextFormat {
                font_id: FontId::proportional(17.),
                color: if link {
                    X_BLUE
                } else {
                    Color32::from_rgb(231, 233, 234)
                },
                ..Default::default()
            },
        );
    }
    ui.add(egui::Label::new(job).wrap().selectable(true));
}

fn copy_image(im: image::RgbaImage) -> Result<String> {
    let (w, h) = im.dimensions();
    arboard::Clipboard::new()?.set_image(arboard::ImageData {
        width: w as usize,
        height: h as usize,
        bytes: im.into_raw().into(),
    })?;
    Ok("Image copied to clipboard".into())
}
