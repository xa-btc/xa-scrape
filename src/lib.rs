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
    response_bytes(response)
}

fn response_bytes(response: reqwest::blocking::Response) -> Result<Vec<u8>> {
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
    let source = feed_url(name, false);
    let (response, source) = request_feed(&source, None).map_err(|e| e.to_string())?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        let host = response.url().host_str().unwrap_or("RSS provider");
        let (page, _) = monitor_replies(name, None)
            .map_err(|e| format!("@{name}: {host} returned 404 for the timeline. Replies feed: {e}. Post availability is unknown."))?;
        if page["count"] == 0 {
            return Err(format!(
                "@{name}: timeline unavailable and replies feed empty"
            ));
        }
        return Ok(page);
    }
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    parse_wall(name, &source, &response_bytes(response)?, false)
}
pub fn monitor_wall(name: &str) -> Result<Value> {
    let (response, source) =
        request_feed(&feed_url(name, false), None).map_err(|e| e.to_string())?;
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    parse_wall(name, &source, &response_bytes(response)?, true)
}
pub fn monitor_replies(
    name: &str,
    cursor: Option<&(String, String)>,
) -> Result<(Value, Option<(String, String)>)> {
    let initial = feed_url(name, true);
    let (source, token) = cursor.map_or((initial.as_str(), None), |(url, token)| {
        (url.as_str(), Some(token.as_str()))
    });
    let (response, source) = request_feed(source, token).map_err(|e| e.to_string())?;
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    let next = response
        .headers()
        .get("min-id")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .map(|s| (source, s.to_owned()));
    let url = response.url().to_string();
    Ok((
        parse_wall(name, &url, &response_bytes(response)?, true)?,
        next,
    ))
}
pub fn feed_url(name: &str, replies: bool) -> String {
    let mirror = env::var("XA_X_MIRROR").unwrap_or_else(|_| MIRROR.into());
    let suffix = if replies { "with_replies/rss" } else { "rss" };
    format!("{}/{name}/{suffix}", mirror.trim_end_matches('/'))
}
pub fn alternate_feed(source: &str) -> Option<String> {
    if env::var_os("XA_X_MIRROR").is_some() {
        return None;
    }
    let path = source.strip_prefix(MIRROR)?.strip_prefix('/')?;
    Some(format!("https://nitter.mie.foundation/{path}"))
}
pub fn request_feed(
    source: &str,
    cursor: Option<&str>,
) -> reqwest::Result<(reqwest::blocking::Response, String)> {
    if let Some(token) = cursor {
        let page = || FEED_HTTP.get(source).query(&[("cursor", token)]).send();
        let response = page().or_else(|_| page())?;
        return Ok((response, source.to_owned()));
    }
    first_feed_page(source, alternate_feed(source))
}

fn first_feed_page(
    source: &str,
    alternate: Option<String>,
) -> reqwest::Result<(reqwest::blocking::Response, String)> {
    let primary = FEED_HTTP.get(source).send();
    let retry = match &primary {
        Err(_) => true,
        Ok(response) => {
            response.status().is_server_error()
                || matches!(response.status().as_u16(), 404 | 408 | 429)
        }
    };
    if retry && let Some(other) = alternate {
        return Ok((FEED_HTTP.get(&other).send()?, other));
    }
    Ok((primary?, source.to_owned()))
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
    Ok(
        json!({"profile":name,"canonical_handle":channel_url.path().trim_matches('/'),"source":source,"count":posts.len(),"posts":posts}),
    )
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

#[cfg(test)]
mod feed_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn connection_closed_before_headers_uses_the_alternate() {
        let primary = TcpListener::bind("127.0.0.1:0").unwrap();
        let alternate = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/sample/rss", primary.local_addr().unwrap());
        let backup = format!("http://{}/sample/rss", alternate.local_addr().unwrap());
        thread::scope(|scope| {
            scope.spawn(move || {
                drop(primary.accept().unwrap());
            });
            let server = scope.spawn(move || {
                let (mut conn, _) = alternate.accept().unwrap();
                let mut request = [0; 4096];
                conn.read(&mut request).unwrap();
                conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nrss")
                    .unwrap();
            });
            let (response, used) = first_feed_page(&url, Some(backup.clone())).unwrap();
            assert_eq!(used, backup);
            assert_eq!(response.text().unwrap(), "rss");
            server.join().unwrap();
        });
    }
}
