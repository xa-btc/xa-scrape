use super::{archive, counts, settings};
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::{collections::HashSet, path::Path, sync::mpsc, thread, time::Duration};
use xa_scrape::HTTP;
pub fn parse_handles(text: &str) -> Result<Vec<String>> {
    let mut out = Vec::<String>::new();
    for word in text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
    {
        let (name, post) = xa_scrape::target(word).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(post.is_none(), "Enter a profile rather than a post URL.");
        if !out.iter().any(|h| h.eq_ignore_ascii_case(&name)) {
            out.push(name)
        }
    }
    Ok(out)
}
pub fn legacy_watchlist(root: &Path) -> Result<Vec<String>> {
    let file = root.join("monitor-data/watchlist.json");
    if !file.exists() {
        return Ok(vec![]);
    }
    let handles: Vec<String> = serde_json::from_value(settings::read(&file)?)?;
    parse_handles(&handles.join(" "))
}
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    Visible,
    Missing,
    Deleted,
    Unknown,
}
fn probe(id: &str, stop: &super::scope::Stop) -> Seen {
    let syndication = HTTP
        .get("https://cdn.syndication.twimg.com/tweet-result")
        .query(&[("id", id), ("token", "1"), ("lang", "en")])
        .send()
        .ok();
    let absent = syndication
        .as_ref()
        .is_some_and(|r| r.status().as_u16() == 404);
    if let Some(data) = syndication
        .filter(|r| r.status().is_success())
        .and_then(|r| r.json::<Value>().ok())
    {
        let verdict = syndication_result(id, &data);
        if verdict != Seen::Unknown || data["__typename"] == "TweetTombstone" {
            return verdict;
        }
    }
    if stop.requested() {
        return Seen::Unknown;
    }
    let Ok(resp) = HTTP
        .get(format!("https://api.fxtwitter.com/status/{id}"))
        .send()
    else {
        return Seen::Unknown;
    };
    let code = resp.status();
    let Ok(data) = resp.json::<Value>() else {
        return Seen::Unknown;
    };
    if code.is_success() && data["tweet"]["id"].as_str() == Some(id) {
        Seen::Visible
    } else if absent && code.as_u16() == 404 && data["message"] == "NOT_FOUND" {
        Seen::Missing
    } else {
        Seen::Unknown
    }
}

fn syndication_result(id: &str, data: &Value) -> Seen {
    if data["__typename"] == "TweetTombstone" {
        let message = data
            .pointer("/tombstone/text/text")
            .and_then(Value::as_str)
            .unwrap_or("");
        if message == "This post was deleted by the post author."
            || message == "This post was deleted by the post author. Learn more"
        {
            return Seen::Deleted;
        }
    } else if data["id_str"].as_str() == Some(id) {
        return Seen::Visible;
    }
    Seen::Unknown
}

