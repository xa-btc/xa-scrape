use super::*;
use serde_json::json;
impl App {
    fn commit_accounts(&mut self, rows: accounts::Accounts, refresh: bool) {
        match accounts::save(&self.root, &rows) {
            Ok(()) => {
                self.handles = accounts::enabled(&rows);
                self.history_name = 0;
                self.account_rows = rows;
                self.status = "Account settings saved".into();
                if refresh {
                    self.load_archive(true);
                }
            }
            Err(e) => self.status = e.to_string(),
        }
    }
    pub(super) fn accounts_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Accounts");
        let idle = !self.job && self.stop.is_none();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.watch)
                    .hint_text("@handle or profile URL")
                    .desired_width(250.),
            );
            if ui
                .add_enabled(
                    idle && !self.watch.trim().is_empty(),
                    egui::Button::new("Add to watchlist"),
                )
                .clicked()
            {
                match monitor::parse_handles(&self.watch) {
                    Ok(names) => {
                        let mut rows = self.account_rows.clone();
                        for name in names {
                            rows.entry(name.to_ascii_lowercase()).or_insert(json!({}))["watch"] =
                                json!(true);
                        }
                        self.commit_accounts(rows, false);
                        self.watch.clear();
                    }
                    Err(e) => self.status = e.to_string(),
                }
            }
        });
        ui.label(
            "Watch enables hourly checks. Show in archive controls this account's posts, reposts and media.",
        );
        if !idle {
            ui.weak("Account changes are available when the current operation finishes.");
        }
        ui.horizontal(|ui| {
            ui.label("Find account");
            ui.text_edit_singleline(&mut self.account_search);
            if ui.checkbox(&mut self.show_scanned_accounts,"Show scanned account results").on_hover_text("Include authors discovered in captured feeds. This filter only affects Accounts.").changed(){
                if let Err(e)=settings::atomic(&self.root.join("monitor-data/show-scanned-accounts.json"),if self.show_scanned_accounts {b"true"}else{b"false"}){self.status=e.to_string();}
            }
        });
        if let Some(name) = self.confirm_delete.clone() {
            let n = self.data.authors.get(&name).copied().unwrap_or(0);
            ui.group(|ui|{
                ui.strong(format!("Delete {n} captured posts and reposts by @{name}?"));
                ui.label("Deletes authored posts and this account's reposts. Independent captures of other authors remain.");
                ui.horizontal(|ui|{
                    if ui.button("Cancel").clicked(){self.confirm_delete=None;}
                    let delete=ui.add_enabled(idle,egui::Button::new(RichText::new("Ctrl + click to delete").color(Color32::from_rgb(255,160,151))));
                    if delete.clicked_by(egui::PointerButton::Primary) && ui.input(|i|i.modifiers.ctrl && i.pointer.button_released(egui::PointerButton::Primary)) {
                        self.confirm_delete=None;
                        let root=self.root.clone();let tx=self.tx.clone();
                        self.job(move ||{let outcome=accounts::purge(&root,&name);let _=tx.send(Event::Loaded(archive::load(&root,true)));outcome?;Ok(format!("Deleted captured posts by @{name}"))});
                    }
                });
            });
        }
        let query = self
            .account_search
            .trim()
            .trim_start_matches('@')
            .to_ascii_lowercase();
        let mut names: Vec<_> = self
            .account_rows
            .keys()
            .chain(
                self.data
                    .authors
                    .keys()
                    .filter(|_| self.show_scanned_accounts),
            )
            .filter(|h| h.contains(&query))
            .cloned()
            .collect();
        names.sort();
        names.dedup();
        names.sort_by_key(|h| !self.account_rows.contains_key(h));
        ui.label(format!("{} accounts", names.len()));
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical().auto_shrink([false,false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible).id_salt(("account_rows",self.show_scanned_accounts)).show_rows(ui,32.,names.len(),|ui,range|{
            for i in range{
                let h=&names[i];ui.push_id(h,|ui|{
                    ui.horizontal(|ui|{
                        ui.set_height(32.);
                        ui.add_sized([140.,28.],egui::Label::new(format!("@{h}")).truncate());
                        let mut watch=self.account_rows.get(h).is_some_and(|v|v["watch"]==true);
                        let mut shown=!accounts::hidden(&self.account_rows,h);
                        let watch_changed=ui.add_enabled(idle,egui::Checkbox::new(&mut watch,"Watch")).changed();
                        let show_changed=ui.add_enabled(idle,egui::Checkbox::new(&mut shown,"Show in archive")).changed();
                        if watch_changed || show_changed {
                            let mut rows=self.account_rows.clone();
                            let settings=rows.entry(h.clone()).or_insert(json!({}));
                            settings["watch"]=json!(watch);settings["hidden"]=json!(!shown);
                            self.commit_accounts(rows,show_changed);
                        }
                        let count=self.data.authors.get(h).copied().unwrap_or_default();
                        ui.label(format!("{count} posts"));
                        let deleted = self.data.stats.iter().find(|r| r.handle.eq_ignore_ascii_case(h)).map_or(0, |r| r.count);
                        ui.label(format!("Deleted {deleted}"));
                        if ui.add_enabled(idle && count>0,egui::Button::new("Delete posts...")).clicked(){self.confirm_delete=Some(h.clone());}
                        if self.account_rows.contains_key(h) && ui.add_enabled(idle,egui::Button::new("Remove entry")).on_hover_text("Remove watchlist entry and its visibility preference. Keep captured posts.").clicked(){let mut rows=self.account_rows.clone();rows.remove(h);self.commit_accounts(rows,true);}
                    });
                });
            }
        });
    }
}
