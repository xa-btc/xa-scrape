use super::settings;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn path(root: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(
        root.join("monitor-data/reply-parents")
            .join(format!("{id}.json")),
    )
}
pub fn cached(root: &Path, id: &str) -> Option<Value> {
    let mut parent = settings::read(&path(root, id)?).ok()?;
    if parent.is_object() {
        parent["published"] = json!(super::archive::date(&parent));
    }
    Some(parent)
}
pub fn needed(p: &Value) -> bool {
    p["is_reply"] == true || p["type"] == "Reply"
}
fn fetch(id: &str) -> Option<Value> {
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let data: Value = serde_json::from_slice(
        &xa_scrape::fetch(&format!("https://api.fxtwitter.com/status/{id}")).ok()?,
    )
    .ok()?;
    let tweet = data.get("tweet")?;
    (tweet["id"].as_str() == Some(id)).then(|| tweet.clone())
}
pub fn resolve(root: &Path, child: &Value) -> Option<Value> {
    let id = child["id"].as_str()?;
    if let Some(p) = cached(root, id) {
        return Some(p);
    }
    let parent_id = child["parent_id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| fetch(id)?["replying_to_status"].as_str().map(str::to_owned))?;
    if parent_id == id {
        return None;
    }
    let parent = fetch(&parent_id)?;
    let handle = parent["author"]["screen_name"].as_str()?;
    let url = format!("https://x.com/{handle}/status/{parent_id}");
    xa_scrape::target(&url).ok()?;
    let result = json!({"published":super::archive::date(&parent),"id":parent_id,"author":handle,"url":url,"name":parent["author"]["name"].as_str().unwrap_or(handle),"avatar":parent["author"]["avatar_url"].as_str().filter(|s|super::profiles::valid_avatar(s)),"text":parent["text"].as_str()?,"images":xa_scrape::api_images(&parent)});
    let _ = settings::atomic(&path(root, id)?, &serde_json::to_vec(&result).ok()?);
    Some(result)
}
