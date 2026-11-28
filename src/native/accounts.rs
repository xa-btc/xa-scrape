use super::{archive, monitor, settings};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
pub type Accounts = BTreeMap<String, Value>;
pub fn load(root: &Path) -> Result<Accounts> {
    let path = root.join("monitor-data/accounts.json");
    if path.exists() {
        return Ok(serde_json::from_value(settings::read(&path)?)?);
    }
    let mut rows = Accounts::new();
    for handle in monitor::legacy_watchlist(root)? {
        rows.insert(handle.to_ascii_lowercase(), json!({"watch":true}));
    }
    Ok(rows)
}
pub fn save(root: &Path, rows: &Accounts) -> Result<()> {
    settings::atomic(
        &root.join("monitor-data/accounts.json"),
        &serde_json::to_vec_pretty(rows)?,
    )
}
pub fn enabled(rows: &Accounts) -> Vec<String> {
    rows.iter()
        .filter(|(_, s)| s["watch"] == true)
        .map(|(h, _)| h.clone())
        .collect()
}
pub fn author(p: &Value) -> &str {
    p["author"]
        .as_str()
        .or(p["author"]["screen_name"].as_str())
        .unwrap_or("")
}
pub fn hidden(rows: &Accounts, name: &str) -> bool {
    rows.get(&name.to_ascii_lowercase())
        .is_some_and(|s| s["hidden"] == true)
}
pub fn removed(root: &Path) -> Result<BTreeSet<String>> {
    let path = root.join("monitor-data/removed-posts.json");
    if !path.exists() {
        return Ok(Default::default());
    }
    Ok(serde_json::from_value(settings::read(&path)?)?)
}
pub type RemovedReposts = BTreeMap<String, BTreeSet<String>>;
pub fn removed_reposts(root: &Path) -> Result<RemovedReposts> {
    let path = root.join("monitor-data/removed-reposts.json");
    if !path.try_exists()? {
        return Ok(Default::default());
    }
    Ok(serde_json::from_value(settings::read(&path)?)?)
}
pub fn actor(p: &Value) -> Option<&str> {
    p["summary"]
        .as_str()
        .and_then(super::postlist::repost_actor)
}
pub fn excluded_repost(p: &Value, removed: &RemovedReposts) -> bool {
    actor(p)
        .and_then(|h| removed.get(&h.to_ascii_lowercase()))
        .is_some_and(|ids| p["id"].as_str().is_some_and(|id| ids.contains(id)))
}
pub fn exclude(scan: &mut Value, ids: &BTreeSet<String>) {
    if let Some(posts) = scan["posts"].as_array_mut() {
        posts.retain(|p| !p["id"].as_str().is_some_and(|id| ids.contains(id)));
        scan["count"] = json!(posts.len());
    }
}
pub fn purge(root: &Path, name: &str) -> Result<()> {
    let _guard = archive::ARCHIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut ids = removed(root)?;
    let mut reposts = removed_reposts(root)?;
    let target = reposts.entry(name.to_ascii_lowercase()).or_default();
    let paths = archive::snapshots(root)?;
    let mut files = Vec::new();
    for path in paths {
        let scan = settings::read(&path)?;
        if let Some(posts) = scan["posts"].as_array() {
            if posts.iter().any(|p| {
                author(p).eq_ignore_ascii_case(name)
                    || actor(p).is_some_and(|h| h.eq_ignore_ascii_case(name))
            }) {
                target.extend(
                    posts
                        .iter()
                        .filter(|p| actor(p).is_some_and(|h| h.eq_ignore_ascii_case(name)))
                        .filter_map(|p| p["id"].as_str().map(str::to_owned)),
                );
                ids.extend(
                    posts
                        .iter()
                        .filter(|p| author(p).eq_ignore_ascii_case(name))
                        .filter_map(|p| p["id"].as_str().map(str::to_owned)),
                );
                files.push((path, scan));
            }
        }
    }
    let path = root.join("monitor-data/deletions.sqlite3");
    let mut db = if path.exists() {
        Some(rusqlite::Connection::open(path)?)
    } else {
        None
    };
    let tx = db.as_mut().map(|db| db.transaction()).transpose()?;
    if let Some(tx) = &tx {
        let mut q = tx.prepare("SELECT id FROM post WHERE author=? COLLATE NOCASE")?;
        for row in q.query_map([name], |r| r.get::<_, String>(0))? {
            ids.insert(row?);
        }
        tx.execute("DELETE FROM alert WHERE post_id IN (SELECT id FROM post WHERE author=? COLLATE NOCASE)",[name])?;
        tx.execute("DELETE FROM post WHERE author=? COLLATE NOCASE", [name])?;
    }
    settings::atomic(
        &root.join("monitor-data/removed-posts.json"),
        &serde_json::to_vec(&ids)?,
    )?;
    settings::atomic(
        &root.join("monitor-data/removed-reposts.json"),
        &serde_json::to_vec(&reposts)?,
    )?;
    for (path, mut scan) in files {
        if let Some(rows) = scan["posts"].as_array_mut() {
            rows.retain(|p| !excluded_repost(p, &reposts));
        }
        exclude(&mut scan, &ids);
        settings::atomic(&path, &serde_json::to_vec(&scan)?)
            .with_context(|| format!("Updating {}", path.display()))?;
    }
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deleting_reposts_keeps_independent_captures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let original = json!({"id":"10","author":"source","summary":"Original"});
        let repost = json!({"id":"10","author":"source","summary":"RT by @actor: Original"});
        archive::save(root, &json!({"profile":"source","posts":[original]})).unwrap();
        archive::save(root,&json!({"profile":"actor","posts":[repost,{"id":"11","author":"another","summary":"RT by @actor: Another"}]})).unwrap();
        purge(root, "actor").unwrap();
        archive::save(root, &json!({"profile":"actor","posts":[repost]})).unwrap();
        let view = archive::load(root, true).unwrap();
        assert_eq!(view.posts.len(), 1);
        assert_eq!(view.posts[0]["type"], "Post");
        assert_eq!(view.posts[0]["feeds"], json!(["source"]));
    }
    #[test]
    fn migrating_toggling_hiding_and_purging_shared_captures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        settings::atomic(
            &root.join("monitor-data/watchlist.json"),
            br#"["Alice","Bob"]"#,
        )
        .unwrap();
        let mut rows = load(root).unwrap();
        assert_eq!(enabled(&rows), ["alice", "bob"]);
        let alice = json!({"id":"100","author":{"screen_name":"Alice"},"text":"hello"});
        let bob = json!({"id":"101","author":"Bob","summary":"R to @Alice: Hi"});
        archive::save(root, &json!({"profile":"Alice","posts":[alice,bob]})).unwrap();
        archive::save(root,&json!({"profile":"Bob","posts":[{"id":"100","author":"Alice","summary":"RT by @Bob: hello"}]})).unwrap();
        rows.get_mut("alice").unwrap()["watch"] = json!(false);
        rows.get_mut("alice").unwrap()["hidden"] = json!(true);
        save(root, &rows).unwrap();
        let hidden_view = archive::load(root, true).unwrap();
        assert_eq!(hidden_view.posts.len(), 1);
        assert_eq!(hidden_view.authors["alice"], 1);
        assert_eq!(enabled(&load(root).unwrap()), ["bob"]);
        rows.get_mut("alice").unwrap()["hidden"] = json!(false);
        save(root, &rows).unwrap();
        let all = archive::load(root, false).unwrap();
        let p = all.posts.iter().find(|p| p["id"] == "100").unwrap();
        assert!(super::super::postlist::matches(p, "bob", "Repost"));
        assert!(super::super::postlist::matches(p, "alice", "Post"));
        assert!(super::super::postlist::matches(p, "", "Post"));
        let db = rusqlite::Connection::open(root.join("monitor-data/deletions.sqlite3")).unwrap();
        db.execute_batch("CREATE TABLE post(id TEXT,author TEXT,summary TEXT,unavailable INTEGER);CREATE TABLE alert(post_id TEXT,observed INTEGER,cancelled INTEGER);INSERT INTO post VALUES('100','Alice','hello',1),('101','Bob','Hi',0);INSERT INTO alert VALUES('100',123,0);").unwrap();
        purge(root, "ALICE").unwrap();
        purge(root, "alice").unwrap();
        let view = archive::load(root, true).unwrap();
        assert!(view.deleted.is_empty());
        assert_eq!(view.posts.len(), 1);
        assert_eq!(view.posts[0]["author"], "Bob");
        for path in archive::snapshots(root).unwrap() {
            assert!(
                settings::read(&path).unwrap()["posts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|p| p["id"] != "100")
            );
        }
        let mut capture = json!({"posts":[alice,{"id":"102","author":"Alice","text":"new"}]});
        exclude(&mut capture, &removed(root).unwrap());
        assert_eq!(capture["count"], 1);
        assert_eq!(capture["posts"][0]["id"], "102");
    }
}
