//! Opt-in, read-only sources for the desktop host. No AppKit calls on workers.
use super::*;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::CString,
    fs,
    hash::{BuildHasher, RandomState},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{Arc, OnceLock},
};

unsafe extern "C" {
    fn pulse_gpu() -> i32;
    fn pulse_signature(pid: i32) -> *mut c_char;
    fn pulse_plist(data: *const u8, len: usize, app: i32) -> *mut c_char;
    fn pulse_login_items() -> *mut c_char;
}

// All metadata paths use strndup, never an autoreleased pointer.
unsafe fn decode(ptr: *mut c_char) -> Option<Value> {
    if ptr.is_null() {
        return None;
    }
    let value = serde_json::from_slice(unsafe { CStr::from_ptr(ptr) }.to_bytes()).ok();
    unsafe { free(ptr.cast()) };
    value
}

pub fn gpu() -> Option<u8> {
    u8::try_from(unsafe { pulse_gpu() })
        .ok()
        .filter(|n| *n <= 100)
}
pub fn owned(key: ProcessKey) -> bool {
    check(key).is_ok()
        && bsd(key.pid).is_ok_and(|v| v.pbi_uid == my_uid() && v.pbi_pid == key.pid as u32)
}
pub fn counters() -> Field<HashMap<i32, [u64; 2]>> {
    Ok(resources::parse(&resources::nettop()?)?
        .into_iter()
        .filter_map(|(k, v)| Some((k, v.ok()?)))
        .collect())
}

fn plist(path: &Path, app: bool) -> Option<Value> {
    const MAX: u64 = 256 * 1024;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | O_NOFOLLOW_ANY)
        .open(path)
        .ok()?;
    let m = file.metadata().ok()?;
    if !m.is_file() || m.len() > MAX {
        return None;
    }
    let mut data = Vec::new();
    file.take(MAX + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > MAX {
        return None;
    }
    unsafe { decode(pulse_plist(data.as_ptr(), data.len(), app.into())) }
}

