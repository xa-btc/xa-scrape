use super::settings::{atomic, read};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use serde_json::json;
use std::{collections::HashSet, io::Read, path::Path, time::Duration};
pub fn resume(
    root: &Path,
    name: &str,
    replies: bool,
    since: chrono::NaiveDate,
    stop: &super::scope::Stop,
    log: impl Fn(String),
) -> Result<String> {
    resume_feed(root, name, replies, since, stop, &log)
}

fn resume_feed(
    root: &Path,
    name: &str,
    replies: bool,
    since: chrono::NaiveDate,
    stop: &super::scope::Stop,
    log: &dyn Fn(String),
) -> Result<String> {
    let removed = super::accounts::removed(root)?;
    let dir = if replies {
        "capture-with-replies"
    } else {
        "capture-timeline"
    };
    let mut source = xa_scrape::feed_url(name, replies);
    let path = root.join("scans").join(dir).join(format!("{name}.json"));
    let mut state = if path.exists() {
        read(&path)?
    } else {
        json!({"profile":name,"source":source,"posts":[],"pages":[],"cursor":null})
    };
    if state["status"] == "collecting" && state["since"].as_str() == Some(&since.to_string()) {
        if let Some(other) = xa_scrape::alternate_feed(&source) {
            if state["source"] == other {
                source = other;
            }
        }
    }
    if state["since"].as_str() != Some(&since.to_string())
        || state["status"] != "collecting"
        || state["source"] != source
    {
        state["source"] = json!(source);
        state["cursor"] = serde_json::Value::Null;
        state["pages"] = json!([]);
        state["status"] = json!("collecting");
        state["since"] = json!(since.to_string());
    }
    let mut seen: HashSet<String> = state["posts"]
        .as_array()
        .context("Missing posts")?
        .iter()
        .filter_map(|p| p["id"].as_str().map(str::to_owned))
        .collect();
    loop {
        stop.check()?;
        let status = state["status"].as_str().unwrap_or("");
        if matches!(
            status,
            "boundary reached" | "feed exhausted" | "cursor repeated" | "three empty cursor pages"
        ) {
            return Ok(format!("@{name}: {status}, {} saved posts", seen.len()));
        }
        let cursor = state["cursor"].clone();
        let pages = state["pages"].as_array().context("Missing page history")?;
        let stopped = if pages.iter().any(|p| p["cursor_used"] == cursor) {
            Some("cursor repeated")
        } else if pages.len() >= 3 && pages.iter().rev().take(3).all(|p| p["items"] == 0) {
            Some("three empty cursor pages")
        } else {
            None
        };
        if let Some(reason) = stopped {
            state["status"] = json!(reason);
            atomic(&path, &serde_json::to_vec(&state)?)?;
            continue;
        }
        let (response, used) = xa_scrape::request_feed(&source, cursor.as_str())?;
        source = used;
        state["source"] = json!(source);
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let host = response.url().host_str().unwrap_or("RSS provider");
            if cursor.is_string() {
                return Ok(format!(
                    "@{name}: partial history, {} saved posts. {host} returned 404 for the next page. The cursor is saved for retry.",
                    seen.len()
                ));
            }
            if !replies {
                log(format!(
                    "@{name}: {host} returned 404 for the timeline. Trying history with replies."
                ));
                return resume_feed(root, name, true, since, stop, log)
                    .map(|message| format!("Timeline unavailable. Replies feed: {message}"))
                    .context(format!("@{name}: timeline and replies history unavailable after {host} returned 404 for the timeline"))
                    .map_err(|e| anyhow::anyhow!("{e:#}"));
            }
            anyhow::bail!(
                "@{name}: {host} has no replies feed available (HTTP 404). Post availability is unknown. Retry later or configure XA_X_MIRROR."
            );
        }
        let response = response.error_for_status()?;
        let next = response
            .headers()
            .get("min-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let url = response.url().to_string();
        let mut bytes = vec![];
        response.take(8388609).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 8388608, "Feed too large");
        let page = match xa_scrape::parse_profile(name, &source, &bytes) {
            Ok(v) => v,
            Err(e) if e == "Mirror supplied no posts for this profile" => json!({"posts":[]}),
            Err(e) => anyhow::bail!("{e}"),
        };
        let entries = page["posts"].as_array().unwrap();
        let dates: Vec<_> = entries
            .iter()
            .filter(|p| {
                p["author"]
                    .as_str()
                    .is_some_and(|a| a.eq_ignore_ascii_case(name))
                    && !p["summary"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .starts_with("pinned:")
            })
            .filter_map(|p| DateTime::parse_from_rfc2822(p["published"].as_str()?).ok())
            .collect();
        stop.check()?;
        let mut scoped = page.clone();
        super::accounts::exclude(&mut scoped, &removed);
        super::scope::filter(&mut scoped, since);
        let posts = state["posts"].as_array_mut().unwrap();
        for p in scoped["posts"].as_array().unwrap() {
            if seen.insert(p["id"].as_str().unwrap().into()) {
                posts.push(p.clone())
            }
        }
        state["count"] = json!(seen.len());
        state["pages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"url":url,"cursor_used":cursor,"items":entries.len()}));
        state["status"] = json!(if dates
            .iter()
            .max()
            .is_some_and(|d| d.with_timezone(&chrono::Utc).date_naive() < since)
        {
            "boundary reached"
        } else if next.is_none() {
            "feed exhausted"
        } else {
            "collecting"
        });
        state["cursor"] = json!(next);
        atomic(&path, &serde_json::to_vec(&state)?)?;
        super::render::warm_cache(root, &scoped, stop);
        log(format!("@{name} history: {} posts", seen.len()));
        std::thread::sleep(Duration::from_millis(350));
    }
}
