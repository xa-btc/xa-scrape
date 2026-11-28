use anyhow::{Result, ensure};
use chrono::{Days, NaiveDate, Utc};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Default)]
pub struct Stop(Arc<AtomicBool>);
impl Stop {
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.requested(), "Scan stopped");
        Ok(())
    }
}
pub fn cutoff(fixed: &str, today: NaiveDate) -> Result<NaiveDate> {
    if fixed.is_empty() {
        return Ok(today.checked_sub_days(Days::new(29)).unwrap());
    }
    let date = NaiveDate::parse_from_str(fixed, "%Y-%m-%d")
        .map_err(|_| anyhow::anyhow!("Enter a start date as YYYY-MM-DD"))?;
    ensure!(
        date <= today && date.to_string() == fixed,
        "Enter a valid start date on or before today"
    );
    Ok(date)
}
pub fn post_date(p: &Value) -> Option<NaiveDate> {
    let date = super::archive::date(p);
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(&date) {
        return Some(t.with_timezone(&Utc).date_naive());
    }
    id_date(p["id"].as_str()?)
}
pub fn id_date(id: &str) -> Option<NaiveDate> {
    let ms = (id.parse::<u64>().ok()? >> 22) as i64 + 1288834974657;
    chrono::DateTime::from_timestamp_millis(ms).map(|v| v.date_naive())
}
pub fn filter(scan: &mut Value, since: NaiveDate) {
    if let Some(posts) = scan["posts"].as_array_mut() {
        posts.retain(|p| post_date(p).is_some_and(|d| d >= since));
        scan["count"] = json!(posts.len());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stopped_workers_leave_archive_and_alert_state_untouched() {
        let root = tempfile::tempdir().unwrap();
        let stop = Stop::default();
        stop.request();
        let since = Utc::now().date_naive();
        assert!(super::super::monitor::cycle(root.path(), since, &stop, |_| {}).is_err());
        assert!(
            super::super::history::resume(root.path(), "example", false, since, &stop, |_| {})
                .is_err()
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
    #[test]
    fn inclusive_utc_window_and_stop() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        let since = cutoff("", today).unwrap();
        assert_eq!(since.to_string(), "2026-10-30");
        assert!(cutoff("2026-11-29", today).is_err());
        let mut feed = json!({"posts":[{"published":"2026-10-29T23:59:59Z"},{"published":"2026-10-30T00:00:00Z"}]});
        filter(&mut feed, since);
        assert_eq!(feed["count"], 1);
        let s = Stop::default();
        let worker = s.clone();
        s.request();
        assert!(worker.check().is_err());
    }
}
