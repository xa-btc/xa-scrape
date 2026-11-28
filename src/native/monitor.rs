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
    Unknown,
}
fn probe(id: &str, stop: &super::scope::Stop) -> Seen {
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
        return Seen::Visible;
    }
    if code.as_u16() != 404 || data["message"] != "NOT_FOUND" {
        return Seen::Unknown;
    }
    if stop.requested() {
        return Seen::Unknown;
    }
    let Ok(r) = HTTP
        .get("https://cdn.syndication.twimg.com/tweet-result")
        .query(&[("id", id), ("token", "1")])
        .send()
    else {
        return Seen::Unknown;
    };
    if r.status().as_u16() == 404 {
        return Seen::Missing;
    }
    if r.status().is_success()
        && r.json::<Value>()
            .ok()
            .is_some_and(|d| d["id_str"].as_str() == Some(id))
    {
        Seen::Visible
    } else {
        Seen::Unknown
    }
}
fn remember(db: &Connection, snapshot: &Value, handles: &[String]) -> Result<()> {
    let mut stmt =
        db.prepare_cached("INSERT INTO post(id,author,summary,seen) VALUES(?,?,?,0) ON CONFLICT(id) DO UPDATE SET seen=0 WHERE post.seen IS NULL")?;
    for p in snapshot["posts"].as_array().into_iter().flatten() {
        let author = p["author"]
            .as_str()
            .or(p["author"]["screen_name"].as_str())
            .unwrap_or("");
        if handles.iter().any(|h| h.eq_ignore_ascii_case(author)) {
            if let Some(id) = p["id"].as_str() {
                stmt.execute(params![
                    id,
                    author,
                    p["summary"].as_str().or(p["text"].as_str()).unwrap_or("")
                ])?;
            }
        }
    }
    Ok(())
}
pub fn cycle(
    root: &Path,
    since: chrono::NaiveDate,
    stop: &super::scope::Stop,
    log: impl Fn(String),
) -> Result<()> {
    stop.check()?;
    let handles = super::accounts::enabled(&super::accounts::load(root)?);
    let removed = super::accounts::removed(root)?;
    if handles.is_empty() {
        log("Add a profile in Scan to start hourly checks.".into());
        return Ok(());
    }
    for handle in &handles {
        stop.check()?;
        if let Err(e) = super::profiles::enrich(root, [handle.as_str()]) {
            log(format!("Profile metadata: {e}"));
        }
    }
    let mut db = Connection::open(root.join("monitor-data/deletions.sqlite3"))?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch("PRAGMA journal_mode=WAL;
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
        remember(&tx, &snapshot, &handles)?;
        for item in snapshot["posts"].as_array().into_iter().flatten() {
            if let Some(id) = item["id"].as_str() {
                captured.insert(id.into());
            }
        }
    }
    tx.commit()?;
    let mut account_checks = 0;
    for h in &handles {
        stop.check()?;
        let profile = counts::total(h);
        let name = profile.as_ref().map(|p| p.handle.as_str()).unwrap_or(h);
        if let Err(e) = &profile {
            log(format!("@{h}: account count unavailable: {e}"));
        }
        let wall = xa_scrape::monitor_wall(name).or_else(|error| {
            if name == h {
                Err(error)
            } else {
                xa_scrape::monitor_wall(h).map_err(|e| format!("{name}: {error}, {h}: {e}"))
            }
        });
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
                super::accounts::exclude(&mut s, &removed);
                super::scope::filter(&mut s, since);
                remember(&db, &s, &handles)?;
                if s["posts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["id"].as_str().is_some_and(|id| !captured.contains(id)))
                {
                    archive::save(root, &s)?;
                    captured.extend(
                        s["posts"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p["id"].as_str().map(str::to_owned)),
                    );
                }
                super::render::warm_cache(root, &s, stop);
            }
            Err(e) => log(format!(
                "@{h}: wall RSS unavailable, count comparison skipped: {e}"
            )),
        }
    }
    let all: Vec<(String, String)> = db
        .prepare("SELECT id,author FROM post ORDER BY length(id) DESC,id DESC")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let recent = super::scope::cutoff("", Utc::now().date_naive())?;
    let mut visible = HashSet::new();
    let mut missing = HashSet::new();
    let mut counts = [0usize; 3];
    let discord_enabled = settings::directory().join("discord.json").is_file();
    let telegram_enabled = settings::directory().join("telegram.json").is_file();
    let mut ordered = handles
        .iter()
        .map(|h| Ok((counts::active(&db, h)?, h)))
        .collect::<Result<Vec<_>>>()?;
    ordered.sort_by_key(|(case, _)| case.is_none());
    for (case, handle) in ordered {
        stop.check()?;
        let (recent_ids, older): (Vec<_>, Vec<_>) = all
            .iter()
            .filter(|(id, a)| {
                a.eq_ignore_ascii_case(handle) && captured.contains(id) && !removed.contains(id)
            })
            .cloned()
            .partition(|(id, _)| super::scope::id_date(id).is_some_and(|d| d >= recent));
        log(format!(
            "@{handle}: checking {} recent archived posts",
            recent_ids.len()
        ));
        let mut checked = recent_ids.len();
        let mut pending = check_batch(
            &mut db,
            &recent_ids,
            stop,
            &log,
            &mut visible,
            &mut missing,
            &mut counts,
        )?;
        if let Some(case) = case {
            let mut matched = case.matches(&db, handle)?;
            if matched < case.expected && !older.is_empty() {
                log(format!(
                    "@{handle}: searching {} older archived posts",
                    older.len()
                ));
                for chunk in older.chunks(64) {
                    stop.check()?;
                    pending |= check_batch(
                        &mut db,
                        chunk,
                        stop,
                        &log,
                        &mut visible,
                        &mut missing,
                        &mut counts,
                    )?;
                    checked += chunk.len();
                    matched = case.matches(&db, handle)?;
                    if matched >= case.expected {
                        break;
                    }
                }
            }
            stop.check()?;
            case.finish(&db, matched, checked, pending)?;
            if matched < case.expected && !pending {
                log(format!(
                    "@{handle}: archive search complete. Count decrease has no full archived match."
                ));
            } else if matched < case.expected {
                log(format!("@{handle}: awaiting conclusive repeat checks."));
            }
        } else {
            // Continue confirmation and delivery for older missing posts after a case closes.
            let retry:HashSet<String>=db.prepare("SELECT p.id FROM post p WHERE p.author=? COLLATE NOCASE AND (p.first_missing IS NOT NULL AND p.unavailable=0 OR EXISTS(SELECT 1 FROM alert a WHERE a.post_id=p.id AND a.cancelled=0 AND ((? AND a.sent IS NULL) OR (? AND a.telegram_sent IS NULL))))")?.query_map(params![handle,discord_enabled,telegram_enabled],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let ids: Vec<_> = older
                .into_iter()
                .filter(|(id, _)| retry.contains(id))
                .collect();
            check_batch(
                &mut db,
                &ids,
                stop,
                &log,
                &mut visible,
                &mut missing,
                &mut counts,
            )?;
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
                        root, post, false,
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
        let mut tr = db.transaction()?;
        for (i, (id, author, result)) in rx.into_iter().enumerate() {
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
                Seen::Missing => {
                    counts[1] += 1;
                    missing.insert(id.clone());
                    let changed=tr.execute("UPDATE post SET unavailable=1 WHERE id=? AND seen IS NOT NULL AND unavailable=0 AND first_missing<=?",params![id,now-3540])?;
                    if changed > 0 {
                        tr.execute(
                            "INSERT OR IGNORE INTO alert(post_id,observed) VALUES(?,?)",
                            params![id, now],
                        )?;
                    }
                    if tr.query_row("SELECT unavailable=0 FROM post WHERE id=?", [id], |r| {
                        r.get::<_, bool>(0)
                    })? {
                        inconclusive = true;
                    }
                    tr.execute("UPDATE post SET last_check=?1,first_missing=CASE WHEN seen IS NOT NULL THEN COALESCE(first_missing,?1) END WHERE id=?2",params![now,id])?;
                }
                Seen::Unknown => {
                    inconclusive = true;
                    counts[2] += 1;
                    tr.execute("UPDATE post SET last_check=?,first_missing=CASE WHEN unavailable=0 THEN NULL ELSE first_missing END WHERE id=?",params![now,id])?;
                }
            }
            if (i + 1) % 100 == 0 {
                tr.commit()?;
                tr = db.transaction()?;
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
        tr.commit()?;
        Ok(())
    })?;
    stop.check()?;
    Ok(inconclusive)
}
