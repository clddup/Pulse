//! Foreground-only enrichment. Commands are consumed on a worker, never
//! indexed as strings or sent to the UI, preferences, logs or MCP.
use super::*;
use pulse_macos::diagnostics::BundleIcon;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Instant,
};

const MAX_ENTRIES: usize = 4096;
const DEBOUNCE: Duration = Duration::from_millis(240);

pub fn needle(query: &str) -> Option<&str> {
    query.trim().strip_prefix("cmd:").map(str::trim)
}

pub fn project(query: &str) -> Option<&str> {
    query.trim_start().strip_prefix("cwd:")
}

pub fn valid_root(text: &str) -> bool {
    let path = Path::new(text);
    path.is_absolute()
        && path.parent().is_some()
        && text.len() < 1024
        && !text.chars().any(char::is_control)
        && !text.split('/').any(|c| matches!(c, "." | ".."))
}

pub struct IndexedApp {
    pub id: u64,
    pub name: String,
    icon: Option<BundleIcon>,
}

impl IndexedApp {
    pub fn icon(&self) -> Option<(u64, &BundleIcon)> {
        Some((self.id, self.icon.as_ref()?))
    }
}

#[derive(Default)]
struct Entry {
    name: ProcessName,
    uid: u32,
    // Most entries are negative results or just a search match bit.
    app: Option<Box<IndexedApp>>,
    app_checked: bool,
    role: Option<&'static str>,
    role_checked: bool,
    matched: Option<bool>,
    search_checked: bool,
}

struct Job {
    key: ProcessKey,
    name: ProcessName,
    uid: u32,
    role: bool,
    group: bool,
    search: bool,
}

impl Job {
    fn run(self, needle: &str, directory: bool) -> (Self, Entry) {
        let mut entry = Entry::default();
        if self.group {
            if let Some((id, name, icon)) = pulse_macos::diagnostics::app_group(self.key) {
                entry.app = Some(Box::new(IndexedApp {
                    id,
                    name,
                    icon: Some(icon),
                }));
            }
            entry.app_checked = true;
        }
        if directory && self.search {
            entry.matched =
                pulse_macos::working_directory_matches(self.key, Path::new(needle)).ok();
        }
        if self.role || (self.search && !directory) {
            // The Darwin adapter verifies identity and owner before and after reading.
            let argv = pulse_macos::arguments(self.key).ok();
            if self.role {
                entry.role = argv.as_deref().and_then(roles::classify);
                entry.role_checked = true;
            }
            if self.search && !directory {
                entry.matched = argv.as_deref().map(|args| command_matches(args, needle));
            }
        }
        (self, entry)
    }
}

fn command_matches(args: &[Vec<u8>], needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    // Literal search, including phrases crossing argument boundaries.
    let mut text = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i != 0 {
            text.push(' ');
        }
        text.push_str(&String::from_utf8_lossy(arg));
    }
    text.to_lowercase().contains(needle)
}

struct Batch {
    cancel: Arc<AtomicBool>,
    rx: Receiver<Vec<(Job, Entry)>>,
}
impl Drop for Batch {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Index {
    pub labels: roles::Labels,
    entries: HashMap<ProcessKey, Entry>,
    pending: Option<Batch>,
    query: Option<String>,
    ready: Option<Instant>,
    generation: Option<(u64, bool)>,
    directory: bool,
    last_directory_check: Option<Instant>,
    pub project_totals: Option<ResourceTotals>,
    pub coverage: Option<(usize, usize)>,
    pub failed: bool,
}

impl Index {
    pub fn role(&self, p: &Process) -> Option<&'static str> {
        self.labels.get(p)
    }

    fn entry(&self, p: &Process) -> Option<&Entry> {
        self.entries
            .get(&p.key)
            .filter(|e| p.uid == Ok(e.uid) && p.name.as_deref().unwrap_or("") == e.name)
    }

    pub fn app(&self, p: &Process) -> Option<&IndexedApp> {
        self.entry(p)?.app.as_deref()
    }

    pub fn clear(&mut self) {
        // The MCP subscriber owns a clone of this handle. Empty its map
        // rather than stranding it when the process table is discarded.
        self.labels.clear();
        *self = Self {
            labels: self.labels.clone(),
            ..Self::default()
        };
    }

