#![windows_subsystem = "windows"]
#[path = "../native/account_ui.rs"]
mod account_ui;
#[path = "../native/accounts.rs"]
mod accounts;
#[path = "../native/archive.rs"]
mod archive;
#[path = "../native/card.rs"]
mod card;
#[path = "../native/collage.rs"]
mod collage;
#[path = "../native/counts.rs"]
mod counts;
#[path = "../native/fonts.rs"]
mod fonts;
#[path = "../native/gallery.rs"]
mod gallery;
#[path = "../native/history.rs"]
mod history;
#[path = "../native/monitor.rs"]
mod monitor;
#[path = "../native/postlist.rs"]
mod postlist;
#[path = "../native/profiles.rs"]
mod profiles;
#[path = "../native/quoted.rs"]
mod quoted;
#[path = "../native/render.rs"]
mod render;
#[path = "../native/reply.rs"]
mod reply;
#[path = "../native/scope.rs"]
mod scope;
#[path = "../native/settings.rs"]
mod settings;
#[path = "../native/viewer.rs"]
mod viewer;
use anyhow::Result;
use chrono::Local;
use eframe::egui::{self, Color32, RichText};

use std::{
    collections::VecDeque,
    fs,
    io::Write,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow},
};
const TITLE: &str = "XA Scrape";
enum Event {
    BrowserBorderError(String),
    Progress(String),
    Done(Result<()>),
    Loaded(Result<archive::Archive>),
    Status(Result<String>),
    ReplyParent(String, Option<serde_json::Value>),
    QuoteAvatar(String, Option<String>),
    Picture(String, Result<egui::ColorImage>),
}
struct App {
    root: PathBuf,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    tab: usize,
    busy: bool,
    job: bool,
    hourly: bool,
    stop: Option<scope::Stop>,
    fixed: bool,
    start_date: String,
    next: Instant,
    log: VecDeque<String>,
    status: String,
    target: String,
    count_notices: Vec<counts::Notice>,
    history_name: usize,
    replies: bool,
    data: archive::Archive,
    query: String,
    photos: bool,
    oldest: bool,
    from: String,
    until: String,
    feed: String,
    selected: Option<usize>,
    media: hashlink::LinkedHashMap<String, Option<egui::TextureHandle>>,
    requested: std::collections::HashSet<String>,
    visible_media: std::collections::HashSet<String>,
    network_requests: std::collections::HashSet<String>,
    gallery_items: Vec<(usize, usize)>,
    parents: std::collections::HashMap<String, Option<serde_json::Value>>,
    quote_avatars: std::collections::HashMap<String, Option<String>>,
    gallery_post: Option<String>,
    viewer: Option<viewer::Viewer>,
    gallery_size: u16,
    focus: bool,
    watch: String,
    handles: Vec<String>,
    account_rows: accounts::Accounts,
    account_search: String,
    show_scanned_accounts: bool,
    border_highlights: bool,
    confirm_delete: Option<String>,
    kind: String,
    channel: String,
    coverage: bool,
    token: String,
    hook: String,
    id: String,
    role: bool,
}
impl App {
    fn new(root: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let account_rows = accounts::load(&root).unwrap_or_default();
        let handles = accounts::enabled(&account_rows);
        let channel = settings::read(&settings::directory().join("telegram.json"))
            .ok()
            .and_then(|v| v["channel"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let saved_date = settings::read(&root.join("monitor-data/collection.json"))
            .ok()
            .and_then(|v| v["since"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let show_scanned_accounts =
            settings::read(&root.join("monitor-data/show-scanned-accounts.json"))
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        let gallery_size = gallery::saved_size(&root);
        let border_highlights = settings::border_highlights(&root);
        let app = Self {
            border_highlights,
            count_notices: counts::history(&root),
            root,
            tx,
            rx,
            tab: 2,
            busy: false,
            job: false,
            hourly: false,
            stop: None,
            fixed: !saved_date.is_empty(),
            start_date: saved_date,
            next: Instant::now(),
            log: VecDeque::new(),
            status: "Loading saved posts".into(),
            target: String::new(),
            history_name: 0,
            replies: false,
            data: archive::Archive {
                posts: vec![],
                coverage: vec![],
                deleted: vec![],
                stats: vec![],
                feeds: vec![],
                authors: Default::default(),
            },
            query: String::new(),
            photos: false,
            oldest: false,
            from: String::new(),
            until: String::new(),
            feed: String::new(),
            selected: None,
            media: Default::default(),
            requested: Default::default(),
            visible_media: Default::default(),
            network_requests: Default::default(),
            gallery_items: vec![],
            parents: Default::default(),
            quote_avatars: Default::default(),
            gallery_post: None,
            viewer: None,
            gallery_size,
            focus: false,
            watch: String::new(),
            account_rows,
            account_search: String::new(),
            show_scanned_accounts,
            confirm_delete: None,
            kind: "Everything".into(),
            handles,
            channel,
            coverage: false,
            token: String::new(),
            hook: String::new(),
            id: String::new(),
            role: false,
        };
        app.load_archive(true);
        app
    }
    fn load_archive(&self, export: bool) {
        let root = self.root.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::Loaded(archive::load(&root, export)));
        });
    }
    fn range(&mut self) -> Result<chrono::NaiveDate> {
        let fixed = if self.fixed {
            anyhow::ensure!(
                !self.start_date.trim().is_empty(),
                "Enter a start date as YYYY-MM-DD"
            );
            self.start_date.trim()
        } else {
            ""
        };
        let since = scope::cutoff(fixed, chrono::Utc::now().date_naive())?;
        settings::atomic(
            &self.root.join("monitor-data/collection.json"),
            &serde_json::to_vec(&serde_json::json!({"since":fixed}))?,
        )?;
        Ok(since)
    }
    fn collection_controls(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(self.stop.is_none() && !self.hourly, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Collect from (UTC)");
                ui.radio_value(&mut self.fixed, false, "Last 30 days");
                ui.radio_value(&mut self.fixed, true, "Fixed date");
                if self.fixed {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.start_date)
                            .hint_text("YYYY-MM-DD")
                            .desired_width(90.),
                    );
                }
                if ui.button("Save range").clicked() {
                    self.status = self
                        .range()
                        .map(|d| format!("Collection starts on {d} UTC."))
                        .unwrap_or_else(|e| e.to_string());
                }
            });
        });
    }
    fn begin_scan(&mut self) -> Option<(scope::Stop, chrono::NaiveDate)> {
        if self.stop.is_some() {
            return None;
        }
        match self.range() {
            Ok(since) => {
                let stop = scope::Stop::default();
                self.stop = Some(stop.clone());
                Some((stop, since))
            }
            Err(e) => {
                self.status = e.to_string();
                self.hourly = false;
                None
            }
        }
    }
    fn start(&mut self) {
        if self.busy {
            return;
        }
        let Some((stop, since)) = self.begin_scan() else {
            return;
        };
        self.busy = true;
        self.next = Instant::now() + Duration::from_secs(3600);
        let root = self.root.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::Progress(format!(
                "Scan started in Rust process {}",
                std::process::id()
            )));
            let result = monitor::cycle(&root, since, &stop, |s| {
                let _ = tx.send(Event::Progress(s));
            });
            let _ = tx.send(Event::Done(result));
        });
    }
    fn job(&mut self, op: impl FnOnce() -> Result<String> + Send + 'static) {
        self.job = true;
        self.status = "Working".into();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::Status(op()));
        });
    }
    fn events(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Progress(s) => self.record(s),
                Event::Done(r) => {
                    self.count_notices = counts::history(&self.root);
                    self.busy = false;
                    let stopped = self.stop.take().is_some_and(|s| s.requested());
                    self.status = if stopped {
                        "Scan stopped".into()
                    } else {
                        r.as_ref()
                            .map(|_| "Check complete".to_owned())
                            .unwrap_or_else(|e| e.to_string())
                    };
                    self.load_archive(true);
                    if let Err(e) = r {
                        if stopped {
                            self.record("Scan stopped".into());
                            continue;
                        }
                        self.record(format!("Scan failed: {e}"));
                    }
                }
                Event::Status(r) => {
                    self.job = false;
                    let capture = if self.busy { None } else { self.stop.take() };
                    let was_capture = capture.is_some();
                    if capture.is_some_and(|v| v.requested()) {
                        self.status = "Scan stopped".into();
                        self.load_archive(true);
                        continue;
                    }
                    self.status = r.unwrap_or_else(|e| format!("Failed: {e}"));
                    if was_capture {
                        self.load_archive(false)
                    }
                }
                Event::BrowserBorderError(message) => self.status = message,
                Event::Loaded(r) => match r {
                    Ok(d) => {
                        self.gallery_items = d
                            .posts
                            .iter()
                            .enumerate()
                            .flat_map(|(i, p)| {
                                (0..p["images"].as_array().map_or(0, Vec::len)).map(move |j| (i, j))
                            })
                            .collect();
                        self.data = d;
                        self.selected = None;
                        if self.status == "Loading saved posts" {
                            self.status = "Ready".into()
                        }
                    }
                    Err(e) => self.status = format!("Archive: {e}"),
                },
                Event::ReplyParent(id, parent) => {
                    self.parents.insert(id, parent);
                }
                Event::QuoteAvatar(handle, url) => {
                    self.quote_avatars.insert(handle, url);
                }
                Event::Picture(url, r) => {
                    self.requested.remove(&url);
                    self.network_requests.remove(&url);
                    self.media.insert(
                        url,
                        r.ok()
                            .map(|im| ctx.load_texture("captured media", im, Default::default())),
                    );
                }
            }
        }
    }
    fn trim_media(&mut self) {
        let limit = 128.max(self.visible_media.len());
        if self.media.len() <= limit {
            return;
        }
        let old: Vec<_> = self
            .media
            .keys()
            .filter(|key| !self.visible_media.contains(*key))
            .take(self.media.len() - limit)
            .cloned()
            .collect();
        for key in old {
            self.media.remove(&key);
        }
    }
    fn record(&mut self, s: String) {
        let line = format!("{}   {s}", Local::now().format("%Y-%m-%d %H:%M:%S"));
        if let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("monitor-data/monitor.log"))
        {
            let _ = writeln!(file, "{line}");
        }
        if self.log.len() >= 200 {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }
    fn monitor(&mut self, ui: &mut egui::Ui) {
        ui.heading("Hourly deletion checks");
        if !self.count_notices.is_empty() {
            egui::CollapsingHeader::new("Unexplained post count decreases")
                .default_open(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("count_notices")
                        .max_height(155.)
                        .show(ui, |ui| {
                            for n in &self.count_notices {
                                ui.label(&n.message);
                                if let Some(index) = self
                                    .handles
                                    .iter()
                                    .position(|h| h.eq_ignore_ascii_case(&n.handle))
                                {
                                    if ui
                                        .add_enabled(
                                            self.stop.is_none() && !self.hourly && !self.job,
                                            egui::Button::new(format!(
                                                "Review history from {}",
                                                n.date
                                            )),
                                        )
                                        .clicked()
                                    {
                                        self.history_name = index;
                                        self.replies = true;
                                        self.fixed = true;
                                        self.start_date = n.date.clone();
                                        self.tab = 1;
                                    }
                                }
                            }
                        });
                });
        }
        self.collection_controls(ui);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.job && self.stop.is_none() && !self.hourly,
                    egui::Button::new("Start hourly checks"),
                )
                .clicked()
            {
                self.hourly = true;
                self.start();
            }
            if ui
                .add_enabled(
                    !self.job && self.stop.is_none(),
                    egui::Button::new("Check now"),
                )
                .clicked()
            {
                self.start();
            }
            if self.busy {
                ui.label("Checking posts");
            } else if self.hourly {
                let t = self
                    .next
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                ui.label(format!("Next check in {:02}:{:02}", t / 60, t % 60));
            } else {
                ui.label("Hourly checks paused");
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.log {
                    ui.monospace(line);
                }
            });
    }
    fn scan(&mut self, ui: &mut egui::Ui) {
        ui.heading("Capture public posts");
        self.collection_controls(ui);
        ui.label("X handle, profile URL or post URL");
        ui.text_edit_singleline(&mut self.target);
        if ui
            .add_enabled(
                !self.job && self.stop.is_none(),
                egui::Button::new("Scan and save"),
            )
            .clicked()
        {
            let Some((stop, since)) = self.begin_scan() else {
                return;
            };
            let target = self.target.trim().to_owned();
            let root = self.root.clone();
            self.job(move || {
                let mut s = xa_scrape::scan(&target).map_err(anyhow::Error::msg)?;
                stop.check()?;
                accounts::exclude(&mut s, &accounts::removed(&root)?);
                scope::filter(&mut s, since);
                if s["count"] == 0 {
                    return Ok(format!(
                        "No posts returned within the range starting {since}."
                    ));
                }
                archive::save(&root, &s)?;
                render::warm_cache(&root, &s, &stop);
                stop.check()?;
                if let Some(name) = s["profile"]
                    .as_str()
                    .or_else(|| s["posts"][0]["author"]["screen_name"].as_str())
                {
                    let _ = profiles::enrich(&root, [name]);
                }
                archive::load(&root, true)?;
                Ok(format!("Saved {} posts.", s["count"]))
            });
        }
        ui.add_space(18.);
        if ui.button("Manage watched profiles").clicked() {
            self.tab = 6;
        }
        ui.add_space(18.);
        ui.heading("Historical timeline");
        if self.handles.is_empty() {
            ui.label("Add a watched profile to collect its history.");
            return;
        }
        egui::ComboBox::from_id_salt("history")
            .selected_text(self.handles[self.history_name].clone())
            .show_ui(ui, |ui| {
                for (i, h) in self.handles.iter().enumerate() {
                    ui.selectable_value(&mut self.history_name, i, h.as_str());
                }
            });
        ui.checkbox(&mut self.replies, "Include replies");
        if ui
            .add_enabled(
                !self.job && self.stop.is_none(),
                egui::Button::new("Collect history"),
            )
            .clicked()
        {
            let root = self.root.clone();
            let Some((stop, since)) = self.begin_scan() else {
                return;
            };
            let name = self.handles[self.history_name].clone();
            let replies = self.replies;
            let tx = self.tx.clone();
            self.job(move || {
                let msg = history::resume(&root, &name, replies, since, &stop, |s| {
                    let _ = tx.send(Event::Progress(s));
                })?;
                archive::load(&root, true)?;
                Ok(msg)
            });
        }
    }
    fn archive(&mut self, ui: &mut egui::Ui) {
        let deleted = self.tab == 4;
        if self.focus {
            if ui.button("Back to results").clicked() {
                self.focus = false
            }
            if let Some(i) = self.selected {
                self.post_detail(ui, i, deleted);
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.heading(if deleted { "Deleted" } else { "Post archive" });
            ui.label(format!(
                "{} posts",
                if deleted {
                    self.data.deleted.len()
                } else {
                    self.data.posts.len()
                }
            ));
            if !deleted {
                ui.checkbox(&mut self.coverage, "Historical coverage");
            }
            if ui.checkbox(&mut self.border_highlights,"Highlight card borders").on_hover_text("Outline each card with its post-type color in the archive and exported images.").changed(){
                match settings::atomic(&self.root.join(settings::HIGHLIGHTS_FILE),if self.border_highlights{b"true"}else{b"false"}){
                    Ok(())=> {
                        let root=self.root.clone();
                        let tx=self.tx.clone();
                        thread::spawn(move ||{
                            if let Err(e)=archive::sync_browser_border(&root){
                                let _=tx.send(Event::BrowserBorderError(format!("Could not update browser archive borders: {e}")));
                            }
                        });
                    },
                    Err(e)=>{self.border_highlights=!self.border_highlights; self.status=format!("Could not save color preference: {e}");}
                }
            }
        });
        if deleted {
            ui.label("Captured posts with an author-deletion notice or repeated evidence of unavailability.");
        }
        if self.coverage && !deleted {
            for row in &self.data.coverage {
                let h = row["handle"].as_str().unwrap_or("");
                let s = |k: &str| {
                    row[k]["date"]
                        .as_str()
                        .and_then(|s| s.get(..10))
                        .unwrap_or("-")
                };
                if row["created"].is_object() {
                    ui.label(format!(
                        "@{h}   Created {}   Earliest captured {}",
                        s("created"),
                        s("earliest")
                    ));
                } else {
                    ui.label(format!("@{h}   Through Jan 1, 2024: {}", s("boundary")));
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Search");
            ui.text_edit_singleline(&mut self.query);
            ui.checkbox(&mut self.photos, "With images");
            ui.checkbox(&mut self.oldest, "Oldest first");
        });
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("feed")
                .selected_text(if self.feed.is_empty() {
                    "All feeds"
                } else {
                    &self.feed
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.feed, String::new(), "All feeds");
                    for h in &self.data.feeds {
                        ui.selectable_value(&mut self.feed, h.clone(), h.as_str());
                    }
                });
            for (name, value) in [("From", &mut self.from), ("Through", &mut self.until)] {
                ui.label(name);
                ui.add(
                    egui::TextEdit::singleline(value)
                        .hint_text("YYYY-MM-DD")
                        .desired_width(85.),
                );
            }
        });
        if [&self.from, &self.until]
            .iter()
            .any(|s| !s.is_empty() && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err())
            || (!self.from.is_empty() && !self.until.is_empty() && self.from > self.until)
        {
            ui.label("Enter a valid UTC date range.");
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (kind, label) in [
                ("Everything", "Everything"),
                ("Post", "Original posts"),
                ("Reply", "Replies"),
                ("Repost", "Reposts"),
                ("Quote", "Quotes"),
            ] {
                ui.selectable_value(&mut self.kind, kind.into(), label);
            }
        });
        let query = self.query.to_lowercase();
        let records = if deleted {
            &self.data.deleted
        } else {
            &self.data.posts
        };
        let mut matching: Vec<_> = records
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                let date = p["published"]
                    .as_str()
                    .and_then(|s| s.get(..10))
                    .unwrap_or("");
                postlist::matches(p, &self.feed, &self.kind)
                    && (!self.photos || p["images"].as_array().is_some_and(|a| !a.is_empty()))
                    && (self.from.is_empty() || date >= self.from.as_str())
                    && (self.until.is_empty() || date <= self.until.as_str())
                    && (self.feed.is_empty()
                        || p["feeds"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|v| v == &self.feed)))
                    && (query.is_empty()
                        || ["author", "summary", "details", "url"].iter().any(|k| {
                            p[*k]
                                .as_str()
                                .unwrap_or("")
                                .to_lowercase()
                                .contains(query.trim_start_matches('@'))
                        }))
            })
            .map(|(i, _)| i)
            .collect();
        if self.oldest {
            matching.reverse()
        }
        ui.label(format!("{} matching posts", matching.len()));
        if matching.is_empty() {
            ui.add_space(18.);
            ui.label(if deleted {
                "No matching deletion records."
            } else {
                "No matching archived posts."
            });
            return;
        }
        if !self.selected.is_some_and(|i| matching.contains(&i)) {
            self.selected = matching.first().copied();
        }
        egui::SidePanel::left("post_list")
            .resizable(true)
            .default_width(310.)
            .width_range(200.0..=480.)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("posts").show_rows(
                    ui,
                    48.,
                    matching.len(),
                    |ui, range| {
                        for pos in range {
                            let i = matching[pos];
                            let p = &records[i];
                            if postlist::row(
                                ui,
                                p,
                                if self.kind == "Everything" {
                                    postlist::kind(p, &self.feed)
                                } else {
                                    &self.kind
                                },
                                self.selected == Some(i),
                            )
                            .clicked()
                            {
                                self.selected = Some(i);
                            }
                        }
                    },
                );
            });
        if let Some(i) = self.selected {
            self.post_detail(ui, i, deleted)
        }
    }

    fn alerts(&mut self, ui: &mut egui::Ui) {
        ui.heading("Alert destinations");
        for name in ["telegram", "discord"] {
            let configured = settings::directory().join(format!("{name}.json")).exists();
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{name}: {}",
                    if configured {
                        "configured"
                    } else {
                        "not configured"
                    }
                ));
                if ui
                    .add_enabled(
                        configured && !self.job,
                        egui::Button::new(format!("Send test to {name}")),
                    )
                    .clicked()
                {
                    let root = self.root.clone();
                    self.job(move || settings::send_test(&root, name));
                }
            });
        }
        ui.separator();
        ui.label("Telegram channel username");
        ui.text_edit_singleline(&mut self.channel);
        ui.label("Bot token");
        ui.add(egui::TextEdit::singleline(&mut self.token).password(true));
        if ui
            .add_enabled(!self.job, egui::Button::new("Verify and save Telegram"))
            .clicked()
        {
            let t = std::mem::take(&mut self.token);
            let channel = self.channel.clone();
            self.job(move || {
                settings::save_telegram(t.trim(), &channel)?;
                Ok("Telegram configured.".into())
            })
        }
        ui.separator();
        ui.label("Discord webhook");
        ui.add(egui::TextEdit::singleline(&mut self.hook).password(true));
        ui.label("Mention ID");
        ui.text_edit_singleline(&mut self.id);
        ui.checkbox(&mut self.role, "Mention a role");
        if ui
            .add_enabled(!self.job, egui::Button::new("Save Discord"))
            .clicked()
        {
            let h = std::mem::take(&mut self.hook);
            let id = self.id.clone();
            let role = self.role;
            self.job(move || {
                settings::save_discord(h.trim(), if role { "role" } else { "user" }, id.trim())?;
                Ok("Discord configured.".into())
            })
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.events(ctx);
        self.visible_media.clear();
        if self.hourly && self.stop.is_none() && !self.job && Instant::now() >= self.next {
            self.start()
        }

        if !self.focus {
            egui::SidePanel::left("navigation")
                .resizable(false)
                .exact_width(154.)
                .frame(
                    egui::Frame::default()
                        .fill(Color32::from_rgb(17, 28, 35))
                        .inner_margin(12),
                )
                .show(ctx, |ui| {
                    ui.add_space(12.);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("XA Scrape")
                                .size(21.)
                                .strong()
                                .color(Color32::from_rgb(128, 228, 209)),
                        );
                    });
                    ui.add_space(20.);
                    for (i, name) in [
                        (0, "Monitor"),
                        (1, "Scan"),
                        (6, "Accounts"),
                        (2, "Archive"),
                        (5, "Media"),
                        (4, "Deleted"),
                        (7, "Stats"),
                        (3, "Alerts"),
                    ] {
                        let label = if i == 2 {
                            format!("{name}   {}", self.data.posts.len())
                        } else if i == 4 {
                            format!("{name}   {}", self.data.deleted.len())
                        } else {
                            name.into()
                        };
                        if ui
                            .add_sized(
                                [ui.available_width(), 34.],
                                egui::Button::new(label).selected(i == self.tab),
                            )
                            .clicked()
                        {
                            self.gallery_post = None;
                            self.tab = i;
                            self.selected = None;
                        }
                    }
                });
        }
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.stop.is_some() || self.hourly {
                    let stopping = self.stop.as_ref().is_some_and(|s| s.requested());
                    if ui
                        .add_enabled(
                            !stopping,
                            egui::Button::new(if stopping {
                                "Stopping"
                            } else if self.stop.is_some() {
                                "Stop scanning"
                            } else {
                                "Pause hourly checks"
                            }),
                        )
                        .clicked()
                    {
                        self.hourly = false;
                        if let Some(stop) = &self.stop {
                            stop.request();
                            self.status = "Stopping current scan".into();
                        } else {
                            self.status = "Hourly checks paused".into();
                        }
                    }
                }
                ui.label(&self.status);
            });
        });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(Color32::from_rgb(13, 20, 26))
                    .inner_margin(15),
            )
            .show(ctx, |ui| match self.tab {
                0 => self.monitor(ui),
                1 => self.scan(ui),
                2 | 4 => self.archive(ui),
                5 => self.gallery(ui),
                6 => self.accounts_ui(ui),
                7 => self.deletion_stats(ui),
                _ => self.alerts(ui),
            });
        if self.viewer.as_mut().is_some_and(|viewer| viewer.show(ctx)) {
            self.viewer = None;
        }
        self.trim_media();
        ctx.request_repaint_after(Duration::from_millis(if self.tab == 2 { 500 } else { 250 }));
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 3 && args[0] == "--collect-replies" {
        let root = std::env::current_dir()?;
        if !root.join("monitor-data").is_dir() { return Err("Run from the archive directory".into()); }
        let (name, post) = xa_scrape::target(&args[1].to_string_lossy())?;
        if post.is_some() { return Err("Expected a profile".into()); }
        let since = scope::cutoff(&args[2].to_string_lossy(), chrono::Utc::now().date_naive())?;
        let _lock = monitor::scan_lock(&root)?;
        let result = history::resume(&root, &name, true, since, &Default::default(), |s| println!("{s}"))?;
        println!("{result}");
        return Ok(());
    }
    if args.first().is_some_and(|v| v == "--audit-accounts") || (args.len() == 1 && args[0] == "--audit-captures") {
        let accounts = args[0] == "--audit-accounts";
        let prefix = if accounts { "account-check" } else { "audit" };
        let root = std::env::current_dir()?;
        if !root.join("scans").is_dir() || !root.join("monitor-data").is_dir() {
            return Err("Run from the XA Scrape archive directory".into());
        }
        let path = root.join(format!("monitor-data/{prefix}-{}.log", chrono::Utc::now().format("%Y%m%dT%H%M%S%fZ")));
        let report = fs::File::create_new(path)?;
        let error = std::cell::Cell::new(None);
        let log = |line: String| {
            if let Err(e) = writeln!(&report, "{line}") {
                error.set(Some(e));
            }
        };
        if accounts {
            let selected = if args.len() > 1 {
                let names = args[1..].iter().map(|v| v.to_string_lossy()).collect::<Vec<_>>().join(" ");
                let handles = monitor::parse_handles(&names)?;
                if handles.is_empty() { return Err("Expected at least one account".into()); }
                Some(handles)
            } else { None };
            monitor::audit_accounts(&root, selected, log)?;
        } else { monitor::audit(&root, log)?; archive::load(&root, true)?; }
        if let Some(e) = error.take() {
            return Err(e.into());
        }
        return Ok(());
    }
    if args.len() == 1 && args[0] == "--refresh-archive" {
        let root = std::env::current_exe()?.parent().unwrap().to_owned();
        archive::load(&root, true)?;
        return Ok(());
    }
    if args.first().is_some_and(|v| v == "--export-card") {
        if args.len() != 3 {
            return Err("Expected --export-card POST_ID OUTPUT.png".into());
        }
        let root = std::env::current_exe()?.parent().unwrap().to_owned();
        let archive = archive::load(&root, false)?;
        let id = args[1].to_string_lossy();
        let post = archive
            .deleted
            .iter()
            .chain(&archive.posts)
            .find(|p| p["id"] == id.as_ref())
            .ok_or("Post missing from archive")?;
        let output = std::env::current_dir()?.join(&args[2]);
        settings::atomic(&output, &render::png(&root, post, post["observed"].is_string())?)?;
        return Ok(());
    }
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    unsafe {
        let mutex = CreateMutexW(
            std::ptr::null(),
            0,
            wide("Local\\XA-Scrape-Rust-Desktop").as_ptr(),
        );
        if mutex.is_null() {
            return Ok(());
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let hwnd = FindWindowW(std::ptr::null(), wide(TITLE).as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            return Ok(());
        }
    }
    let root = std::env::current_exe()
        .expect("executable path")
        .parent()
        .unwrap()
        .to_owned();
    fs::create_dir_all(root.join("monitor-data"))?;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icons/windows/app.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([1080., 740.])
            .with_min_inner_size([760., 480.]),
        ..Default::default()
    };
    Ok(eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| {
            let mut v = egui::Visuals::dark();
            v.panel_fill = Color32::from_rgb(13, 20, 26);
            v.extreme_bg_color = Color32::from_rgb(17, 28, 35);
            v.widgets.inactive.bg_fill = Color32::from_rgb(29, 48, 56);
            v.widgets.inactive.weak_bg_fill = Color32::from_rgb(22, 34, 42);
            v.widgets.hovered.weak_bg_fill = Color32::from_rgb(37, 64, 71);
            v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(205, 222, 226);
            v.selection.bg_fill = Color32::from_rgb(28, 57, 59);
            v.selection.stroke = egui::Stroke::new(1_f32, Color32::from_rgb(128, 228, 209));
            v.hyperlink_color = Color32::from_rgb(29, 155, 240);
            fonts::install(&cc.egui_ctx);
            cc.egui_ctx.set_visuals(v);
            Ok(Box::new(App::new(root)))
        }),
    )?)
}

