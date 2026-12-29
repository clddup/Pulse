//! Foreground-only enrichment. Commands are consumed on a worker, never
//! indexed as strings or sent to the UI, preferences, logs or MCP.
use super::*;
use pulse_macos::diagnostics::BundleIcon;
use std::{
    collections::{HashMap, HashSet},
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
    name: String,
    uid: u32,
    app: Option<IndexedApp>,
    app_checked: bool,
    role: Option<&'static str>,
    role_checked: bool,
    matched: Option<bool>,
    search_checked: bool,
}

struct Job {
    key: ProcessKey,
    name: String,
    uid: u32,
    role: bool,
    group: bool,
    search: bool,
}

impl Job {
    fn run(self, needle: &str) -> (Self, Entry) {
        let mut entry = Entry::default();
        if self.group {
            if let Some((id, name, icon)) = pulse_macos::diagnostics::app_group(self.key) {
                entry.app = Some(IndexedApp {
                    id,
                    name,
                    icon: Some(icon),
                });
            }
            entry.app_checked = true;
        }
        if self.role || self.search {
            // The Darwin adapter verifies identity and owner before and after reading.
            let argv = pulse_macos::arguments(self.key).ok();
            if self.role {
                entry.role = argv.as_deref().and_then(roles::classify);
                entry.role_checked = true;
            }
            if self.search {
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
        self.entry(p)?.app.as_ref()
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
                    name: p.name.as_deref().unwrap_or("").into(),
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
        let search = needle(query);
        if search != self.query.as_deref() {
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
        self.generation = Some((s.generation, group));
        self.labels.retain(s);
        self.entries.retain(|key, e| {
            s.get(*key)
                .is_some_and(|p| p.uid == Ok(e.uid) && p.name.as_deref().unwrap_or("") == e.name)
        });
        let mut jobs = Vec::new();
        let mut hits = HashSet::new();
        let mut total = 0;
        let mut read = 0;
        let mut room = MAX_ENTRIES.saturating_sub(self.entries.len());
        for p in &s.rows {
            let Ok(owner) = p.uid else { continue };
            let own = owner == uid;
            let entry = self.entries.get(&p.key);
            let name = p.name.as_deref().unwrap_or("");
            let search = own && search.is_some_and(|q| !q.is_empty());
            if search {
                total += 1;
                if let Some(hit) = entry.and_then(|e| e.matched) {
                    read += 1;
                    if hit {
                        hits.insert(p.key);
                    }
                }
            }
            let role = own
                && roles::candidate(name)
                && roles::webkit(name).is_none()
                && !entry.is_some_and(|e| e.role_checked);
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
                name: name.into(),
                uid: owner,
                role,
                group,
                search,
            });
        }
        if search.is_some() {
            view.set_command_hits(Some(hits));
            self.coverage = Some((read, total));
        }
        self.start(ui, jobs, search.unwrap_or("").to_lowercase());
        updated
    }

    fn start(&mut self, ui: &Ui, jobs: Vec<Job>, term: String) {
        if !jobs.is_empty() {
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let wake = ui.waker();
            let spawned = std::thread::Builder::new()
                .name("pulse-index".into())
                .spawn(move || {
                    let results = jobs
                        .into_iter()
                        .take_while(|_| !stop.load(Ordering::Relaxed))
                        .map(|job| job.run(&term))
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
                app: Some(IndexedApp {
                    id,
                    name: name.to_string(),
                    icon: None,
                }),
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
            let (_, entry) = job.run("--type=");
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