    fn prune(&mut self, s: &Snapshot, group: bool, searching: bool) {
        self.entries.retain(|key, e| {
            if !group {
                e.app = None;
                e.app_checked = false;
            }
            (e.role_checked || e.app_checked || (searching && e.search_checked))
                && s.get(*key).is_some_and(|p| {
                    p.uid == Ok(e.uid) && p.name.as_deref().unwrap_or("") == e.name
                })
        });
        // Don't retain a full-table index for a handful of helper roles.
        // Leave slack for ordinary process churn.
        if self.entries.capacity() > (self.entries.len() * 4).max(128) {
            self.entries.shrink_to_fit();
        }
    }

    pub fn search_status(&self, ui: &mut Ui, read: usize, total: usize) {
        if self.directory && self.failed {
            ui.text("·  工作目录核对失败").muted();
            return;
        }
        let Some(t) = self.project_totals else {
            ui.text(format!("·  命令可读 {read}/{total}"))
                .muted()
                .tooltip("仅搜索当前用户可读的启动参数，不含环境变量");
            return;
        };
        if total == 0 {
            return;
        }
        let mut label = format!("·  目录可读 {read}/{total}");
        if t.members > 0 {
            let cpu = t
                .cpu
                .map(|v| format!("{v:.1}%"))
                .unwrap_or_else(|| "—".into());
            let mem = t.memory.map(bytes).unwrap_or_else(|| "—".into());
            label.push_str(&format!(" · CPU {cpu} · 内存 {mem}"));
            if t.cpu_readable < t.members || t.memory_readable < t.members {
                label.push_str("（部分）");
            }
        }
        let help = format!(
            "仅匹配当前用户的工作目录及子目录，约每 5 秒复核。只合计匹配项，不含树中用于定位的祖先。CPU 可读 {}/{} · 内存可读 {}/{}，合计不是独占内存。工作目录不能证明项目归属。",
            t.cpu_readable, t.members, t.memory_readable, t.members
        );
        ui.text(label).muted().truncate().tooltip(help);
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.ready.is_some()
    }

    // The bundle already identifies the icon; only query socket owners.
    pub fn refresh_owners(
        &mut self,
        ui: &Ui,
        s: &Snapshot,
        sockets: &[pulse_core::connections::Socket],
    ) -> bool {
        let updated = self.receive(s);
        if self.pending.is_some() || self.generation == Some((s.generation, true)) {
            return updated;
        }
        self.generation = Some((s.generation, true));
        let owners: HashSet<_> = sockets.iter().map(|r| r.key).collect();
        self.entries.retain(|key, e| {
            owners.contains(key)
                && s.get(*key).is_some_and(|p| {
                    p.uid == Ok(e.uid) && p.name.as_deref().unwrap_or("") == e.name
                })
        });
        let jobs = owners
            .into_iter()
            .filter(|key| key.reliable() && !self.entries.contains_key(key))
            .filter_map(|key| {
                let p = s.get(key)?;
                Some(Job {
                    key,
                    uid: p.uid.ok()?,
                    name: p.name.clone().unwrap_or_default(),
                    role: false,
                    search: false,
                    group: true,
                })
            })
            .take(MAX_ENTRIES.saturating_sub(self.entries.len()))
            .collect();
        self.start(ui, jobs, String::new());
        updated
    }

