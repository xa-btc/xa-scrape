use scraper::{Html, Selector};
use serde_json::{Value, json};
use std::{collections::HashSet, env, io::Read, sync::LazyLock, time::Duration};
use url::Url;

const MIRROR: &str = "https://nitter.mizuki.st";
type Result<T> = std::result::Result<T, String>;

fn handle(s: &str) -> bool {
    (1..=15).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn post_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn target(input: &str) -> Result<(String, Option<String>)> {
    let name = input.strip_prefix('@').unwrap_or(input);
    if handle(name) {
        return Ok((name.into(), None));
    }
    let url = Url::parse(input).map_err(|_| "Expected @handle or an X profile or post URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(
            url.host_str(),
            Some("x.com" | "www.x.com" | "twitter.com" | "www.twitter.com" | "mobile.twitter.com")
        )
    {
        return Err("Expected an x.com or twitter.com URL".into());
    }
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    match parts.as_slice() {
        [name] if handle(name) => Ok((name.to_string(), None)),
        [name, "status", id] if handle(name) && post_id(id) => {
            Ok((name.to_string(), Some(id.to_string())))
        }
        _ => Err("Expected a profile or /handle/status/ID URL".into()),
    }
}

pub static HTTP: LazyLock<reqwest::blocking::Client> = LazyLock::new(|| {
    reqwest::blocking::Client::builder()
        .user_agent("XA-Scrape/1.0")
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client")
});
pub static FEED_HTTP: LazyLock<reqwest::blocking::Client> = LazyLock::new(|| {
    reqwest::blocking::Client::builder()
        .user_agent("XA-Scrape/1.0")
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
        .expect("feed client")
});
pub fn fetch(url: &str) -> Result<Vec<u8>> {
    let response = FEED_HTTP
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url().to_string())?;
    let mut bytes = Vec::new();
    response
        .take(8388609)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 8388608 {
        return Err("Response exceeds 8 MiB".into());
    }
    Ok(bytes)
}
pub fn rss_images(description: &str, selector: &Selector) -> Vec<Value> {
    let fragment = Html::parse_fragment(description);
    let mut seen = HashSet::new();
    let mut images = Vec::new();
    for node in fragment.select(selector) {
        let Some(src) = node.attr("src") else {
            continue;
        };
        let Ok(url) = Url::parse(src) else { continue };
        if url.scheme() != "https" || url.host_str() != Some("pbs.twimg.com") {
            continue;
        }
        let section = url.path_segments().and_then(|mut parts| parts.next());
        let kind = match section {
            Some("media") => "photo",
            Some("card_img" | "cards") if !url.path().ends_with("/player-placeholder.png") => {
                "link preview"
            }
            Some(prefix) if prefix.ends_with("_thumb") => "video thumbnail",
            _ => continue,
        };
        if seen.insert(src.to_owned()) {
            images.push(json!({"url": src, "alt": node.attr("alt").unwrap_or(""), "kind": kind}));
        }
    }
    images
}

pub fn api_images(post: &Value) -> Vec<Value> {
    let mut images = Vec::new();
    for (tweet, prefix) in [(post, ""), (&post["quote"], "quoted ")] {
        for (group, key, kind) in [
            ("photos", "url", "photo"),
            ("videos", "thumbnail_url", "video thumbnail"),
        ] {
            if let Some(items) = tweet["media"][group].as_array() {
                for media in items {
                    if let Some(url) = media[key].as_str() {
                        images.push(json!({"url": url, "kind": format!("{prefix}{kind}"), "alt": media["altText"].as_str().or_else(|| media["alt_text"].as_str()).unwrap_or("")}));
                    }
                }
            }
        }
    }
    images
}

pub fn profile(name: &str) -> Result<Value> {
    wall(name, false)
}
pub fn monitor_wall(name: &str) -> Result<Value> {
    wall(name, true)
}
fn wall(name: &str, allow_empty: bool) -> Result<Value> {
    let mirror = env::var("XA_X_MIRROR").unwrap_or_else(|_| MIRROR.into());
    let source = format!("{}/{name}/rss", mirror.trim_end_matches('/'));
    let bytes = fetch(&source)?;
    parse_wall(name, &source, &bytes, allow_empty)
}

pub fn parse_profile(name: &str, source: &str, bytes: &[u8]) -> Result<Value> {
    parse_wall(name, source, bytes, false)
}
fn parse_wall(name: &str, source: &str, bytes: &[u8], allow_empty: bool) -> Result<Value> {
    let xml = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(xml).map_err(|_| "Mirror did not return valid RSS XML")?;
    let channel = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("channel"))
        .ok_or("Missing RSS channel")?;
    let field = |node: roxmltree::Node, key: &str| {
        node.children()
            .find(|n| n.has_tag_name(key) && n.tag_name().namespace().is_none())
            .and_then(|n| n.text())
            .unwrap_or("")
            .to_owned()
    };
    let channel_url = Url::parse(&field(channel, "link")).map_err(|_| "Missing profile link")?;
    if !channel_url
        .path()
        .trim_matches('/')
        .eq_ignore_ascii_case(name)
    {
        return Err("Mirror returned a different profile".into());
    }
    let image_selector = Selector::parse("img[src]").expect("valid image selector");
    let mut posts = Vec::new();
    let mut seen = HashSet::new();
    for item in channel.children().filter(|n| n.has_tag_name("item")) {
        let link = Url::parse(&field(item, "link")).map_err(|_| "Invalid RSS item link")?;
        let segments: Vec<_> = link.path().trim_matches('/').split('/').collect();
        let [author, "status", id] = segments.as_slice() else {
            return Err("Unexpected RSS item URL".into());
        };
        if !handle(author) || !post_id(id) {
            return Err("Invalid post identifier".into());
        }
        if seen.insert(id.to_string()) {
            let description = field(item, "description");
            let images = rss_images(&description, &image_selector);
            posts.push(json!({"id":id,"author":author,"url":format!("https://x.com/{author}/status/{id}"),"published":field(item,"pubDate"),"summary":field(item,"title"),"content_html":description,"images":images}));
        }
    }
    if posts.is_empty() && !allow_empty {
        return Err("Mirror supplied no posts for this profile".into());
    }
    Ok(json!({"profile":name,"source":source,"count":posts.len(),"posts":posts}))
}

pub fn scan(input: &str) -> Result<Value> {
    let (name, id) = target(input)?;
    let Some(id) = id else { return profile(&name) };
    let source = format!("https://api.fxtwitter.com/{name}/status/{id}");
    let data: Value = serde_json::from_slice(&fetch(&source)?).map_err(|e| e.to_string())?;
    let post = &data["tweet"];
    if post["id"].as_str() != Some(&id) || post["text"].as_str().is_none() {
        return Err("Post data unavailable".into());
    }
    let mut captured = post.clone();
    captured["images"] = Value::Array(api_images(post));
    Ok(json!({"source":source,"count":1,"posts":[captured]}))
}
