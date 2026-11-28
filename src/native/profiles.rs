use super::settings::{atomic, read};
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};
use url::Url;
use xa_scrape::{HTTP, target};

static CACHE_WRITE: Mutex<()> = Mutex::new(());
const MAX_RESPONSE_BYTES: u64 = 32 * 1024;

fn path(root: &Path) -> PathBuf {
    root.join("scans/profile-metadata.json")
}

pub fn load(root: &Path) -> Value {
    read(&path(root))
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn read_cache(path: &Path) -> Result<Value> {
    if !path.try_exists()? {
        return Ok(json!({}));
    }
    let cache = read(path)?;
    ensure!(cache.is_object(), "Invalid profile metadata cache");
    Ok(cache)
}

pub(super) fn valid_avatar(avatar: &str) -> bool {
    Url::parse(avatar).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("pbs.twimg.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && (url.path().starts_with("/profile_images/")
                || url.path().starts_with("/sticky/default_profile_images/"))
    })
}

fn metadata(user: &Value, handle: &str, avatar_field: &str) -> Option<Value> {
    let returned_handle = user["screen_name"].as_str()?;
    let name = user["name"].as_str()?;
    let avatar = user[avatar_field].as_str()?;
    (returned_handle.eq_ignore_ascii_case(handle)
        && !name.trim().is_empty()
        && valid_avatar(avatar))
    .then(|| json!({"name": name, "avatar": avatar}))
}

fn fetch(handle: &str) -> Option<Value> {
    for (host, avatar_field) in [
        ("api.fxtwitter.com", "avatar_url"),
        ("api.vxtwitter.com", "profile_image_url"),
    ] {
        let response = HTTP.get(format!("https://{host}/{handle}")).send();
        let Ok(response) = response else { continue };
        if !response.status().is_success() {
            continue;
        }
        let mut bytes = Vec::new();
        if response
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_RESPONSE_BYTES
        {
            continue;
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let user = payload.get("user").unwrap_or(&payload);
        if let Some(profile) = metadata(user, handle, avatar_field) {
            return Some(profile);
        }
    }
    None
}

pub(super) fn quote_avatar(root: &Path, handle: &str) -> Option<String> {
    let key = handle.to_ascii_lowercase();
    let get = |cache: &Value| {
        cache[&key]["avatar"]
            .as_str()
            .filter(|s| valid_avatar(s))
            .map(str::to_owned)
    };
    if let Some(url) = get(&load(root)) {
        return Some(url);
    }
    enrich(root, [handle]).ok()?;
    get(&load(root))
}

pub fn enrich<'a>(root: &Path, handles: impl IntoIterator<Item = &'a str>) -> Result<usize> {
    let path = path(root);
    let cache = read_cache(&path)?;
    let handles: BTreeSet<_> = handles
        .into_iter()
        .filter_map(|input| match target(input.trim()) {
            Ok((handle, None)) => Some(handle.to_ascii_lowercase()),
            _ => None,
        })
        .filter(|handle| cache.get(handle).is_none())
        .collect();
    let updates: Map<String, Value> = handles
        .into_iter()
        .filter_map(|handle| fetch(&handle).map(|profile| (handle, profile)))
        .collect();
    if updates.is_empty() {
        return Ok(0);
    }

    let _write = CACHE_WRITE
        .lock()
        .map_err(|_| anyhow::anyhow!("Profile metadata cache lock was poisoned"))?;
    let mut cache = read_cache(&path)?;
    let cache = cache
        .as_object_mut()
        .context("Invalid profile metadata cache")?;
    let previous = cache.len();
    for (handle, profile) in updates {
        cache.entry(handle).or_insert(profile);
    }
    let added = cache.len() - previous;
    if added != 0 {
        atomic(&path, &serde_json::to_vec_pretty(cache)?)?;
    }
    Ok(added)
}