    fn receive(&mut self, s: &Snapshot) -> bool {
        let Some(batch) = &self.pending else {
            return false;
        };
        let results = match batch.rx.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.failed = true;
                self.pending = None;
                return false;
            }
            Ok(results) => results,
        };
        let cancelled = batch.cancel.load(Ordering::Relaxed);
        self.pending = None;
        if cancelled {
            return false;
        }
        for (job, result) in results {
            let Some(p) = s.get(job.key) else { continue };
            if p.uid != Ok(job.uid) || p.name.as_deref().unwrap_or("") != job.name {
                continue;
            }
            let entry = self.entries.entry(job.key).or_insert_with(|| Entry {
                name: job.name,
                uid: job.uid,
                ..Entry::default()
            });
            if job.group {
                entry.app = result.app;
                entry.app_checked = true;
            }
            if job.role {
                if let Some(label) = result.role {
                    self.labels.insert(p, label);
                }
                entry.role_checked = true;
            }
            if job.search {
                entry.matched = result.matched;
                entry.search_checked = true;
            }
        }
        true
    }

    pub fn refresh(
        &mut self,
        ui: &mut Ui,
        s: &Snapshot,
        uid: u32,
        group: bool,
        query: &str,
        view: &mut View,
    ) -> bool {
        let root = project(query);
        let directory = root.is_some();
        // Invalid paths keep the filter active but must not trigger system calls.
        let search = root
            .map(|path| if valid_root(path) { path } else { "" })
            .or_else(|| needle(query));
        if directory != self.directory || search != self.query.as_deref() {
            self.directory = directory;
            self.last_directory_check = None;
            self.project_totals = None;
            if let Some(batch) = &self.pending {
                batch.cancel.store(true, Ordering::Relaxed);
            }
            self.query = search.map(str::to_owned);
            self.ready = search
                .filter(|q| !q.is_empty())
                .map(|_| Instant::now() + DEBOUNCE);
            self.generation = None;
            self.coverage = None;
            for entry in self.entries.values_mut() {
                entry.matched = None;
                entry.search_checked = false;
            }
            view.set_command_hits(search.map(|_| HashSet::new()));
        }
        let updated = self.receive(s);
        if let Some(at) = self.ready {
            if let Some(delay) = at.checked_duration_since(Instant::now()) {
                ui.request_repaint_after(delay);
                return updated;
            }
            self.ready = None;
        }
        if self.pending.is_some() || (!updated && self.generation == Some((s.generation, group))) {
            return updated;
        }
        // CWD can change without an exec. Recheck on a fresh snapshot, never
        // on an animation frame, and not more frequently than every five seconds.
        if directory
            && self.generation.is_none_or(|(g, _)| g != s.generation)
            && self
                .last_directory_check
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
        {
            self.last_directory_check = Some(Instant::now());
            for e in self.entries.values_mut() {
                // Keep the last result visible until the new batch replaces it.
                e.search_checked = false;
            }
        }
        self.generation = Some((s.generation, group));
        self.labels.retain(s);
        self.prune(s, group, search.is_some_and(|q| !q.is_empty()));
        let mut jobs = Vec::new();
        let mut hits = HashSet::new();
        let mut total = 0;
        let mut read = 0;
        let mut room = MAX_ENTRIES.saturating_sub(self.entries.len());
        for p in &s.rows {
            let Ok(owner) = p.uid else { continue };
            let own = owner == uid;
            let name = p.name.as_deref().unwrap_or("");
            let search = own && search.is_some_and(|q| !q.is_empty());
            let candidate = own && roles::candidate(name) && roles::webkit(name).is_none();
            // Plain list: most rows need neither an index lookup nor a job.
            if !search && !group && !candidate {
                continue;
            }
            let entry = self.entries.get(&p.key);
            if search {
                total += 1;
                if let Some(hit) = entry.and_then(|e| e.matched) {
                    read += 1;
                    if hit {
                        hits.insert(p.key);
                    }
                }
            }
            let role = candidate && !entry.is_some_and(|e| e.role_checked);
            let group = group && !entry.is_some_and(|e| e.app_checked);
            let search = search && !entry.is_some_and(|e| e.search_checked);
            if !p.key.reliable() || !(role || group || search) {
                continue;
            }
            if entry.is_none() {
                if room == 0 {
                    continue;
                }
                room -= 1;
            }
            jobs.push(Job {
                key: p.key,
                name: p.name.clone().unwrap_or_default(),
                uid: owner,
                role,
                group,
                search,
            });
        }
        if search.is_some() {
            if directory {
                self.project_totals =
                    Some(ResourceTotals::sum(hits.iter().filter_map(|k| s.get(*k))));
            }
            view.set_command_hits(Some(hits));
            self.coverage = Some((read, total));
        }
        let term = search.unwrap_or("");
        self.start(
            ui,
            jobs,
            if directory {
                term.to_owned()
            } else {
                term.to_lowercase()
            },
        );
        updated
    }

    fn start(&mut self, ui: &Ui, jobs: Vec<Job>, term: String) {
        if !jobs.is_empty() {
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let wake = ui.waker();
            let directory = self.directory;
            let spawned = std::thread::Builder::new()
                .name("pulse-index".into())
                .spawn(move || {
                    let results = jobs
                        .into_iter()
                        .take_while(|_| !stop.load(Ordering::Relaxed))
                        .map(|job| job.run(&term, directory))
                        .collect();
                    if tx.send(results).is_ok() {
                        wake.wake();
                    }
                });
            self.failed = spawned.is_err();
            if !self.failed {
                self.pending = Some(Batch { cancel, rx });
            }
        }
    }
}

