use std::collections::HashSet;

/// Counts only completed saves, never download acknowledgements.
pub(crate) struct BackupSyncProgress {
    pub bundle: String,
    pub total: usize,
    pub saved: usize,
    pub failed: usize,
    pub interrupted: bool,
    pub preparing: bool,
    pub statistics_only: bool,
    pending: HashSet<String>,
}

impl BackupSyncProgress {
    pub fn new(bundle: String) -> Self {
        Self { bundle, total: 0, saved: 0, failed: 0, interrupted: false,
            preparing: true, statistics_only: false, pending: HashSet::new() }
    }
    pub fn start(&mut self, ids: impl IntoIterator<Item = String>) {
        self.pending = ids.into_iter().collect();
        self.total = self.pending.len();
        self.preparing = false;
    }
    pub fn finish(&mut self, id: &str, saved: bool) {
        if self.interrupted || !self.pending.remove(id) { return; }
        if saved { self.saved += 1; } else { self.failed += 1; }
    }
    pub fn running(&self) -> bool {
        !self.interrupted && (self.preparing || !self.pending.is_empty())
    }
    pub fn interrupt(&mut self) {
        if self.running() { self.interrupted = true; }
    }
    pub fn percent(&self) -> f32 {
        if self.total == 0 { 0. } else { 100. * (self.saved + self.failed) as f32 / self.total as f32 }
    }
    pub fn message(&self) -> String {
        if self.interrupted {
            if self.statistics_only { "读取失败".into() }
            else { format!("已中断 · {}/{} · 失败 {}", self.saved, self.total, self.failed) }
        } else if self.preparing {
            "读取中…".into()
        } else if self.statistics_only {
            "统计已更新".into()
        } else if self.running() {
            format!("{}/{} · 失败 {}", self.saved + self.failed, self.total, self.failed)
        } else if self.total == 0 {
            "已同步 · 无需补齐".into()
        } else {
            format!("已保存 {} · 失败 {}", self.saved, self.failed)
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_waits_for_all_saves_and_counts_failures_once() {
        let mut progress = BackupSyncProgress::new("fixture.app".into());
        assert!(progress.running());
        progress.start(["a".into(), "b".into()]);
        progress.finish("a", true);
        progress.finish("a", true);
        progress.finish("unrelated", false);
        assert!(progress.running());
        assert_eq!((progress.saved, progress.failed, progress.percent()), (1, 0, 50.));
        progress.finish("b", false);
        assert!(!progress.running());
        assert_eq!((progress.saved, progress.failed, progress.percent()), (1, 1, 100.));
    }
    #[test]
    fn disconnect_retains_counts_and_ignores_late_callbacks() {
        let mut progress = BackupSyncProgress::new("fixture.app".into());
        progress.start(["a".into(), "b".into()]);
        progress.finish("a", true);
        progress.interrupt();
        progress.finish("b", true);
        assert!(!progress.running());
        assert_eq!(progress.saved, 1);
        assert!(progress.message().contains("中断"));
    }
    #[test]
    fn catalogue_failure_ends_preparing_and_allows_a_new_batch() {
        let mut progress = BackupSyncProgress::new("fixture.app".into());
        progress.interrupt();
        assert!(!progress.running());
        assert_eq!(progress.bundle, "fixture.app");
        let retry = BackupSyncProgress::new(progress.bundle.clone());
        assert!(retry.running());
        assert!(!retry.interrupted);
    }
    #[test]
    fn empty_batch_finishes_after_catalogue_check() {
        let mut progress = BackupSyncProgress::new("fixture.app".into());
        progress.start([]);
        assert!(!progress.running());
        assert!(progress.message().contains("无需补齐"));
    }
}

#[derive(Clone)]
pub(crate) struct BackupStatistics {
    pub total: u64,
    pub phone: u64,
    pub rv: u64,
    pub bytes: Option<u64>,
    pub latest: Option<i64>,
}
impl Default for BackupStatistics {
    fn default() -> Self { Self { total:0, phone:0, rv:0, bytes:Some(0), latest:None } }
}
impl BackupStatistics {
    pub fn add(&mut self, owner: Option<&str>, bytes: Option<u64>, date: Option<i64>) {
        self.total += 1;
        match owner { None | Some("phone") => self.phone += 1, Some("rv") => self.rv += 1, _ => {} }
        self.bytes = self.bytes.zip(bytes).and_then(|(sum, bytes)| sum.checked_add(bytes));
        if let Some(date) = date { self.latest = Some(self.latest.map_or(date, |old| old.max(date))); }
    }
}
#[cfg(test)]
mod statistics_tests {
    use super::*;
    #[test]
    fn counts_owners_and_keeps_unknown_size_unknown() {
        let mut stats=BackupStatistics::default();
        stats.add(None,Some(10),Some(100));
        stats.add(Some("rv"),Some(20),Some(50));
        assert_eq!((stats.total,stats.phone,stats.rv,stats.bytes,stats.latest),(2,1,1,Some(30),Some(100)));
        stats.add(Some("phone"),None,None);
        assert_eq!(stats.bytes,None);
        assert_eq!(stats.latest,Some(100));
    }
    #[test]
    fn oversized_archive_totals_do_not_wrap() {
        let mut stats=BackupStatistics::default();
        stats.add(Some("phone"),Some(u64::MAX),None);
        stats.add(Some("rv"),Some(1),None);
        assert_eq!(stats.bytes,None);
    }
}
