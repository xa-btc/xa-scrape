use eframe::egui::{self, Color32};
use serde_json::Value;

pub fn repost_actor(summary: &str) -> Option<&str> {
    let title = summary.strip_prefix("Pinned: ").unwrap_or(summary);
    let (handle, _) = title.strip_prefix("RT by @")?.split_once(':')?;
    ((1..=15).contains(&handle.len())
        && handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(handle)
}
pub fn repost_label(p: &Value) -> String {
    let names = p["reposted_by"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|h| format!("@{h}"))
        .collect::<Vec<_>>();
    if names.is_empty() {
        if let Some(h) = p["summary"].as_str().and_then(repost_actor) {
            return format!("Reposted by @{h}");
        }
        return "Reposter not captured".into();
    }
    format!("Reposted by {}", names.join(", "))
}
pub fn classify(p: &Value, summary: &str) -> &'static str {
    let title = summary.strip_prefix("Pinned: ").unwrap_or(summary);
    let rss = p["summary"].is_string();
    if p["retweeted_status"].is_object() || (rss && title.starts_with("RT by @")) {
        "Repost"
    } else if p["replying_to"].is_string()
        || p["replying_to_status"].is_string()
        || (rss && title.starts_with("R to @"))
    {
        "Reply"
    } else if p["quote"].is_object()
        || p["content_html"]
            .as_str()
            .is_some_and(|s| s.contains("<blockquote") && s.contains("/status/"))
    {
        "Quote"
    } else if rss || p["text"].is_string() {
        "Post"
    } else {
        "Unknown"
    }
}
pub fn kind<'a>(p: &'a Value, feed: &str) -> &'a str {
    if !feed.is_empty() {
        if let Some(k) = p["types"]
            .get(feed.to_ascii_lowercase())
            .and_then(Value::as_str)
        {
            return k;
        }
    }
    p["type"].as_str().unwrap_or("Unknown")
}
pub fn matches(p: &Value, feed: &str, filter: &str) -> bool {
    filter == "Everything"
        || kind(p, feed) == filter
        || (feed.is_empty()
            && p["types"]
                .as_object()
                .is_some_and(|m| m.values().any(|v| v == filter)))
}
pub fn color(kind: &str) -> Color32 {
    match kind {
        "Post" => Color32::from_rgb(137, 219, 153),
        "Reply" => Color32::from_rgb(143, 194, 246),
        "Repost" => Color32::from_rgb(209, 180, 245),
        "Quote" => Color32::from_rgb(243, 213, 110),
        _ => Color32::LIGHT_GRAY,
    }
}
pub fn row(ui: &mut egui::Ui, p: &Value, kind: &str, selected: bool) -> egui::Response {
    let color = color(kind);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.), egui::Sense::click());
    let painter = ui.painter_at(rect);
    if selected || response.hovered() {
        painter.rect_filled(
            rect,
            3.,
            if selected {
                Color32::from_rgb(29, 55, 59)
            } else {
                Color32::from_rgb(24, 38, 48)
            },
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            3.,
            egui::Stroke::new(1_f32, Color32::WHITE),
            egui::StrokeKind::Inside,
        );
    }
    if selected {
        painter.rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(3., rect.height())),
            0.,
            Color32::from_rgb(128, 228, 209),
        );
    }
    let author = p["author"].as_str().unwrap_or("");
    let date = p["published"]
        .as_str()
        .and_then(|s| s.get(..10))
        .unwrap_or("");
    let raw = p["post_text"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(p["summary"].as_str())
        .unwrap_or("");
    let preview = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = if kind == "Repost" {
        format!("{}  ·  {preview}", repost_label(p))
    } else {
        preview
    };
    let inner = rect.shrink2(egui::vec2(8., 4.));
    let font = egui::FontId::proportional(13.);
    let label = painter.text(inner.min, egui::Align2::LEFT_TOP, kind, font.clone(), color);
    let mut right = inner.right();
    if inner.width() > 250. {
        let date_rect = painter.text(
            inner.right_top(),
            egui::Align2::RIGHT_TOP,
            date,
            font.clone(),
            Color32::from_gray(178),
        );
        right = date_rect.left() - 6.;
    }
    let x = label.right() + 7.;
    let name_clip = egui::Rect::from_min_max(
        egui::pos2(x, inner.top()),
        egui::pos2(right.max(x), inner.bottom()),
    );
    painter
        .with_clip_rect(name_clip.intersect(ui.clip_rect()))
        .text(
            name_clip.min,
            egui::Align2::LEFT_TOP,
            format!("@{author}"),
            font,
            Color32::WHITE,
        );
    let mut job = egui::text::LayoutJob::simple_singleline(
        preview.clone(),
        egui::FontId::proportional(14.),
        Color32::from_gray(210),
    );
    job.wrap.max_rows = 1;
    job.wrap.max_width = inner.width();
    job.wrap.break_anywhere = true;
    let galley = ui.fonts(|f| f.layout_job(job));
    painter.galley(inner.min + egui::vec2(0., 19.), galley, Color32::WHITE);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            format!("{kind} by {author}: {preview}"),
        )
    });
    response
        .on_hover_text(format!("@{author} | {kind} | {date}\n{preview}"))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}