#[cfg(test)]
impl Index {
    pub fn mock(&mut self, p: &Process, id: u64, name: &str, role: Option<&'static str>) {
        if let Some(label) = role {
            self.labels.insert(p, label);
        }
        self.entries.insert(
            p.key,
            Entry {
                name: p.name.clone().unwrap(),
                uid: p.uid.unwrap(),
                app: Some(Box::new(IndexedApp {
                    id,
                    name: name.to_string(),
                    icon: None,
                })),
                app_checked: true,
                role_checked: role.is_some(),
                role,
                ..Entry::default()
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_group_and_search_frees_only_unused_entries() {
        let app = crate::fixture::fixture();
        let snapshot = app.snapshot.as_ref().unwrap();
        let mut index = Index::default();
        let helper = &snapshot.rows[0];
        let result = &snapshot.rows[1];
        index.mock(helper, 1, "Demo", Some("渲染进程"));
        index.mock(result, 1, "Demo", None);
        index.entries.get_mut(&result.key).unwrap().search_checked = true;
        index.entries.reserve(1000);
        let full = index.entries.capacity();
        index.prune(snapshot, true, false);
        assert!(index.app(result).is_some());
        assert!(index.entries.capacity() < full);
        index.prune(snapshot, false, true);
        assert!(index.app(helper).is_none());
        assert!(!index.entry(helper).unwrap().app_checked);
        assert!(index.entry(result).is_some());
        index.prune(snapshot, false, false);
        assert!(index.entry(result).is_none());
        assert!(index.entry(helper).unwrap().role_checked);
        assert_eq!(index.role(helper), Some("渲染进程"));
    }

    #[test]
    fn project_requires_an_explicit_absolute_non_root_path() {
        assert_eq!(project("cwd:/Code/My App"), Some("/Code/My App"));
        assert_eq!(project("cmd:cwd:/Code"), None);
        assert!(valid_root("/Code/项目 1/"));
        for invalid in ["", "../src", "~", "/", "//", "/a/../b", "/a/./b", "/a\0b"] {
            assert!(!valid_root(invalid));
        }
    }

    #[test]
    fn command_is_a_literal_and_not_a_script() {
        let args = vec![
            b"node".to_vec(),
            b"worker.js".to_vec(),
            b"--port".to_vec(),
            b"2000".to_vec(),
        ];
        assert!(command_matches(&args, "worker.js --port 2000"));
        assert!(!command_matches(&args, "worker.*"));
        assert!(!command_matches(&args, ""));
        assert_eq!(needle("  cmd: npm run dev "), Some("npm run dev"));
        assert_eq!(needle("node"), None);
    }

    #[test]
    #[ignore = "local smoke check with a running Chrome/Electron application"]
    fn live_helpers() {
        let uid = pulse_macos::my_uid();
        let mut source = pulse_macos::Mac::default();
        let mut roles = std::collections::BTreeMap::new();
        let mut apps = HashMap::new();
        let mut matched = 0;
        for p in source.read(1).rows.unwrap() {
            if p.uid != Ok(uid) || !p.key.reliable() {
                continue;
            }
            let Ok(name) = p.name else { continue };
            if !name.contains("Helper")
                || !["Google Chrome", "Code ", "BaoCode", "Codex", "Cursor"]
                    .iter()
                    .any(|s| name.starts_with(s))
            {
                continue;
            }
            let job = Job {
                key: p.key,
                name,
                uid,
                role: true,
                group: true,
                search: true,
            };
            let (_, entry) = job.run("--type=", false);
            if let Some(app) = entry.app {
                *apps.entry(app.id).or_insert(0) += 1;
            }
            if entry.matched == Some(true) {
                matched += 1;
            }
            *roles
                .entry(entry.role.unwrap_or("unidentified"))
                .or_insert(0) += 1;
        }
        eprintln!(
            "app groups: {}, --type= matches: {matched}, roles: {roles:?}",
            apps.len()
        );
        assert!(matched > 0 && apps.values().any(|&n| n > 1) && roles.contains_key("渲染进程"));
    }
}