fn remember(
    db: &Connection,
    snapshot: &Value,
    root: &Path,
    captured: &mut HashSet<String>,
    removed: &std::collections::BTreeSet<String>,
) -> Result<()> {
    let mut stmt = db.prepare_cached("INSERT INTO post(id,author,summary,seen) VALUES(?,?,?,0) ON CONFLICT(id) DO UPDATE SET seen=0 WHERE post.seen IS NULL")?;
    let mut add = |p: &Value| -> Result<()> {
        if let Some(id) = p["id"].as_str() {
            let author = super::accounts::author(p);
            if !author.is_empty() && !removed.contains(id) && captured.insert(id.into()) {
                stmt.execute(params![
                    id,
                    author,
                    p["summary"].as_str().or(p["text"].as_str()).unwrap_or("")
                ])?;
            }
        }
        Ok(())
    };
    let images = scraper::Selector::parse("img[src]").unwrap();
    for p in snapshot["posts"].as_array().into_iter().flatten() {
        add(p)?;
        let html = scraper::Html::parse_fragment(p["content_html"].as_str().unwrap_or(""));
        if let Some(q) = super::quoted::capture(p, &html, &images) {
            add(&q)?;
        }
        if let Some(parent) = p["id"]
            .as_str()
            .and_then(|id| super::reply::cached(root, id))
        {
            add(&parent)?;
        }
    }
    Ok(())
}
fn inventory(root: &Path, stop: &super::scope::Stop) -> Result<(Connection, HashSet<String>)> {
    let removed = super::accounts::removed(root)?;
    let mut db = Connection::open(root.join("monitor-data/deletions.sqlite3"))?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch("PRAGMA journal_mode=WAL;
    CREATE TABLE IF NOT EXISTS author_deletion(alert_id INTEGER PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS post(id TEXT PRIMARY KEY,author TEXT NOT NULL,summary TEXT NOT NULL,seen INTEGER,first_missing INTEGER,last_check INTEGER,unavailable INTEGER DEFAULT 0);
    CREATE TABLE IF NOT EXISTS alert(id INTEGER PRIMARY KEY,post_id TEXT NOT NULL,observed INTEGER NOT NULL,sent INTEGER,cancelled INTEGER DEFAULT 0,telegram_sent INTEGER,UNIQUE(post_id,observed));")?;
    if !db
        .prepare("SELECT telegram_sent FROM alert LIMIT 0")
        .is_ok()
    {
        db.execute_batch("ALTER TABLE alert ADD COLUMN telegram_sent INTEGER")?
    }
    counts::init(&db)?;
    let tx = db.transaction()?;
    let mut captured = HashSet::<String>::new();
    for p in archive::snapshots(root)? {
        stop.check()?;
        let mut snapshot = settings::read(&p)?;
        super::accounts::exclude(&mut snapshot, &removed);
        remember(&tx, &snapshot, root, &mut captured, &removed)?;
    }
    tx.commit()?;
    Ok((db, captured))
}

pub(super) fn scan_lock(root: &Path) -> Result<std::fs::File> {
    let directory = root.join("monitor-data");
    std::fs::create_dir_all(&directory)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("scan.lock"))?;
    lock.try_lock()
        .context("Another archive check is in progress")?;
    Ok(lock)
}

// A fixed collection date also bounds deletion probes. Rolling collection keeps the full archive audit.
fn within_saved_range(root: &Path) -> Result<impl Fn(&str) -> bool> {
    let path = root.join("monitor-data/collection.json");
    let mut since = None;
    if path.try_exists()? {
        let settings = settings::read(&path)?;
        if let Some(fixed) = settings["since"].as_str().filter(|s| !s.is_empty()) {
            since = Some(super::scope::cutoff(fixed, Utc::now().date_naive())?);
        }
    }
    Ok(move |id: &str| {
        since.is_none_or(|start| super::scope::id_date(id).is_some_and(|date| date >= start))
    })
}

pub fn audit(root: &Path, log: impl Fn(String)) -> Result<()> {
    let _lock = scan_lock(root)?;
    let stop = super::scope::Stop::default();
    let eligible = within_saved_range(root)?;
    let (mut db, captured) = inventory(root, &stop)?;
    let ids = db
        .prepare("SELECT id,author FROM post ORDER BY length(id) DESC,id DESC")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let ids: Vec<_> = ids
        .into_iter()
        .filter(|(id, _)| captured.contains(id) && eligible(id))
        .collect();
    let mut counts = [0; 3];
    log(format!("Auditing {} unique captured posts", ids.len()));
    check_batch(
        &mut db,
        &ids,
        &stop,
        &log,
        &mut HashSet::new(),
        &mut HashSet::new(),
        &mut counts,
    )?;
    log(format!(
        "Completed {} checks | {} visible | {} missing (including explicit deletions) | {} inconclusive",
        ids.len(),
        counts[0],
        counts[1],
        counts[2]
    ));
    Ok(())
}

pub fn cycle(
    root: &Path,
    since: chrono::NaiveDate,
    stop: &super::scope::Stop,
    log: impl Fn(String),
) -> Result<()> {
    run(root, since, stop, false, None, log)
}

pub fn audit_accounts(
    root: &Path,
    selected: Option<Vec<String>>,
    log: impl Fn(String),
) -> Result<()> {
    let config = settings::read(&root.join("monitor-data/collection.json"))?;
    let since = super::scope::cutoff(
        config["since"].as_str().unwrap_or(""),
        Utc::now().date_naive(),
    )?;
    run(root, since, &Default::default(), true, selected, log)
}

fn run(
    root: &Path,
    since: chrono::NaiveDate,
    stop: &super::scope::Stop,
    accounts_only: bool,
    selected: Option<Vec<String>>,
    log: impl Fn(String),
) -> Result<()> {
    stop.check()?;
    let handles = match selected {
        Some(handles) => handles,
        None => super::accounts::enabled(&super::accounts::load(root)?),
    };
    let removed = super::accounts::removed(root)?;
    if handles.is_empty() {
        log("Add a profile in Scan to start hourly checks.".into());
        return Ok(());
    }
    let _lock = scan_lock(root)?;
    for handle in &handles {
        stop.check()?;
        if let Err(e) = super::profiles::enrich(root, [handle.as_str()]) {
            log(format!("Profile metadata: {e}"));
        }
    }
    let eligible = within_saved_range(root)?;
    let (mut db, mut captured) = inventory(root, stop)?;
    let mut account_checks = 0;
    let mut limited = counts::RateLimits::default();
    let mut queue: std::collections::VecDeque<_> = handles
        .iter()
        .map(|h| (h, false, None::<counts::ProfileCount>, None::<Value>))
        .collect();
    while let Some((h, retry, saved_count, saved_wall)) = queue.pop_front() {
        stop.check()?;
        let saved = counts::saved_account(&db, h)?;
        let hint = saved_wall
            .as_ref()
            .and_then(|wall| wall["canonical_handle"].as_str())
            .or_else(|| saved.as_ref().map(|a| a.handle.as_str()))
            .unwrap_or(h)
            .to_owned();
        let profile = match saved_count {
            Some(p) => Ok(p),
            None => counts::total(&hint, saved.as_ref(), &mut limited),
        };
        let name = profile.as_ref().map(|p| p.handle.as_str()).unwrap_or(&hint);
        let wall = match saved_wall {
            Some(snapshot) => Ok(snapshot),
            None => xa_scrape::monitor_wall(name).or_else(|error| {
                if name == h {
                    Err(error)
                } else {
                    xa_scrape::monitor_wall(h).map_err(|e| format!("{name}: {error}, {h}: {e}"))
                }
            }),
        };
        if !retry && (profile.is_err() || wall.is_err()) {
            let failed = match (profile.is_err(), wall.is_err()) {
                (true, true) => "account count and RSS feed",
                (true, false) => "account count",
                _ => "RSS feed",
            };
            log(format!("@{h}: retrying {failed} after the first pass"));
            queue.push_back((h, true, profile.ok(), wall.ok()));
            continue;
        }
        if let Err(e) = &profile {
            log(format!("@{h}: account count unavailable after retry: {e}"));
        }
        let feed_handle = name.to_owned();
        let mut capture = |db: &Connection, s: &mut Value| -> Result<bool> {
            super::accounts::exclude(s, &removed);
            super::scope::filter(s, since);

            let fresh = s["posts"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|p| p["id"].as_str().is_some_and(|id| !captured.contains(id)));
            if fresh {
                archive::save(root, s)?;
            }
            remember(db, s, root, &mut captured, &removed)?;
            super::render::warm_cache(root, s, stop);
            Ok(fresh)
        };
        match wall {
            Ok(mut s) => {
                stop.check()?;
                let wall: Vec<String> = s["posts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p["id"].as_str().map(str::to_owned))
                    .collect();
                if let Ok(profile) = profile {
                    let outcome = counts::record(&mut db, &profile, &wall)?;
                    account_checks += 1;
                    log(format!(
                        "@{}: {} posts ({}), {outcome}",
                        profile.handle, profile.total, profile.provider
                    ));
                }
                capture(&db, &mut s)?;
            }
            Err(e) => log(format!(
                "@{h}: wall RSS unavailable, count comparison skipped: {e}"
            )),
        }
        // Read past the timeline even when the first replies page overlaps it completely.
        let mut cursor = None;
        let mut cursors = HashSet::new();
        for page in 0..3 {
            stop.check()?;
            let (mut snapshot, next) =
                match xa_scrape::monitor_replies(&feed_handle, cursor.as_ref()) {
                    Ok(page) => page,
                    Err(e) => {
                        log(format!(
                            "@{h}: replies feed page {} unavailable: {e}",
                            page + 1
                        ));
                        break;
                    }
                };
            let fresh = capture(&db, &mut snapshot)?;
            if page > 0 && !fresh {
                break;
            }
            let Some(next) = next.filter(|v| cursors.insert(v.clone())) else {
                break;
            };
            cursor = Some(next);
        }
    }
    if accounts_only {
        log(format!(
            "Account counts recorded {account_checks}/{}",
            handles.len()
        ));
        return Ok(());
    }
    let all: Vec<(String, String)> = db
        .prepare("SELECT id,author FROM post ORDER BY length(id) DESC,id DESC")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut visible = HashSet::new();
    let mut missing = HashSet::new();
    let mut counts = [0usize; 3];
    for handle in &handles {
        stop.check()?;
        let ids: Vec<_> = all
            .iter()
            .filter(|(id, author)| {
                author.eq_ignore_ascii_case(handle) && captured.contains(id) && eligible(id)
            })
            .cloned()
            .collect();
        log(format!("@{handle}: checking {} archived posts", ids.len()));
        let pending = check_batch(
            &mut db,
            &ids,
            stop,
            &log,
            &mut visible,
            &mut missing,
            &mut counts,
        )?;
        if let Some(case) = counts::active(&db, handle)? {
            case.finish(&db, case.matches(&db, handle)?, ids.len(), pending)?;
        }
    }
    counts::deliver(&db, &handles, stop, &log)?;
    let total: usize = counts.iter().sum();
    stop.check()?;
    for (service, column) in [("discord", "sent"), ("telegram", "telegram_sent")] {
        if !settings::directory()
            .join(format!("{service}.json"))
            .exists()
        {
            continue;
        }
        let mut stmt=db.prepare(&format!("SELECT a.id,p.id,p.author,p.summary FROM alert a JOIN post p ON p.id=a.post_id WHERE a.cancelled=0 AND a.{column} IS NULL ORDER BY a.id"))?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut archived = None;
        for row in rows {
            stop.check()?;
            let (a, id, author, text) = row?;
            if !missing.contains(&id) || !visible.contains(&author.to_lowercase()) {
                continue;
            }
            let delivery = (|| -> Result<()> {
                let photo = if service == "telegram" {
                    if archived.is_none() {
                        archived = Some(archive::load(root, false)?.deleted);
                    }
                    let post = archived
                        .as_ref()
                        .and_then(|posts| posts.iter().find(|p| p["id"] == id))
                        .context("Missing archived post")?;
                    Some(super::render::telegram_png(super::render::png(
                        root, post, true,
                    )?)?)
                } else {
                    None
                };
                stop.check()?;
                settings::notify(service, &author, &id, &text, photo)
            })();
            if let Err(e) = delivery {
                log(format!("{service} delivery pending for {id}: {e}"));
                continue;
            }
            db.execute(
                &format!("UPDATE alert SET {column}=? WHERE id=?"),
                params![Utc::now().timestamp(), a],
            )
            .context("Saving receipt")?;
        }
    }
    log(format!(
        "Account counts available {account_checks}/{} | Completed {total} post checks | {} visible | {} missing | {} inconclusive",
        handles.len(),
        counts[0],
        counts[1],
        counts[2]
    ));
    Ok(())
}

fn check_batch(
    db: &mut Connection,
    ids: &[(String, String)],
    stop: &super::scope::Stop,
    log: &impl Fn(String),
    visible: &mut HashSet<String>,
    missing: &mut HashSet<String>,
    counts: &mut [usize; 3],
) -> Result<bool> {
    if ids.is_empty() {
        return Ok(false);
    }
    let mut inconclusive = false;
    thread::scope(|scope| -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(32);
        for lane in 0..4 {
            let tx = tx.clone();

            scope.spawn(move || {
                for (id, a) in ids.iter().skip(lane).step_by(4) {
                    if stop.requested() || tx.send((id, a, probe(id, stop))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (i, (id, author, result)) in rx.into_iter().enumerate() {
            let tr = db.transaction()?;
            let now = Utc::now().timestamp();
            match result {
                Seen::Visible => {
                    counts[0] += 1;
                    visible.insert(author.to_lowercase());
                    tr.execute("UPDATE post SET seen=?1,last_check=?1,first_missing=NULL,unavailable=0 WHERE id=?2",params![now,id])?;
                    tr.execute(
                        "UPDATE alert SET cancelled=1 WHERE post_id=? AND cancelled=0",
                        [id],
                    )?;
                }
                Seen::Missing | Seen::Deleted => {
                    log(format!(
                        "@{author}/{id}: {}",
                        if result == Seen::Deleted {
                            "author-deleted tombstone"
                        } else {
                            "unavailable from both providers"
                        }
                    ));
                    counts[1] += 1;
                    missing.insert(id.clone());
                    let changed=tr.execute("UPDATE post SET unavailable=1 WHERE id=? AND seen IS NOT NULL AND unavailable=0 AND (? OR first_missing<=?)",params![id,result == Seen::Deleted,now-3540])?;
                    if changed > 0 {
                        tr.execute(
                            "INSERT OR IGNORE INTO alert(post_id,observed) VALUES(?,?)",
                            params![id, now],
                        )?;
                    }
                    if result == Seen::Deleted {
                        tr.execute("INSERT OR IGNORE INTO author_deletion SELECT id FROM alert WHERE post_id=? AND cancelled=0", [id])?;
                    }
                    if tr.query_row("SELECT unavailable=0 FROM post WHERE id=?", [id], |r| {
                        r.get::<_, bool>(0)
                    })? {
                        inconclusive = true;
                    }
                    tr.execute("UPDATE post SET last_check=?1,first_missing=CASE WHEN seen IS NOT NULL THEN COALESCE(first_missing,?1) END WHERE id=?2",params![now,id])?;
                }
                Seen::Unknown => {
                    log(format!("@{author}/{id}: inconclusive"));
                    inconclusive = true;
                    counts[2] += 1;
                    tr.execute("UPDATE post SET last_check=?,first_missing=CASE WHEN unavailable=0 THEN NULL ELSE first_missing END WHERE id=?",params![now,id])?;
                }
            }
            tr.commit()?;
            if (i + 1) % 100 == 0 {
                log(format!(
                    "Checked {}/{} | {} visible | {} missing | {} inconclusive",
                    i + 1,
                    ids.len(),
                    counts[0],
                    counts[1],
                    counts[2]
                ));
            }
        }
        Ok(())
    })?;
    stop.check()?;
    Ok(inconclusive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fixed_date_includes_midnight_and_excludes_the_previous_millisecond() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("monitor-data");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("collection.json"), br#"{"since":"2025-01-01"}"#).unwrap();
        let eligible = within_saved_range(tmp.path()).unwrap();
        let first = (1735689600000u64 - 1288834974657) << 22;
        assert!(eligible(&first.to_string()));
        assert!(!eligible(&(first - 1).to_string()));
    }

    #[test]
    fn explicit_author_notice_is_distinct_from_other_tombstones_and_mismatched_ids() {
        let mut result = json!({"__typename":"TweetTombstone","tombstone":{"text":{"text":"This post was deleted by the post author. Learn more"}}});
        assert!(syndication_result("123", &result) == Seen::Deleted);
        result["tombstone"]["text"]["text"] = json!("This post is unavailable.");
        assert!(syndication_result("123", &result) == Seen::Unknown);
        assert!(syndication_result("123", &json!({"id_str":"321"})) == Seen::Unknown);
        assert!(syndication_result("123", &json!({"id_str":"123"})) == Seen::Visible);
    }

    #[test]
    fn inventory_indexes_quotes_from_rss_once_even_without_an_account_count() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("scans")).unwrap();
        std::fs::create_dir(root.join("monitor-data")).unwrap();
        let post = json!({"id":"456","author":"outer","content_html":"<blockquote><p>Saved quote</p><footer><cite><a href='https://x.com/inner/status/123'>source</a></cite></footer></blockquote>"});
        let scan = json!({"posts":[post,post]});
        std::fs::write(root.join("scans/feed.json"), scan.to_string()).unwrap();
        let (db, ids) = inventory(root, &Default::default()).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(
            db.query_row(
                "SELECT summary FROM post WHERE id='123' AND author='inner'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "Saved quote"
        );
    }
}
