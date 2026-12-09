use super::{card, settings};
use anyhow::{Context, Result, ensure};
use dream_soft_render::{ClipRect, Color, Mesh, SoftwareRenderer, Vertex};
use eframe::egui::{self, ColorImage, Pos2, Rect, Vec2};
use image::{ImageEncoder, RgbaImage};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path};

pub(super) fn image_path(root: &Path, url: &str) -> std::path::PathBuf {
    root.join("monitor-data/media")
        .join(format!("{:x}.png", Sha256::digest(url.as_bytes())))
}
pub(super) fn thumbnail(root: &Path, url: &str) -> Result<RgbaImage> {
    let path = root
        .join("monitor-data/thumbnails")
        .join(format!("{:x}.png", Sha256::digest(url.as_bytes())));
    if let Ok(image) = image::open(&path) {
        return Ok(image.to_rgba8());
    }
    let image = cached_image(root, url)?;
    let image = if image.width().max(image.height()) > 320 {
        image::DynamicImage::ImageRgba8(image)
            .thumbnail(320, 320)
            .into_rgba8()
    } else {
        image
    };
    let _ = settings::atomic(&path, &encode(&image)?);
    Ok(image)
}
/// Preserve the preview bytes while the post is still accessible. The cache is local workspace data.
pub fn cached_image(root: &Path, url: &str) -> Result<RgbaImage> {
    ensure!(
        url.starts_with("https://pbs.twimg.com/"),
        "Unsupported image host"
    );
    let path = image_path(root, url);
    if path.is_file() {
        if let Ok(img) = image::open(&path) {
            return Ok(img.to_rgba8());
        }
    }
    let bytes = xa_scrape::fetch(url).map_err(anyhow::Error::msg)?;
    let img = image::load_from_memory(&bytes)?
        .thumbnail(1200, 1000)
        .to_rgba8();
    let encoded = encode(&img)?;
    settings::atomic(&path, &encoded)?;
    Ok(img)
}
pub fn warm_cache(root: &Path, snapshot: &Value, stop: &super::scope::Stop) {
    let profiles = super::profiles::load(root);
    let mut urls = std::collections::BTreeSet::new();
    for post in snapshot["posts"].as_array().into_iter().flatten() {
        let author = post["author"]
            .as_str()
            .or(post["author"]["screen_name"].as_str())
            .unwrap_or("");
        urls.extend(
            post["author"]["avatar_url"]
                .as_str()
                .or(profiles[author.to_lowercase()]["avatar"].as_str()),
        );
        urls.extend(
            post["images"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|im| im["url"].as_str()),
        );
    }
    for url in urls {
        if stop.requested() {
            break;
        }
        let path = root
            .join("monitor-data/media")
            .join(format!("{:x}.png", Sha256::digest(url.as_bytes())));
        if !path.is_file() {
            let _ = cached_image(root, url);
        }
    }
}
pub fn telegram_png(bytes: Vec<u8>) -> Result<Vec<u8>> {
    let img = image::load_from_memory(&bytes)?.to_rgba8();
    let (w, h) = img.dimensions();
    if w + h <= 10000 && h <= 20 * w && w <= 20 * h && bytes.len() <= 10_000_000 {
        return Ok(bytes);
    }
    let width = w.max(h.div_ceil(20));
    let height = h.max(w.div_ceil(20));
    let mut padded = RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 255]));
    image::imageops::overlay(
        &mut padded,
        &img,
        ((width - w) / 2).into(),
        ((height - h) / 2).into(),
    );
    let mut scale = (9990.0 / (width + height) as f64).min(1.0);
    loop {
        let img = image::imageops::resize(
            &padded,
            (width as f64 * scale).ceil() as u32,
            (height as f64 * scale).ceil() as u32,
            image::imageops::FilterType::Triangle,
        );
        let encoded = encode(&img)?;
        if encoded.len() <= 10_000_000 {
            return Ok(encoded);
        }
        scale *= 0.8;
    }
}
pub(super) fn encode(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    image::codecs::png::PngEncoder::new(&mut buf).write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(buf)
}
/// Reuse the desktop card layout, rendering a complete frame without opening a window.
pub fn png(root: &Path, post: &Value, deleted: bool) -> Result<Vec<u8>> {
    let ctx = egui::Context::default();
    super::fonts::install(&ctx);
    ctx.set_visuals(egui::Visuals::dark());
    let mut resolved = post.clone();
    if super::reply::needed(post) && post["parent"].is_null() {
        if let Some(parent) = super::reply::resolve(root, post) {
            resolved["parent"] = parent;
        }
    }
    for key in ["author", "quote"] {
        let identity = if key == "author" {
            &mut resolved
        } else {
            &mut resolved["quote"]
        };
        if identity["avatar"].is_null() && post["id"].is_string() {
            if let Some(url) = identity["author"]
                .as_str()
                .and_then(|h| super::profiles::quote_avatar(root, h))
            {
                identity["avatar"] = serde_json::json!(url);
            }
        }
    }
    let post = &resolved;
    let mut media = HashMap::new();
    for url in post["avatar"]
        .as_str()
        .into_iter()
        .chain(post["quote"]["avatar"].as_str())
        .chain(post["parent"]["avatar"].as_str())
        .chain(
            post["parent"]["images"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|im| im["url"].as_str()),
        )
        .chain(
            post["images"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|im| im["url"].as_str()),
        )
    {
        if !media.contains_key(url) {
            if let Ok(im) = cached_image(root, url) {
                let im = if super::profiles::valid_avatar(url) && im.width().max(im.height()) > 96 {
                    image::DynamicImage::ImageRgba8(im)
                        .thumbnail(96, 96)
                        .into_rgba8()
                } else if im.width() > 610 || im.height() > 620 {
                    image::DynamicImage::ImageRgba8(im)
                        .thumbnail(610, 620)
                        .into_rgba8()
                } else {
                    im
                };
                let pixels = ColorImage::from_rgba_unmultiplied(
                    [im.width() as usize, im.height() as usize],
                    im.as_raw(),
                );
                media.insert(
                    url.to_owned(),
                    ctx.load_texture(url, pixels, Default::default()),
                );
            }
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(610., 30000.))),
        ..Default::default()
    };
    let highlights = settings::border_highlights(root);
    let mut bounds = Rect::NOTHING;
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
            .show(ctx, |ui| {
                bounds = card::draw(ui, post, deleted, highlights, |url| media.get(url).cloned()).0;
            });
    });
    let height = bounds.max.y.ceil() as usize;
    ensure!(
        (1..=30000).contains(&height),
        "Card exceeds supported export height"
    );
    let mut renderer = SoftwareRenderer::default();
    let mut ids = HashMap::new();
    for (id, delta) in output.textures_delta.set {
        let [width, height] = delta.image.size();
        let pixels: Vec<_> = match delta.image {
            egui::ImageData::Color(im) => im.pixels.iter().flat_map(|p| p.to_array()).collect(),
            egui::ImageData::Font(im) => im.srgba_pixels(None).flat_map(|p| p.to_array()).collect(),
        };
        if let Some([x, y]) = delta.pos {
            renderer.update_texture(
                *ids.get(&id).context("Missing texture")?,
                x,
                y,
                width,
                height,
                &pixels,
            )?;
        } else {
            ids.insert(id, renderer.create_texture(width, height, &pixels)?);
        }
    }
    let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    let mut img = RgbaImage::new(610, height as u32);
    // Render tall cards in strips within the software framebuffer pixel budget.
    for top in (0..height).step_by(1024) {
        let rows = (height - top).min(1024);
        let mut frame = renderer.begin_frame(610, rows)?;
        frame.clear(Color::BLACK);
        for prim in &primitives {
            let egui::epaint::Primitive::Mesh(mesh) = &prim.primitive else {
                continue;
            };
            let vertices: Vec<_> = mesh
                .vertices
                .iter()
                .map(|v| {
                    let [r, g, b, a] = v.color.to_array();
                    Vertex::new(
                        [v.pos.x, v.pos.y - top as f32],
                        [v.uv.x, v.uv.y],
                        Color::from_rgba_premultiplied(r, g, b, a),
                    )
                })
                .collect();
            let r = prim.clip_rect.translate(egui::vec2(0., -(top as f32)));
            if r.max.y <= 0. || r.min.y >= rows as f32 {
                continue;
            }
            frame.mesh(
                Mesh {
                    vertices: &vertices,
                    indices: &mesh.indices,
                    texture: Some(*ids.get(&mesh.texture_id).context("Missing image texture")?),
                },
                ClipRect::new(
                    r.min.x.floor() as u32,
                    r.min.y.floor() as u32,
                    r.max.x.ceil() as u32,
                    r.max.y.ceil() as u32,
                ),
            )?;
        }
        let offset = top * 610 * 4;
        img.as_mut()[offset..offset + rows * 610 * 4].copy_from_slice(&frame.surface().pixels);
    }
    encode(&img)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn exported_and_telegram_cards_keep_each_type_border() {
        let root = tempfile::tempdir().unwrap();
        for highlights in [false, true, false] {
            if highlights || root.path().join(settings::HIGHLIGHTS_FILE).exists() {
                settings::atomic(
                    &root.path().join(settings::HIGHLIGHTS_FILE),
                    if highlights { b"true" } else { b"false" },
                )
                .unwrap();
            }
            for kind in ["Post", "Reply", "Repost", "Quote"] {
                let card = json!({"type":kind,"author":"example","summary":"Sample","images":[]});
                let png = png(root.path(), &card, false).unwrap();
                let upload = telegram_png(png.clone()).unwrap();
                for bytes in [&png, &upload] {
                    let img = image::load_from_memory(bytes).unwrap().to_rgba8();
                    let color = if highlights {
                        super::super::postlist::color(kind).to_array()
                    } else {
                        [0, 0, 0, 255]
                    };
                    for (x, y) in [
                        (3, img.height() / 2),
                        (img.width() - 4, img.height() / 2),
                        (img.width() / 2, 3),
                        (img.width() / 2, img.height() - 4),
                    ] {
                        assert_eq!(img.get_pixel(x, y).0, color, "{kind} border");
                    }
                }
            }
        }
    }
    #[test]
    fn toggling_borders_preserves_colored_card_content() {
        let dir = tempfile::tempdir().unwrap();
        let card = json!({"type":"Repost","reposted_by":["fixture"],"author":"example","summary":"Hello @reader","images":[]});
        let render = || {
            image::load_from_memory(&png(dir.path(), &card, false).unwrap())
                .unwrap()
                .into_rgba8()
        };
        let off = render();
        settings::atomic(&dir.path().join(settings::HIGHLIGHTS_FILE), b"true").unwrap();
        let on = render();
        assert_eq!(on.dimensions(), off.dimensions());
        let inside = |img: &RgbaImage| {
            image::imageops::crop_imm(img, 8, 8, img.width() - 16, img.height() - 16).to_image()
        };
        let text = inside(&off);
        assert!(text.pixels().any(|p| p[2] > p[0].saturating_add(50)));
        assert_eq!(text, inside(&on));
    }
    #[test]
    fn black_to_every_edge_with_visible_text() {
        let dir = tempfile::tempdir().unwrap();
        let card = json!({"author":"example","summary":"Original post body","published":"2024-01-01T12:00:00Z","images":[]});
        let bytes = png(dir.path(), &card, false).unwrap();
        let im = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert!(im.pixels().any(|p| p[0] > 200));
        for x in 0..im.width() {
            for y in [0, im.height() - 1] {
                assert_eq!(im.get_pixel(x, y).0, [0, 0, 0, 255]);
            }
        }
        for y in 0..im.height() {
            for x in [0, im.width() - 1] {
                assert_eq!(im.get_pixel(x, y).0, [0, 0, 0, 255]);
            }
        }
    }
}