fn safe_path(executable: &Path, home: &Path) -> String {
    if [
        "/Applications",
        "/System/Applications",
        "/System/Library/CoreServices",
        "/usr/bin",
        "/usr/sbin",
        "/bin",
        "/sbin",
    ]
    .iter()
    .any(|root| executable.starts_with(root))
    {
        return executable.to_string_lossy().into_owned();
    }
    if let Ok(rest) = executable.strip_prefix(home) {
        if rest.starts_with("Applications") && rest.to_string_lossy().contains(".app/Contents/") {
            return format!("~/{}", rest.display());
        }
        return format!(
            "~/…/{}",
            executable.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    "…".into()
}

/// Opaque handle to the verified outer .app, never a helper executable.
#[derive(Clone)]
pub struct BundleIcon(Arc<CStr>);

impl BundleIcon {
    pub fn thumbnail(&self) -> Option<Vec<u8>> {
        unsafe extern "C" {
            fn pulse_bundle_icon(root: *const c_char, output: *mut u8, size: usize) -> i32;
        }
        icon_pixels(THUMBNAIL_SIZE, |out, side| unsafe {
            pulse_bundle_icon(self.0.as_ptr(), out, side)
        })
    }
}

/// Same outer bundle boundary as MCP. Run on a worker (plist I/O).
pub fn app_group(key: ProcessKey) -> Option<(u64, String, BundleIcon)> {
    let raw = path(key).ok()?;
    let root = outer_app(Path::new(&raw))?;
    let (id, name, _) = bundle_parts(root)?;
    let icon = BundleIcon(CString::new(root.to_str()?).ok()?.into());
    (path(key).ok()? == raw).then_some((id, name, icon))
}

fn outer_app(exe: &Path) -> Option<&Path> {
    let root = exe
        .ancestors()
        .filter(|a| {
            a.extension().is_some_and(|s| s == "app") && exe.starts_with(a.join("Contents"))
        })
        .last()?;
    if root.starts_with("/Volumes") || root.starts_with("/Network") {
        return None;
    }
    Some(root)
}

fn bundle_parts(root: &Path) -> Option<(u64, String, Value)> {
    static SALT: OnceLock<RandomState> = OnceLock::new();
    let app = plist(&root.join("Contents/Info.plist"), true)?;
    let meta = root.symlink_metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }
    let id = SALT.get_or_init(RandomState::new).hash_one((
        meta.dev(),
        meta.ino(),
        app["bundle_id"].as_str()?,
    ));
    Some((id, root.file_stem()?.to_str()?.to_owned(), app))
}

fn bundle(exe: &Path) -> Option<Value> {
    let (id, name, mut app) = bundle_parts(outer_app(exe)?)?;
    app["app_ref"] = json!(format!("a{id:016x}"));
    app["name"] = json!(name);
    Some(app)
}
pub fn identity(key: ProcessKey, full: bool) -> Option<Value> {
    if !owned(key) {
        return None;
    }
    let raw = path(key).ok()?;
    let exe = Path::new(&raw);
    let mut info = json!({"app":bundle(exe)});
    if full {
        info["signature"] = unsafe { decode(pulse_signature(key.pid)) }.unwrap_or_default();
        info["path"] = json!(safe_path(exe, &std::env::home_dir()?));
    }
    (owned(key) && path(key).ok()? == raw).then_some(info)
}

fn inventory_result(
    rows: Vec<Value>,
    checked: &[&str],
    unavailable: &[&str],
    skipped: usize,
) -> Value {
    // json! serializes interpolated values by reference. Move the already
    // constructed rows into the batch instead of rebuilding up to 4096 objects.
    let mut result = json!({"checked":checked,"unavailable":unavailable,"skipped":skipped});
    result["items"] = Value::Array(rows);
    result
}

fn services(data: &[u8], system: bool) -> Option<Value> {
    let text = std::str::from_utf8(data).ok()?;
    let (lines, scope, source) = if system {
        // Only consume this specific table. Ignore environment and all other sections.
        let (_, tail) = text.split_once("\n\tservices = {\n")?;
        let (body, _) = tail.split_once("\n\t}")?;
        (body.lines(), "system", "launchctl print system")
    } else {
        let mut lines = text.lines();
        if lines.next()?.split_whitespace().collect::<Vec<_>>() != ["PID", "Status", "Label"] {
            return None;
        }
        (lines, "user", "launchctl list")
    };
    let mut rows = vec![];
    let mut skipped = 0;
    for line in lines {
        let cols: Vec<_> = if system {
            line.split_whitespace().collect()
        } else {
            line.splitn(3, '\t').collect()
        };
        if cols.len() != 3
            || (system && cols[0].parse::<u32>().is_err())
            || cols[2].is_empty()
            || cols[2].len() > 256
            || cols[2].contains(['/', '\t'])
            || rows.len() >= 4096
        {
            skipped += 1;
            continue;
        }
        let pid = cols[0].parse::<i32>().ok().filter(|v| *v > 0);
        let state = if pid.is_some() {
            "running"
        } else if cols[0] == "-" || cols[0] == "0" {
            "loaded_idle"
        } else {
            "unknown"
        };
        rows.push(
            json!({"scope":scope,"label":cols[2],"pid":pid,"state":state,
           "last_status":cols[1].parse::<i32>().ok(),"source":source}),
        );
    }
    if skipped > 0 && rows.is_empty() {
        return None;
    }
    Some(inventory_result(rows, &[source], &[], skipped))
}

// A plist alone says nothing about launchd overrides. Only accept exact,
// explicit states, and never infer approval from the absence of a label.
fn overrides(data: &[u8]) -> Option<HashMap<&str, &str>> {
    let text = std::str::from_utf8(data).ok()?.trim();
    let body = text
        .strip_prefix("disabled services = {")?
        .strip_suffix('}')?;
    let mut out = HashMap::new();
    for line in body.lines() {
        let Some((label, status)) = line.trim().split_once(" => ") else {
            continue;
        };
        if let Some(label) = label.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
            && matches!(status, "enabled" | "disabled")
        {
            out.insert(label, status);
        }
    }
    Some(out)
}

pub fn inventory(startup: bool, system: bool, active: &dyn Fn() -> bool) -> Option<Value> {
    if !startup {
        let args: &[&str] = if system {
            &["print", "system"]
        } else {
            &["list"]
        };
        return services(
            &resources::bounded_output("/bin/launchctl", args).ok()?,
            system,
        );
    }
    let mut rows = vec![];
    let mut checked = vec![];
    let mut unavailable = vec!["modern_background_items"];
    let mut skipped = 0;
    let dirs = if system {
        vec![
            "/Library/LaunchAgents",
            "/Library/LaunchDaemons",
            "/System/Library/LaunchAgents",
            "/System/Library/LaunchDaemons",
        ]
    } else {
        if let Some(Value::Array(names)) = unsafe { decode(pulse_login_items()) } {
            checked.push("legacy_login");
            for name in names.into_iter().take(512) {
                rows.push(json!({"scope":"user","kind":"login","label":name,"source":"legacy_login","enabled":"unknown","triggers":["login"]}));
            }
        } else {
            unavailable.push("legacy_login")
        }
        vec!["~/Library/LaunchAgents"]
    };
    for dir in dirs {
        if !active() {
            return None;
        }
        let base = if let Some(sub) = dir.strip_prefix("~/") {
            std::env::home_dir()?.join(sub)
        } else {
            dir.into()
        };
        let Ok(files) = fs::canonicalize(&base).and_then(|real| {
            if real == base {
                fs::read_dir(real)
            } else {
                Err(std::io::ErrorKind::PermissionDenied.into())
            }
        }) else {
            unavailable.push(dir);
            continue;
        };
        checked.push(dir);
        for entry in files {
            if !active() {
                return None;
            }
            let Ok(entry) = entry else {
                skipped += 1;
                continue;
            };
            let file = entry.path();
            if file.extension().is_none_or(|s| s != "plist") {
                continue;
            }
            if rows.len() >= 4096 {
                skipped += 1;
                break;
            }
            let Some(mut v) = plist(&file, false) else {
                skipped += 1;
                continue;
            };
            v["scope"] = json!(if system { "system" } else { "user" });
            v["source"] = json!(dir);
            v["kind"] = json!(if dir.ends_with("Daemons") {
                "launch_daemon"
            } else {
                "launch_agent"
            });
            v["enabled"] = json!("unknown");
            rows.push(v);
        }
    }
    if !checked.is_empty() && active() {
        let domain = if system {
            "system".to_owned()
        } else {
            format!("gui/{}", my_uid())
        };
        let output = resources::bounded_output("/bin/launchctl", &["print-disabled", &domain]);
        if let Some(map) = output.as_deref().ok().and_then(overrides) {
            checked.push("launchctl print-disabled");
            for row in &mut rows {
                if ((system && row["kind"] == "launch_daemon")
                    || (!system && row["kind"] == "launch_agent"))
                    && let Some(label) = row["label"].as_str()
                    && let Some(status) = map.get(label)
                {
                    row["enabled"] = json!(status);
                    row["enabled_source"] = json!("launchctl print-disabled");
                }
            }
        } else {
            unavailable.push("launchctl print-disabled")
        }
    }
    if checked.is_empty() {
        return None;
    }
    Some(inventory_result(rows, &checked, &unavailable, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_icon_uses_the_outer_bundle_not_a_nested_helper() {
        let helper = Path::new(
            "/Applications/示例.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper",
        );
        assert_eq!(outer_app(helper), Some(Path::new("/Applications/示例.app")));
        for path in [
            "/usr/bin/tool",
            "/Applications/Fake.app/other/tool",
            "/Volumes/disk/X.app/Contents/MacOS/X",
            "/Network/X.app/Contents/MacOS/X",
        ] {
            assert!(outer_app(Path::new(path)).is_none());
        }
    }

    #[test]
    fn inventory_reuses_rows_and_preserves_coverage() {
        let rows = vec![json!({"label":"demo","triggers":["load"]})];
        let storage = rows.as_ptr();
        let result = inventory_result(rows, &["one"], &["two"], 3);
        assert_eq!(result["items"].as_array().unwrap().as_ptr(), storage);
        assert_eq!(
            result,
            json!({
                "items":[{"label":"demo","triggers":["load"]}],
                "checked":["one"],"unavailable":["two"],"skipped":3
            })
        );
    }

    #[test]
    fn service_tables_are_strict_and_ignore_unrelated_sections() {
        assert!(services(b"unexpected", false).is_none());
        let u = services(b"PID\tStatus\tLabel\n-\t1\tapp.a\n42\t0\tapp.b\n", false).unwrap();
        assert_eq!(u["items"][0]["state"], "loaded_idle");
        assert_eq!(u["items"][1]["pid"], 42);
        let system=services(b"system = {\n\tservices = {\n\t\t   0  - \tapp.idle\n\t\t   44  2 \tapp.active\n\t}\n\tother = {\n\t\t22 1 secret\n\t}\n}",true).unwrap();
        assert_eq!(system["items"].as_array().unwrap().len(), 2);
        assert_eq!(system["items"][1]["state"], "running");
        assert!(!system.to_string().contains("secret"));
        assert!(services(b"\n\tservices = {\n\t\t1 - incomplete", true).is_none());
    }
    #[test]
    fn no_arguments_or_private_directories() {
        let data = br#"<?xml version="1.0"?><plist version="1.0"><dict>
            <key>Label</key><string>sample</string><key>ProgramArguments</key>
            <array><string>not-for-output</string></array><key>RunAtLoad</key><true/>
            </dict></plist>"#;
        let v = unsafe { decode(pulse_plist(data.as_ptr(), data.len(), 0)) }.unwrap();
        assert_eq!(v, json!({"label":"sample","triggers":["load"]}));
        let home = Path::new("/Users/me");
        assert_eq!(
            safe_path(Path::new("/Users/me/work/project/tool"), home),
            "~/…/tool"
        );
        assert_eq!(safe_path(Path::new("/Users/another/tool"), home), "…");
        assert_eq!(safe_path(Path::new("/Volumes/shared/app"), home), "…");
        assert_eq!(safe_path(Path::new("/ApplicationsFake/file"), home), "…");
    }

    #[test]
    #[ignore = "Read-only desktop integration. Logs counts only."]
    fn live_diagnostics() {
        let pid = std::process::id() as i32;
        let key = ProcessKey {
            pid,
            session: session_id(),
            start: Start::Mach(usage(pid).unwrap().ri_proc_start_abstime),
        };
        assert!(identity(key, true).unwrap()["signature"].is_object());
        assert!(!owned(ProcessKey {
            start: Start::Temporary(0),
            ..key
        }));
        let gpu = gpu();
        eprintln!(
            "gpu={gpu:?}; network counters={}",
            counters().unwrap().len()
        );
        let app = bundle(Path::new(
            "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
        ))
        .unwrap();
        assert_eq!(app["bundle_id"], "com.apple.finder");
        for startup in [false, true] {
            for system in [false, true] {
                let now = Instant::now();
                let result = inventory(startup, system, &|| true).unwrap();
                let rows = result["items"].as_array().unwrap();
                eprintln!(
                    "startup={startup} system={system} took={:?} rows={} skipped={} unavailable={}",
                    now.elapsed(),
                    rows.len(),
                    result["skipped"],
                    result["unavailable"]
                );
                if !startup {
                    assert!(!rows.is_empty());
                }
            }
        }
    }
}