#[cfg(test)]
mod display_tests {
    use super::*;
    #[test]
    fn small_gallery_retains_every_visible_tile_beyond_old_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().to_owned());
        for n in 0..240 {
            let key = format!("tile-{n}");
            app.media.insert(key.clone(), None);
            if n < 200 {
                app.visible_media.insert(key);
            }
        }
        app.trim_media();
        assert_eq!(app.media.len(), 200);
        assert!(
            app.visible_media
                .iter()
                .all(|key| app.media.contains_key(key))
        );
        app.visible_media.clear();
        app.trim_media();
        assert_eq!(app.media.len(), 128);
    }
    #[test]
    fn pending_gallery_images_evict_only_the_oldest_texture() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().to_owned());
        let ctx = egui::Context::default();
        let pinned = "https://pbs.twimg.com/media/visible";
        let key = format!("thumb:{pinned}");
        let texture = ctx.load_texture(
            "visible",
            egui::ColorImage::new([1, 1], Color32::WHITE),
            Default::default(),
        );
        app.media.insert(key.clone(), Some(texture.clone()));
        for i in 0..127 {
            app.media.insert(format!("old-{i}"), None);
        }
        for i in 0..150 {
            assert_eq!(
                app.texture_for(&ctx, pinned, true).unwrap().id(),
                texture.id()
            );
            app.tx
                .send(Event::Picture(
                    format!("thumb:new-{i}"),
                    Ok(egui::ColorImage::new([1, 1], Color32::WHITE)),
                ))
                .unwrap();
            app.events(&ctx);
            app.trim_media();
            assert_eq!(app.media.len(), 128);
            assert!(app.media.contains_key(&key));
        }
    }
}
