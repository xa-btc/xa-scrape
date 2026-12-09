use super::{App, accounts, render, settings};
use anyhow::Result;
use chrono::{Local, NaiveDateTime};
use eframe::egui;
use image::{Rgba, RgbaImage};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

pub struct Row {
    pub handle: String,
    pub count: usize,
    pub pages: Vec<String>,
    pub error: Option<String>,
}

// Older releases logged verdicts without storing their cause in SQLite.
pub fn legacy_evidence(root: &Path) -> Result<HashMap<String, i64>> {
    let mut evidence = HashMap::new();
    for entry in fs::read_dir(root.join("monitor-data"))? {
        let path = entry?.path();
        if path.extension().and_then(|v| v.to_str()) != Some("log") {
            continue;
        }
        let name = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
        let audit_start = name
            .strip_prefix("audit-")
            .and_then(|stamp| NaiveDateTime::parse_from_str(stamp, "%Y%m%dT%H%M%S%fZ").ok())
            .map(|dt| dt.and_utc().timestamp());
        if name != "monitor" && audit_start.is_none() {
            continue;
        }
        for line in BufReader::new(fs::File::open(path)?).lines() {
            let line = line?;
            let Some(verdict) = line.strip_suffix(": author-deleted tombstone") else {
                continue;
            };
            let (when, post) = if let Some(t) = audit_start {
                (t, verdict)
            } else {
                let Some((stamp, post)) = verdict.split_once("   ") else {
                    continue;
                };
                let Some(t) = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S")
                    .ok()
                    .and_then(|dt| dt.and_local_timezone(Local).earliest())
                else {
                    continue;
                };
                (t.timestamp(), post)
            };
            let Some((_, id)) = post.strip_prefix('@').and_then(|s| s.split_once('/')) else {
                continue;
            };
            evidence
                .entry(id.to_owned())
                .and_modify(|t: &mut i64| *t = (*t).max(when))
                .or_insert(when);
        }
    }
    Ok(evidence)
}

const DIRECTORY: &str = "exports/deletion-collages";
pub fn rank(root: &Path, deleted: &[Value], generate: bool) -> Result<Vec<Row>> {
    let mut groups = BTreeMap::<String, Vec<&Value>>::new();
    for post in deleted.iter().filter(|p| p["author_deleted"] == true) {
        let author = accounts::author(post);
        if xa_scrape::target(author)
            .is_ok_and(|(handle, post)| post.is_none() && handle.eq_ignore_ascii_case(author))
        {
            groups
                .entry(author.to_ascii_lowercase())
                .or_default()
                .push(post);
        }
    }
    let dir = root.join(DIRECTORY);
    let index = dir.join("generated.json");
    let _lock = if generate {
        fs::create_dir_all(&dir)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("generation.lock"))?;
        lock.lock()?;
        Some(lock)
    } else {
        None
    };
    let mut rows = Vec::new();
    let mut current = BTreeSet::new();
    for (handle, mut posts) in groups {
        posts.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
        let mut row = Row {
            handle: accounts::author(posts[0]).to_owned(),
            count: posts.len(),
            pages: Vec::new(),
            error: None,
        };
        for (i, page) in posts.chunks(9).enumerate() {
            let mut hash = Sha256::new();
            hash.update([1, settings::border_highlights(root) as u8]);
            hash.update(serde_json::to_vec(page)?);
            let digest = format!("{:x}", hash.finalize());
            let file = format!("{handle}-{}-{}.png", i + 1, &digest[..16]);
            current.insert(file.clone());
            let path = dir.join(&file);
            if generate && !path.is_file() {
                if let Err(e) =
                    make_page(root, page).and_then(|bytes| settings::atomic(&path, &bytes))
                {
                    row.error = Some(format!("Collage page {}: {e}", i + 1));
                    continue;
                }
            }
            if path.is_file() {
                row.pages.push(format!("{DIRECTORY}/{file}"));
            }
        }
        rows.push(row);
    }
    if generate && rows.iter().all(|r| r.error.is_none()) {
        let prior: BTreeSet<String> = if index.try_exists()? {
            serde_json::from_slice(&fs::read(&index)?)?
        } else {
            BTreeSet::new()
        };
        for file in prior.difference(&current) {
            if Path::new(file).file_name().and_then(|n| n.to_str()) == Some(file)
                && file.ends_with(".png")
            {
                let path = dir.join(file);
                if path.try_exists()? {
                    fs::remove_file(path)?;
                }
            }
        }
        settings::atomic(&index, &serde_json::to_vec(&current)?)?;
    }
    rows.sort_by(|a, b| {
        b.count.cmp(&a.count).then_with(|| {
            a.handle
                .to_ascii_lowercase()
                .cmp(&b.handle.to_ascii_lowercase())
        })
    });
    Ok(rows)
}

fn make_page(root: &Path, posts: &[&Value]) -> Result<Vec<u8>> {
    let cols = posts.len().min(3);
    let mut bottoms = vec![16; cols];
    let mut cards = Vec::new();
    for post in posts {
        let card = image::load_from_memory(&render::png(root, post, true)?)?;
        let card = if card.height() > 4096 {
            card.thumbnail(610, 4096)
        } else {
            card
        };
        let (col, &y) = bottoms.iter().enumerate().min_by_key(|(_, y)| *y).unwrap();
        bottoms[col] += card.height() + 16;
        cards.push((16 + 626 * col as i64, y, card.into_rgba8()));
    }
    let mut canvas = RgbaImage::from_pixel(
        16 + 626 * cols as u32,
        *bottoms.iter().max().unwrap(),
        Rgba([17, 25, 35, 255]),
    );
    for (x, y, card) in cards {
        image::imageops::replace(&mut canvas, &card, x, y.into());
    }
    render::encode(&canvas)
}

impl App {
    pub(super) fn deletion_stats(&mut self, ui: &mut egui::Ui) {
        ui.heading("Deletion stats");
        ui.label("Unique archived posts with an explicit author-deletion notice.");
        if self.data.stats.is_empty() {
            ui.label("No confirmed author deletions yet.");
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in &self.data.stats {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("@{}", row.handle));
                    ui.label(format!(
                        "Deleted {} {}",
                        row.count,
                        if row.count == 1 { "post" } else { "posts" }
                    ));
                    for (i, page) in row.pages.iter().enumerate() {
                        let label = if row.pages.len() == 1 {
                            "Open collage".into()
                        } else {
                            format!("Collage {}", i + 1)
                        };
                        if ui.link(label).clicked() {
                            if let Err(e) = std::process::Command::new("explorer.exe")
                                .arg(self.root.join(page))
                                .spawn()
                            {
                                self.status = e.to_string();
                            }
                        }
                    }
                    if let Some(error) = &row.error {
                        ui.label(error);
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ranks_confirmed_posts_and_retires_only_generated_pages() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let post = |id, author, confirmed| json!({"id":id,"author":author,"author_deleted":confirmed,"summary":"Saved post"});
        let posts = [
            post("3", "Sample", true),
            post("2", "sample", true),
            post("1", "Other", true),
            post("4", "Other", false),
        ];
        let rows = rank(root, &posts, true).unwrap();
        assert_eq!(rows.iter().map(|r| r.count).collect::<Vec<_>>(), vec![2, 1]);
        let prior = root.join(&rows[0].pages[0]);
        assert!(prior.is_file());
        let manual = root.join(DIRECTORY).join("manual.png");
        fs::write(&manual, b"keep").unwrap();
        rank(root, &posts[2..], true).unwrap();
        assert!(!prior.exists());
        assert!(manual.exists());
    }
}
