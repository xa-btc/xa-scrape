use super::settings::{atomic, read};
use anyhow::{Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use scraper::{Html, Selector};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn snapshots(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = vec![];
    let dir = root.join("scans");
    fs::create_dir_all(&dir)?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            for item in fs::read_dir(path)? {
                let p = item?.path();
                if p.extension().is_some_and(|v| v == "json") {
                    out.push(p)
                }
            }
        } else if path.extension().is_some_and(|v| v == "json") {
            out.push(path)
        }
    }
    out.sort();
    Ok(out)
}
pub(super) fn date(p: &Value) -> String {
    if let Some(ts) = p["created_timestamp"]
        .as_i64()
        .and_then(|t| Utc.timestamp_opt(t, 0).single())
    {
        return ts.to_rfc3339();
    }
    let s = p["published"]
        .as_str()
        .or(p["created_at"].as_str())
        .unwrap_or("");
    DateTime::parse_from_rfc2822(s)
        .or_else(|_| DateTime::parse_from_rfc3339(s))
        .or_else(|_| DateTime::parse_from_str(s, "%a %b %d %T %z %Y"))
        .ok()
        .map(|t| t.with_timezone(&Utc))
        .or_else(|| {
            // Early sequential Twitter IDs do not encode publication time.
            let id = p["id"].as_str()?.parse::<u64>().ok()?;
            if id < (1 << 38) {
                return None;
            }
            DateTime::from_timestamp_millis((id >> 22) as i64 + 1288834974657)
        })
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}
pub struct Archive {
    pub posts: Vec<Value>,
    pub coverage: Vec<Value>,
    pub deleted: Vec<Value>,
    pub stats: Vec<super::collage::Row>,
    pub feeds: Vec<String>,
    pub authors: BTreeMap<String, usize>,
}
pub(super) static ARCHIVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn border_class(root: &Path) -> &'static str {
    if super::settings::border_highlights(root) {
        "border-highlights"
    } else {
        ""
    }
}
// The standalone viewer embeds its appearance in the opening tag. Updating it
// does not require scanning captures or replacing the desktop archive model.
pub fn sync_browser_border(root: &Path) -> Result<()> {
    let guard = ARCHIVE_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let path = root.join("index.html");
    if !path.try_exists()? {
        return Ok(());
    }
    let mut html = fs::read_to_string(&path)?;
    let opening = format!(r#"<html lang="en" class="{}">"#, border_class(root));
    if let Some(range) = html.lines().take(2).find(|s| {
        matches!(
            *s,
            r#"<html lang="en" class="">"# | r#"<html lang="en" class="border-highlights">"#
        )
    }) {
        if range == opening {
            return Ok(());
        }
        let start = html.find(range).unwrap();
        html.replace_range(start..start + range.len(), &opening);
        return atomic(&path, html.as_bytes());
    }
    // Upgrade an older generated viewer once.
    drop(guard);
    load(root, true).map(|_| ())
}
pub fn load(root: &Path, export: bool) -> Result<Archive> {
    let _guard = ARCHIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let accounts = super::accounts::load(root)?;
    let removed = super::accounts::removed(root)?;
    let removed_reposts = super::accounts::removed_reposts(root)?;
    let profiles = super::profiles::load(root);
    let mut feeds = std::collections::BTreeSet::new();
    let mut posts = BTreeMap::<String, Value>::new();
    let mut files = 0;
    let selector = Selector::parse("img[src]").unwrap();
    let anchor = Selector::parse("a[href]").unwrap();
    let title = Selector::parse("b,strong").unwrap();
    for path in snapshots(root)? {
        let scan = read(&path).with_context(|| format!("Reading {}", path.display()))?;
        let Some(items) = scan["posts"].as_array() else {
            continue;
        };
        files += 1;
        for p in items {
            let id = p["id"].as_str().context("Missing archived ID")?;
            if removed.contains(id)
                || super::accounts::excluded_repost(p, &removed_reposts)
                || super::accounts::actor(p).is_some_and(|h| super::accounts::hidden(&accounts, h))
            {
                continue;
            }
            let author = p["author"]
                .as_str()
                .or(p["author"]["screen_name"].as_str())
                .context("Missing archived author")?;
            let html = p["content_html"].as_str().unwrap_or("");
            let fragment = Html::parse_fragment(html);
            let body = fragment.root_element().text().collect::<Vec<_>>().join(" ");
            let summary = p["summary"].as_str().or(p["text"].as_str()).unwrap_or("");
            let record=posts.entry(id.into()).or_insert_with(||json!({"id":id,"author":author,"url":format!("https://x.com/{author}/status/{id}"),"published":date(p),"summary":"","details":"","images":[],"feeds":[],"reposted_by":[]}));
            if let Some(quote) = super::quoted::capture(p, &fragment, &selector) {
                let existing = &mut record["quote"];
                if existing.is_null() {
                    *existing = quote;
                } else if existing["id"] == quote["id"] {
                    if existing["avatar"].is_null() && quote["avatar"].is_string() {
                        existing["avatar"] = quote["avatar"].clone();
                    }
                    for key in ["text", "name"] {
                        if quote[key].as_str().unwrap_or("").len()
                            > existing[key].as_str().unwrap_or("").len()
                        {
                            existing[key] = quote[key].clone();
                        }
                    }
                    for image in quote["images"].as_array().into_iter().flatten() {
                        if !super::quoted::has_image(existing, image) {
                            existing["images"]
                                .as_array_mut()
                                .unwrap()
                                .push(image.clone());
                        }
                    }
                }
            }
            let kind = super::postlist::classify(p, summary);
            if kind == "Reply" || p["replying_to_status"].is_string() {
                record["is_reply"] = json!(true);
                if let Some(v) = p["replying_to_status"].as_str() {
                    record["parent_id"] = json!(v);
                }
            }
            if let Some(actor) = p["summary"]
                .as_str()
                .and_then(super::postlist::repost_actor)
            {
                let actors = record["reposted_by"].as_array_mut().unwrap();
                if !actors
                    .iter()
                    .any(|h| h.as_str().is_some_and(|s| s.eq_ignore_ascii_case(actor)))
                {
                    actors.push(json!(actor));
                }
            }
            let feed = scan["profile"].as_str().unwrap_or("").to_ascii_lowercase();
            record["types"][feed] = json!(kind);
            if record["type"].is_null()
                || kind == "Repost"
                || (record["type"] == "Post" && kind != "Post")
            {
                record["type"] = json!(kind);
            }
            if summary.len() > record["summary"].as_str().unwrap_or("").len() {
                record["summary"] = json!(summary)
            }
            if body.len() > record["details"].as_str().unwrap_or("").len() {
                record["details"] = json!(body)
            }
            let mut text = String::new();
            for para in fragment.root_element().child_elements() {
                if para.value().name() != "p" {
                    break;
                }
                if !text.is_empty() {
                    text.push_str("\n\n");
                }

                for node in para.descendants() {
                    match node.value() {
                        scraper::Node::Text(t) => text.push_str(t.text.trim_matches('\n')),
                        scraper::Node::Element(el) if el.name() == "br" => text.push('\n'),
                        _ => {}
                    }
                }
            }
            let text = p["text"].as_str().unwrap_or(text.trim());
            if text.len() > record["post_text"].as_str().unwrap_or("").len() {
                record["post_text"] = json!(text)
            }
            for link in fragment.select(&anchor) {
                let Some(im) = link.select(&selector).next().and_then(|e| e.attr("src")) else {
                    continue;
                };
                if !im.starts_with("https://pbs.twimg.com/card_img/") {
                    continue;
                }
                let url = link.attr("href").unwrap_or("");
                let caption = link
                    .select(&title)
                    .next()
                    .map(|e| e.text().collect::<String>())
                    .unwrap_or_default();
                record["link_preview"] = json!({"image":im,"url":url,"title":caption});
                break;
            }
            let meta = &profiles[author.to_lowercase()];
            for (key, raw, fallback) in [
                ("display_name", "name", "name"),
                ("avatar", "avatar_url", "avatar"),
            ] {
                if let Some(v) = p["author"][raw].as_str().or(meta[fallback].as_str()) {
                    record[key] = json!(v)
                }
            }
            if let Some(f) = scan["profile"].as_str() {
                feeds.insert(f.to_string());
            }
            let feeds = record["feeds"].as_array_mut().unwrap();
            if let Some(feed) = scan["profile"].as_str() {
                if !feeds
                    .iter()
                    .any(|s| s.as_str().is_some_and(|v| v.eq_ignore_ascii_case(feed)))
                {
                    feeds.push(json!(feed))
                }
            }
            let images = record["images"].as_array_mut().unwrap();
            let mut found = xa_scrape::rss_images(html, &selector);
            found.extend(xa_scrape::api_images(p));
            if let Some(extra) = p["images"].as_array() {
                found.extend(extra.iter().cloned())
            }
            for im in found {
                if let Some(prev) = images
                    .iter_mut()
                    .find(|x| x["url"] == im["url"] && x["kind"] == im["kind"])
                {
                    if im["alt"].as_str().is_some_and(|s| !s.is_empty()) {
                        prev["alt"] = im["alt"].clone()
                    }
                } else {
                    images.push(im)
                }
            }
        }
    }
    let mut posts: Vec<_> = posts.into_values().collect();
    for post in &mut posts {
        if super::reply::needed(post) {
            if let Some(parent) = post["id"]
                .as_str()
                .and_then(|id| super::reply::cached(root, id))
            {
                post["parent"] = parent;
            }
        }
        let quote = &mut post["quote"];
        if let Some(handle) = quote["author"].as_str() {
            if quote["avatar"].is_null() {
                if let Some(url) = profiles[handle.to_ascii_lowercase()]["avatar"]
                    .as_str()
                    .filter(|s| super::profiles::valid_avatar(s))
                {
                    quote["avatar"] = json!(url);
                }
            }
        }
    }
    posts.sort_by(|a, b| b["published"].as_str().cmp(&a["published"].as_str()));
    let mut coverage = vec![];
    let evidence = root.join("scans/history-evidence.json");
    if evidence.exists() {
        let d = read(&evidence)?;
        for acc in d["accounts"].as_array().into_iter().flatten() {
            let h = acc["handle"].as_str().unwrap_or("");
            let authored = || {
                posts.iter().filter(|p| {
                    p["author"]
                        .as_str()
                        .is_some_and(|a| a.eq_ignore_ascii_case(h))
                        && p["published"].as_str().is_some_and(|d| d.len() >= 10)
                })
            };
            let link = |p: &Value| json!({"url":p["url"],"date":p["published"]});
            let mut row = json!({"handle":h,"boundary":authored().find(|p|&p["published"].as_str().unwrap()[..10]<="2024-01-01").map(link)});
            if acc["account_existed_at_requested_start"] == false {
                row["created"] = json!({"url":acc["metadata_source"],"date":acc["created_at_utc"]});
                row["earliest"] = json!(authored().last().map(link))
            }
            coverage.push(row);
        }
    }
    let mut deleted = deleted_posts(root, &posts)?;
    deleted.retain(|p| !p["id"].as_str().is_some_and(|id| removed.contains(id)));
    let stats = super::collage::rank(root, &deleted, export)?;
    let mut authors = BTreeMap::new();
    for p in &posts {
        for actor in p["reposted_by"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !actor.eq_ignore_ascii_case(super::accounts::author(p)) {
                *authors.entry(actor.to_ascii_lowercase()).or_insert(0) += 1;
            }
        }
        *authors
            .entry(super::accounts::author(p).to_ascii_lowercase())
            .or_insert(0) += 1;
    }
    if export {
        let mut out = vec![];
        for p in &posts {
            for (i, im) in p["images"].as_array().unwrap().iter().enumerate() {
                let mut row = im.clone();
                for (k, v) in [
                    ("post_id", &p["id"]),
                    ("post_url", &p["url"]),
                    ("published", &p["published"]),
                    ("author", &p["author"]),
                ] {
                    row[k] = v.clone()
                }
                row["position"] = json!(i + 1);
                serde_json::to_writer(&mut out, &row)?;
                out.write_all(b"\n")?
            }
        }
        atomic(&root.join("post-images.jsonl"), &out)?;
    }
    posts.retain(|p| !super::accounts::hidden(&accounts, super::accounts::author(p)));
    coverage.retain(|p| !super::accounts::hidden(&accounts, p["handle"].as_str().unwrap_or("")));

    if export {
        let payload = serde_json::to_string(
            &json!({"posts":posts,"coverage":coverage,"deleted":deleted,"scanCount":files,"deletionStats":stats.iter().map(|row| json!({"handle":row.handle,"count":row.count,"pages":row.pages})).collect::<Vec<_>>()}),
        )?
        .replace('<', "\\u003c");
        atomic(
            &root.join("index.html"),
            include_str!("../../viewer.template.html")
                .replace("<!-- ARCHIVE_CLASS -->", border_class(root))
                .replace("<!-- ARCHIVE_DATA -->", &payload)
                .as_bytes(),
        )?;
    }
    Ok(Archive {
        posts,
        coverage,
        deleted,
        stats,
        authors,
        feeds: feeds.into_iter().collect(),
    })
}
fn deleted_posts(root: &Path, posts: &[Value]) -> Result<Vec<Value>> {
    let path = root.join("monitor-data/deletions.sqlite3");
    if !path.exists() {
        return Ok(vec![]);
    }
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('alert','post')",
        [],
        |r| r.get::<_, i64>(0),
    )? != 2
    {
        return Ok(vec![]);
    }
    let mut confirmed = std::collections::HashSet::<String>::new();
    if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='author_deletion')", [], |r| r.get::<_,bool>(0))? {
        let mut q = db.prepare("SELECT a.post_id FROM author_deletion d JOIN alert a ON a.id=d.alert_id WHERE a.cancelled=0")?;
        for id in q.query_map([], |r| r.get::<_,String>(0))? { confirmed.insert(id?); }
    }
    let historic = super::collage::legacy_evidence(root)?;
    let by_id: std::collections::HashMap<_, _> = posts
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let mut query=db.prepare("SELECT p.id,p.author,p.summary,max(a.observed) FROM alert a JOIN post p ON p.id=a.post_id WHERE a.cancelled=0 AND p.unavailable=1 GROUP BY p.id ORDER BY max(a.observed) DESC")?;
    let rows = query.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = vec![];
    for row in rows {
        let (id, author, summary, time) = row?;
        let mut p=by_id.get(id.as_str()).map(|v|(*v).clone()).unwrap_or_else(||json!({"id":id,"author":author,"summary":summary,"url":format!("https://x.com/{author}/status/{id}"),"published":"","images":[],"feeds":[]}));
        if p["published"].as_str().unwrap_or("").is_empty() {
            p["published"] = json!(date(&p));
        }
        p["author_deleted"] = json!(confirmed.contains(&id) || historic.get(&id).is_some_and(|t| *t >= time.saturating_sub(1)));
        p["observed"] = json!(Utc.timestamp_opt(time, 0).single().map(|d| d.to_rfc3339()));
        out.push(p)
    }
    Ok(out)
}
pub fn save(root: &Path, scan: &Value) -> Result<()> {
    let p = root.join("scans").join(format!(
        "rust-{}.json",
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    atomic(&p, &serde_json::to_vec(scan)?)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deleted_view_uses_active_observations_and_saved_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("monitor-data")).unwrap();
        let db = rusqlite::Connection::open(root.join("monitor-data/deletions.sqlite3")).unwrap();
        db.execute_batch("CREATE TABLE post(id TEXT,author TEXT,summary TEXT,unavailable INTEGER);CREATE TABLE alert(post_id TEXT,observed INTEGER,cancelled INTEGER);
            INSERT INTO post VALUES('1','sample','saved',1),('2','sample','restored',0),('3','sample','pending',0);
            INSERT INTO alert VALUES('1',1704067200,0),('2',1704067200,1);").unwrap();
        let data = load(root, false).unwrap();
        assert_eq!(data.deleted.len(), 1);
        assert_eq!(data.deleted[0]["summary"], "saved");
        assert_eq!(data.deleted[0]["observed"], "2024-01-01T00:00:00+00:00");
    }
    #[test]
    fn repost_credits_survive_feed_merge() {
        let dir = tempfile::tempdir().unwrap();
        for (feed, title) in [
            ("news", "hello"),
            ("a", "RT by @Alice: hello"),
            ("also_a", "Pinned: RT by @alice: hello"),
            ("b", "RT by @Bob: hello"),
        ] {
            save(
                dir.path(),
                &json!({"profile":feed,"posts":[{"id":"42","author":"news","summary":title}]}),
            )
            .unwrap();
        }
        let data = load(dir.path(), true).unwrap();
        let p = &data.posts[0];
        assert_eq!(p["author"], "news");
        assert_eq!(
            super::super::postlist::repost_label(p),
            "Reposted by @Alice, @Bob"
        );
        assert_eq!(super::super::postlist::kind(p, "news"), "Post");
    }
    #[test]
    fn archive_export_preserves_snapshot_membership_and_image() {
        let dir = tempfile::tempdir().unwrap();
        for feed in ["first", "second"] {
            let p = json!({"id":"20","author":"jack","published":"Tue, 21 Mar 2006 20:50:14 GMT","summary":"message","content_html":"<img src='https://pbs.twimg.com/media/test.jpg'>"});
            save(dir.path(), &json!({"profile":feed,"posts":[p]})).unwrap();
        }
        let data = load(dir.path(), true).unwrap();
        assert_eq!(data.posts.len(), 1);
        assert_eq!(data.posts[0]["feeds"].as_array().unwrap().len(), 2);
        assert_eq!(data.posts[0]["images"].as_array().unwrap().len(), 1);
        assert_eq!(
            fs::read_to_string(dir.path().join("post-images.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
}
