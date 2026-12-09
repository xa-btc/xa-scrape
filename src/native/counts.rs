use super::{scope, settings};
use anyhow::{Context, Result, ensure};
use chrono::{Months, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS account_total(handle TEXT PRIMARY KEY COLLATE NOCASE, account_id TEXT NOT NULL, total INTEGER NOT NULL, wall TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS count_source(handle TEXT PRIMARY KEY COLLATE NOCASE, provider TEXT NOT NULL, fetched INTEGER);
    CREATE TABLE IF NOT EXISTS count_drop(id INTEGER PRIMARY KEY, handle TEXT NOT NULL COLLATE NOCASE, previous INTEGER NOT NULL, current INTEGER NOT NULL, expected INTEGER NOT NULL, after_alert INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'checking', matched INTEGER NOT NULL DEFAULT 0, checked INTEGER NOT NULL DEFAULT 0, recommended TEXT NOT NULL, discord INTEGER DEFAULT 0, telegram INTEGER DEFAULT 0);
    CREATE UNIQUE INDEX IF NOT EXISTS active_count_drop ON count_drop(handle) WHERE state='checking';")?;
    Ok(())
}

pub struct ProfileCount {
    pub handle: String,
    identity: String,
    pub total: i64,
    pub provider: &'static str,
    fetched: Option<i64>,
}

fn parse_count(handle: &str, provider: &'static str, data: &Value) -> Result<ProfileCount> {
    let (user, field) = if provider == "FxTwitter v2" {
        (&data["user"], "statuses")
    } else if provider == "FxTwitter" {
        (&data["user"], "tweets")
    } else {
        (data, "tweet_count")
    };
    let canonical = user["screen_name"]
        .as_str()
        .filter(|s| s.eq_ignore_ascii_case(handle))
        .context("Account identity mismatch")?;
    ensure!(user["protected"] == false, "Public profile required");
    let identity = user["id"]
        .as_u64()
        .or_else(|| user["id"].as_str()?.parse().ok())
        .filter(|n| *n > 0)
        .context("Missing account ID")?
        .to_string();
    let total = user[field]
        .as_i64()
        .filter(|n| *n >= 0)
        .context("Missing post count")?;
    let fetched = if provider == "VxTwitter" {
        Some(
            user["fetched_on"]
                .as_i64()
                .filter(|n| *n > 0)
                .context("Missing observation time")?,
        )
    } else {
        None
    };
    Ok(ProfileCount {
        handle: canonical.into(),
        identity,
        total,
        provider,
        fetched,
    })
}

#[derive(Default)]
pub struct RateLimits {
    fx: bool,
    vx: bool,
}

pub struct SavedAccount {
    pub handle: String,
    id: String,
    provider: Option<String>,
}

pub fn saved_account(db: &Connection, handle: &str) -> Result<Option<SavedAccount>> {
    Ok(db.query_row(
        "SELECT a.handle,a.account_id,s.provider FROM account_total a LEFT JOIN count_source s ON s.handle=a.handle WHERE a.handle=? COLLATE NOCASE",
        [handle], |r| Ok(SavedAccount {handle:r.get(0)?, id:r.get(1)?, provider:r.get(2)?}),
    ).optional()?)
}

pub fn total(
    handle: &str,
    saved: Option<&SavedAccount>,
    limited: &mut RateLimits,
) -> Result<ProfileCount> {
    lookup(handle, saved, limited, |url| {
        let response = xa_scrape::HTTP
            .get(url)
            .send()
            .map_err(|e| e.without_url())?;
        let status = response.status();
        if status.is_success() {
            Ok((status.as_u16(), response.json()?))
        } else {
            Ok((status.as_u16(), Value::Null))
        }
    })
}

fn lookup(
    handle: &str,
    saved: Option<&SavedAccount>,
    limited: &mut RateLimits,
    mut fetch: impl FnMut(&str) -> Result<(u16, Value)>,
) -> Result<ProfileCount> {
    let mut routes = vec![(
        "FxTwitter",
        format!("https://api.fxtwitter.com/{handle}"),
        None,
    )];
    if let Some(id) = saved.map(|account| &account.id) {
        if id.parse::<u64>().is_ok() {
            routes.push((
                "FxTwitter v2",
                format!("https://api.fxtwitter.com/2/profile/id:{id}"),
                Some(id.as_str()),
            ));
        }
    }
    routes.push((
        "FxTwitter v2",
        format!("https://api.fxtwitter.com/2/profile/{handle}"),
        None,
    ));
    routes.push((
        "VxTwitter",
        format!("https://api.vxtwitter.com/{handle}"),
        None,
    ));
    if saved.and_then(|account| account.provider.as_deref()) == Some("FxTwitter v2") {
        routes.sort_by_key(|(provider, _, _)| *provider != "FxTwitter v2");
    }
    let mut failures = Vec::new();
    for (provider, url, expected_id) in routes {
        let blocked = if provider == "VxTwitter" {
            &mut limited.vx
        } else {
            &mut limited.fx
        };
        if *blocked {
            if !failures.iter().any(|s: &String| s.starts_with(provider)) {
                failures.push(format!("{provider} paused after HTTP 429"));
            }
            continue;
        }
        let result = (|| {
            let (status, data) = fetch(&url)?;
            if status == 429 {
                *blocked = true;
            }
            ensure!((200..300).contains(&status), "HTTP {status}");
            let profile = parse_count(handle, provider, &data)?;
            ensure!(
                expected_id.is_none_or(|id| id == profile.identity),
                "Account ID mismatch"
            );
            Ok::<_, anyhow::Error>(profile)
        })();
        match result {
            Ok(profile) => return Ok(profile),
            Err(e) => failures.push(format!("{provider} {e}")),
        }
    }
    anyhow::bail!("{}", failures.join(", "))
}

pub fn record(
    db: &mut Connection,
    profile: &ProfileCount,
    wall: &[String],
) -> Result<&'static str> {
    let handle = &profile.handle;
    let identity = &profile.identity;
    let total = profile.total;
    let tx = db.transaction()?;
    let (old_source, old_time): (String, Option<i64>) = tx
        .query_row(
            "SELECT provider,fetched FROM count_source WHERE handle=?",
            [handle],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or(("FxTwitter".into(), None));
    let last: Option<(String, i64, String)> = tx
        .query_row(
            "SELECT account_id,total,wall FROM account_total WHERE handle=?",
            [handle],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let mut outcome = "baseline saved";
    if let Some((old_id, old_total, old_wall)) = last {
        if &old_id != identity {
            tx.execute(
                "UPDATE count_drop SET state='superseded' WHERE handle=? AND state='checking'",
                [handle],
            )?;
        } else if old_source == profile.provider
            && profile.fetched.is_some()
            && profile.fetched <= old_time
        {
            return Ok("cached count, waiting for a newer observation");
        } else if old_source == profile.provider {
            outcome = "compared";
            if total < old_total {
                let old: HashSet<String> = serde_json::from_str(&old_wall)?;
                // Older entries may enter the bottom of the feed after a deletion.
                let latest = old
                    .iter()
                    .filter_map(|id| id.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0);
                let new_posts = wall
                    .iter()
                    .any(|id| id.parse::<u64>().is_ok_and(|n| n > latest));
                // A newly reposted older ID can also appear ahead of the previous wall.
                let new_wall_entry = wall
                    .iter()
                    .take_while(|id| !old.contains(*id))
                    .next()
                    .is_some()
                    && wall.iter().any(|id| old.contains(id));
                if !new_posts && !new_wall_entry {
                    let delta = old_total - total;
                    let date = Utc::now()
                        .date_naive()
                        .checked_sub_months(Months::new(6))
                        .unwrap()
                        .to_string();
                    tx.execute("INSERT INTO count_drop(handle,previous,current,expected,after_alert,recommended) VALUES(?,?,?,?,(SELECT COALESCE(MAX(id),0) FROM alert),?) ON CONFLICT(handle) WHERE state='checking' DO UPDATE SET current=excluded.current,expected=count_drop.expected+excluded.expected",params![handle,old_total,total,delta,date])?;
                    outcome = "decrease under investigation";
                }
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO count_source VALUES(?,?,?)",
        params![handle, profile.provider, profile.fetched],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO account_total VALUES(?,?,?,?)",
        params![handle, identity, total, serde_json::to_string(wall)?],
    )?;
    tx.commit()?;
    Ok(outcome)
}

pub struct Investigation {
    pub id: i64,
    pub expected: i64,
    pub after_alert: i64,
}
pub fn active(db: &Connection, handle: &str) -> Result<Option<Investigation>> {
    Ok(db
        .query_row(
            "SELECT id,expected,after_alert FROM count_drop WHERE handle=? AND state='checking'",
            [handle],
            |r| {
                Ok(Investigation {
                    id: r.get(0)?,
                    expected: r.get(1)?,
                    after_alert: r.get(2)?,
                })
            },
        )
        .optional()?)
}

impl Investigation {
    pub fn matches(&self, db: &Connection, handle: &str) -> Result<i64> {
        Ok(db.query_row("SELECT COUNT(DISTINCT p.id) FROM post p JOIN alert a ON a.post_id=p.id WHERE p.author=? COLLATE NOCASE AND a.id>? AND a.cancelled=0 AND p.unavailable=1",params![handle,self.after_alert],|r|r.get(0))?)
    }
    pub fn finish(
        &self,
        db: &Connection,
        matched: i64,
        checked: usize,
        inconclusive: bool,
    ) -> Result<()> {
        let state = if matched >= self.expected {
            "matched"
        } else if inconclusive {
            "checking"
        } else {
            "unmatched"
        };
        db.execute(
            "UPDATE count_drop SET state=?,matched=?,checked=? WHERE id=?",
            params![state, matched, checked, self.id],
        )?;
        Ok(())
    }
}

pub struct Notice {
    pub id: i64,
    pub handle: String,
    pub message: String,
    pub date: String,
    pub discord: bool,
    pub telegram: bool,
}
fn notices(db: &Connection) -> Result<Vec<Notice>> {
    let mut stmt=db.prepare("SELECT id,handle,previous,current,expected,matched,checked,recommended,discord,telegram FROM count_drop WHERE state='unmatched' ORDER BY id DESC")?;
    Ok(stmt.query_map([],|r|{
        let handle:String=r.get(1)?;
        let (before,after,expected,matched,checked):(i64,i64,i64,i64,i64)=(r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?);
        let date:String=r.get(7)?;
        let message=format!("Possible deletion at @{handle}. Post count was {before} when tracking began and is now {after}. Observed decreases total {expected}. Checked {checked} archived posts and confirmed {matched} newly unavailable. No archived match for the remaining decrease of {}. Suggested history start: {date} UTC.",expected-matched);
        Ok(Notice{id:r.get(0)?,handle,message,date,discord:r.get(8)?,telegram:r.get(9)?})
    })?.collect::<rusqlite::Result<_>>()?)
}
pub fn history(root: &Path) -> Vec<Notice> {
    Connection::open_with_flags(
        root.join("monitor-data/deletions.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()
    .and_then(|db| notices(&db).ok())
    .unwrap_or_default()
}
pub fn deliver(
    db: &Connection,
    handles: &[String],
    stop: &scope::Stop,
    log: &impl Fn(String),
) -> Result<()> {
    for notice in notices(db)? {
        if !handles
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&notice.handle))
        {
            continue;
        }
        for (service, sent) in [("discord", notice.discord), ("telegram", notice.telegram)] {
            stop.check()?;
            if sent
                || !settings::directory()
                    .join(format!("{service}.json"))
                    .is_file()
            {
                continue;
            }
            match settings::count_notice(service, &notice.message) {
                Ok(()) => {
                    db.execute(
                        &format!("UPDATE count_drop SET {service}=1 WHERE id=?"),
                        [notice.id],
                    )?;
                }
                Err(e) => log(format!("Count alert for @{} pending: {e}", notice.handle)),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn observe(
        db: &mut Connection,
        handle: &str,
        identity: &str,
        total: i64,
        wall: &[String],
    ) -> Result<bool> {
        Ok(record(
            db,
            &ProfileCount {
                handle: handle.into(),
                identity: identity.into(),
                total,
                provider: "FxTwitter",
                fetched: None,
            },
            wall,
        )? == "decrease under investigation")
    }
    #[test]
    fn previous_v2_source_uses_verified_id_first() {
        let saved = SavedAccount {
            handle: "Sample".into(),
            id: "42".into(),
            provider: Some("FxTwitter v2".into()),
        };
        let p = lookup("Sample",Some(&saved), &mut Default::default(), |url| {
            assert_eq!(url,"https://api.fxtwitter.com/2/profile/id:42");
            Ok((200,serde_json::json!({"user":{"screen_name":"Sample","id":"42","protected":false,"statuses":15}})))
        }).unwrap();
        assert_eq!(p.total, 15);
    }

    #[test]
    fn rate_limit_skips_both_fx_routes_but_keeps_vx_available() {
        let mut limit = RateLimits::default();
        let mut fx_calls = 0;
        for _ in 0..2 {
            let p = lookup("sample",None,&mut limit, |url| {
                if url.contains("api.fxtwitter") {
                    fx_calls+=1;
                    Ok((429,Value::Null))
                } else {
                    Ok((200,serde_json::json!({"screen_name":"Sample","id":"42","protected":false,"tweet_count":13,"fetched_on":300})))
                }
            }).unwrap();
            assert_eq!(p.provider, "VxTwitter");
        }
        assert_eq!(fx_calls, 1);
    }

    #[test]
    fn switching_provider_or_receiving_stale_count_cannot_trigger_alert() {
        let mut db = setup();
        observe(&mut db, "sample", "1", 50, &[]).unwrap();
        let mut p=parse_count("sample","VxTwitter",&serde_json::json!({"screen_name":"Sample","id":1,"protected":false,"tweet_count":48,"fetched_on":200})).unwrap();
        assert_eq!(record(&mut db, &p, &[]).unwrap(), "baseline saved");
        p.fetched = Some(199);
        p.total = 44;
        assert!(record(&mut db, &p, &[]).unwrap().starts_with("cached"));
        assert!(active(&db, "sample").unwrap().is_none());
        p.fetched = Some(205);
        assert_eq!(
            record(&mut db, &p, &[]).unwrap(),
            "decrease under investigation"
        );
        assert_eq!(active(&db, "sample").unwrap().unwrap().expected, 4);
    }
    fn setup() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE alert(id INTEGER PRIMARY KEY,post_id TEXT,cancelled INTEGER); CREATE TABLE post(id TEXT PRIMARY KEY,author TEXT,unavailable INTEGER);").unwrap();
        init(&db).unwrap();
        db
    }
    fn wall(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn count_requires_a_baseline_and_no_new_arrival() {
        let mut db = setup();
        let mut observe_wall =
            |count, ids: &[&str]| observe(&mut db, "sample", "1", count, &wall(ids)).unwrap();
        assert!(!observe_wall(20, &["55", "54"]));
        assert!(!observe_wall(18, &["56", "55"]));
        assert!(!observe_wall(17, &["44", "56"]));
        assert!(observe_wall(16, &["56", "40"]));
        assert!(!observe_wall(16, &["56", "40"]));
        assert_eq!(active(&db, "Sample").unwrap().unwrap().expected, 1);
        assert!(!observe(&mut db, "sample", "2", 2, &[]).unwrap());
        assert!(active(&db, "sample").unwrap().is_none());
    }
    #[test]
    fn exhaustion_and_partial_matches_are_scoped_to_the_account() {
        let mut db = setup();
        db.execute_batch("INSERT INTO post VALUES('1','sample',1),('2','sample',1),('3','other',1); INSERT INTO alert VALUES(1,'1',0);").unwrap();
        observe(&mut db, "sample", "1", 20, &wall(&["2"])).unwrap();
        observe(&mut db, "sample", "1", 18, &[]).unwrap();
        let case = active(&db, "sample").unwrap().unwrap();
        db.execute_batch("INSERT INTO alert VALUES(2,'2',0),(3,'3',0)")
            .unwrap();
        let matched = case.matches(&db, "sample").unwrap();
        assert_eq!(matched, 1);
        case.finish(&db, matched, 25, true).unwrap();
        assert!(notices(&db).unwrap().is_empty());
        case.finish(&db, matched, 25, false).unwrap();
        assert!(active(&db, "sample").unwrap().is_none());
        let notices = notices(&db).unwrap();
        assert_eq!(notices.len(), 1);
        assert!(notices[0].message.contains("remaining decrease of 1"));
        assert!(!observe(&mut db, "sample", "1", 18, &[]).unwrap());
    }
    #[test]
    fn empty_archive_and_fully_matched_drop_have_distinct_outcomes() {
        let mut db = setup();
        for handle in ["sample", "other"] {
            observe(&mut db, handle, "1", 3, &wall(&["9"])).unwrap();
            observe(&mut db, handle, "1", 2, &[]).unwrap();
        }
        active(&db, "sample")
            .unwrap()
            .unwrap()
            .finish(&db, 0, 0, false)
            .unwrap();
        active(&db, "other")
            .unwrap()
            .unwrap()
            .finish(&db, 1, 4, false)
            .unwrap();
        let notices = notices(&db).unwrap();
        assert_eq!(notices.len(), 1);
        assert!(notices[0].message.contains("Checked 0 archived posts"));
    }
}
