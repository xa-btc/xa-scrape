use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};
use std::sync::LazyLock;

static BLOCK: LazyLock<Selector> = LazyLock::new(|| Selector::parse("blockquote").unwrap());
static SOURCE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("footer cite a[href], footer a[href], cite a[href]").unwrap());
static NAME: LazyLock<Selector> = LazyLock::new(|| Selector::parse("b,strong").unwrap());

pub(super) fn paragraph(el: ElementRef) -> String {
    let mut text = String::new();
    for node in el.descendants() {
        match node.value() {
            scraper::Node::Text(t) => text.push_str(t.text.trim_matches('\n')),
            scraper::Node::Element(e) if e.name() == "br" => text.push('\n'),
            _ => {}
        }
    }
    text.trim().to_owned()
}

fn from_rss(html: &Html, images: &Selector) -> Option<Value> {
    let block = html.select(&BLOCK).next()?;
    let link = block.select(&SOURCE).find_map(|a| {
        let url = url::Url::parse(a.attr("href")?).ok()?;
        xa_scrape::target(&format!("https://x.com{}", url.path()))
            .ok()
            .and_then(|(h, id)| Some((h, id?)))
    })?;
    let (handle, id) = link;
    let name = block
        .select(&NAME)
        .next()
        .map(|e| e.text().collect::<String>())
        .unwrap_or_default();
    let name = name
        .rsplit_once(" (@")
        .map_or(name.as_str(), |(name, _)| name);
    let text = block
        .child_elements()
        .filter(|e| e.value().name() == "p")
        .map(paragraph)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let avatar = block
        .child_elements()
        .take_while(|el| el.value().name() != "p")
        .find_map(|el| el.attr("src"))
        .filter(|s| super::profiles::valid_avatar(s));
    Some(
        json!({"published":super::archive::date(&json!({"id":id})),"avatar":avatar,"id":id,"author":handle,"name":name,"text":text,"url":format!("https://x.com/{handle}/status/{id}"),"images":xa_scrape::rss_images(&block.html(),images)}),
    )
}

pub(super) fn capture(p: &Value, fragment: &Html, images: &Selector) -> Option<Value> {
    let q = &p["quote"];
    if let (Some(id), Some(handle)) = (q["id"].as_str(), q["author"]["screen_name"].as_str()) {
        let url = format!("https://x.com/{handle}/status/{id}");
        if xa_scrape::target(&url).is_ok() {
            return Some(
                json!({"published":super::archive::date(q),"avatar":q["author"]["avatar_url"].as_str().filter(|s|super::profiles::valid_avatar(s)),"id":id,"author":handle,"name":q["author"]["name"].as_str().unwrap_or(handle),"url":url,"text":q["text"].as_str().unwrap_or(""),"images":xa_scrape::api_images(q)}),
            );
        }
    }
    from_rss(fragment, images)
}
pub(super) fn has_image(q: &Value, im: &Value) -> bool {
    q["images"]
        .as_array()
        .is_some_and(|images| images.iter().any(|v| v["url"] == im["url"]))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_quote_separately_from_parent_and_footer() {
        let html = Html::parse_fragment(
            r#"<p>Parent only</p><hr><blockquote><b>Example Name (@quoted)</b><p><p>First line<br><br>Next &amp; last</p></p><footer><cite><a href="http://mirror.test/quoted/status/321#m">mirror</a></cite></footer></blockquote>"#,
        );
        let images = Selector::parse("img[src]").unwrap();
        let quote = capture(&Value::Null, &html, &images).unwrap();
        assert_eq!(quote["name"], "Example Name");
        assert_eq!(quote["text"], "First line\n\nNext & last");
        assert_eq!(quote["url"], "https://x.com/quoted/status/321");
        let api = json!({"quote":{"id":"333","author":{"screen_name":"other","name":"Other Person"},"text":"Captured API quote."}});
        assert_eq!(
            capture(&api, &Html::parse_fragment(""), &images).unwrap()["text"],
            "Captured API quote."
        );
    }
}
