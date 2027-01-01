//! Darwin-only adapter. All out buffers are sized from the matching libc ABI.
#![allow(deprecated)]
pub mod connections;
pub mod diagnostics;
pub mod memory;
mod resources;
use libc::*;
use pulse_core::*;
use std::{
    collections::HashMap,
    ffi::CStr,
    mem::{size_of, zeroed},
    ptr::null_mut,
    time::Instant,
};

unsafe extern "C" {
    fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
}

pub fn my_uid() -> u32 {
    unsafe { geteuid() }
}

/// Directory lookups can block. Only call on a worker, never on the UI or sampler.
pub fn user_name(uid: u32) -> Option<String> {
    let mut record = std::mem::MaybeUninit::<passwd>::uninit();
    let mut result = null_mut();
    let mut buf = [0u8; 16384];
    // getpwuid_r writes the record and its strings into caller-owned storage.
    // Copy only the short name while both buffers are alive.
    let name = unsafe {
        let rc = getpwuid_r(
            uid,
            record.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut result,
        );
        if rc != 0 || result.is_null() || (*result).pw_name.is_null() || (*result).pw_uid != uid {
            return None;
        }
        CStr::from_ptr((*result).pw_name).to_str().ok()?
    };
    (!name.is_empty() && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

#[test]
fn resolves_root_account() {
    assert_eq!(user_name(0).as_deref(), Some("root"));
}

fn error() -> Missing {
    match std::io::Error::last_os_error().raw_os_error() {
        Some(EACCES | EPERM) => Missing::Denied,
        Some(ESRCH) => Missing::Gone,
        Some(ENOTSUP | ENOSYS) => Missing::Unsupported,
        _ => Missing::Failed,
    }
}
// Only called for C structs of integers with an all-zero valid representation.
unsafe fn sys<T>(name: &CStr) -> Field<T> {
    let mut n = size_of::<T>();
    let mut out: T = unsafe { zeroed() };
    if unsafe { sysctlbyname(name.as_ptr(), (&raw mut out).cast(), &mut n, null_mut(), 0) } != 0 {
        return Err(error());
    }
    if n != size_of::<T>() {
        return Err(Missing::Failed);
    }
    Ok(out)
}
fn pids() -> Field<Vec<i32>> {
    let mut n = unsafe { proc_listallpids(null_mut(), 0) };
    if n <= 0 {
        return Err(error());
    }
    for _ in 0..4 {
        n = n
            .checked_mul(2)
            .filter(|&v| v <= 2_000_000)
            .ok_or(Missing::Failed)?;
        let mut buf = vec![0i32; n as usize];
        let got = unsafe { proc_listallpids(buf.as_mut_ptr().cast(), n * 4) };
        if got <= 0 {
            return Err(error());
        }
        if got < n {
            buf.truncate(got as usize);
            buf.sort_unstable();
            buf.dedup();
            return Ok(buf);
        }
    }
    Err(Missing::Failed)
}
fn usage(pid: i32) -> Field<rusage_info_v0> {
    let mut data: rusage_info_v0 = unsafe { zeroed() };
    if unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V0, (&raw mut data).cast()) } != 0 {
        return Err(error());
    }
    Ok(data)
}
/// Same counters as the table, also available in zero-window lifecycle tests.
pub fn own_memory() -> Field<(u64, u64)> {
    let u = usage(std::process::id() as i32)?;
    Ok((u.ri_phys_footprint, u.ri_resident_size))
}

/// Live allocations, not the footprint reported by the process table.
pub fn own_heap_bytes() -> u64 {
    unsafe {
        let mut stats: malloc_statistics_t = zeroed();
        malloc_zone_statistics(null_mut(), &mut stats);
        stats.size_in_use as u64
    }
}

unsafe fn info<T>(pid: i32, flavor: i32) -> Field<T> {
    let mut data: T = unsafe { zeroed() };
    let size = size_of::<T>() as i32;
    let n = unsafe { proc_pidinfo(pid, flavor, 0, (&raw mut data).cast(), size) };
    if n <= 0 {
        return Err(error());
    }
    if n != size {
        return Err(Missing::Failed);
    }
    Ok(data)
}
fn bsd(pid: i32) -> Field<proc_bsdinfo> {
    unsafe { info(pid, PROC_PIDTBSDINFO) }
}
fn micros(p: proc_bsdinfo) -> Field<u64> {
    p.pbi_start_tvsec
        .checked_mul(1_000_000)
        .and_then(|v| v.checked_add(p.pbi_start_tvusec))
        .filter(|v| *v != 0)
        .ok_or(Missing::Failed)
}
fn name(p: proc_bsdinfo) -> Field<ProcessName> {
    if p.pbi_name[0] != 0 {
        decode_name(p.pbi_name)
    } else {
        decode_name(p.pbi_comm)
    }
}

// pbi_name has room for 31 bytes plus NUL. Compare the raw prefix, not a
// lossy UTF-8 conversion: the last byte can be in the middle of a character.
fn matches_name<const N: usize>(raw: [c_char; N], base: &str) -> bool {
    let len = raw.iter().position(|&b| b == 0).unwrap_or(N);
    len >= N - 1 && base.as_bytes().starts_with(&raw.map(|c| c as u8)[..len])
}

fn verified_name<const N: usize>(raw: [c_char; N], exe: &str) -> Option<ProcessName> {
    let base = exe.rsplit('/').next()?;
    // An exact 31-byte match is worth caching too: no suffix is missing.
    (matches_name(raw, base) && !base.chars().any(char::is_control)).then(|| base.into())
}

const MAX_CACHED_NAMES: usize = 256;

struct CachedName {
    start: u64,
    image: uuid_t,
    generation: u64,
    base: ProcessName,
}

impl CachedName {
    fn matches(&self, process: &rusage_info_v0, raw: [c_char; 32]) -> bool {
        self.start == process.ri_proc_start_abstime
            && self.image == process.ri_uuid
            && matches_name(raw, &self.base)
    }
}

#[test]
fn long_name_requires_same_process_image_and_prefix() {
    let mut sample: rusage_info_v0 = unsafe { zeroed() };
    sample.ri_proc_start_abstime = 42;
    sample.ri_uuid = [1; 16];
    let cached = CachedName {
        start: sample.ri_proc_start_abstime,
        image: sample.ri_uuid,
        generation: 1,
        base: "a".repeat(40).into(),
    };
    let mut raw = [b'a' as c_char; 32];
    raw[31] = 0;
    assert!(cached.matches(&sample, raw));
    sample.ri_proc_start_abstime += 1;
    assert!(!cached.matches(&sample, raw)); // reused PID
    sample.ri_proc_start_abstime -= 1;
    sample.ri_uuid[0] = 2;
    assert!(!cached.matches(&sample, raw)); // exec
    sample.ri_uuid[0] = 1;
    raw[30] = b'b' as c_char;
    assert!(!cached.matches(&sample, raw));
}

#[test]
#[ignore = "runs a temporary copy of /bin/sleep with a long basename on macOS"]
fn live_long_name_cache_lifecycle() {
    let dir = std::env::temp_dir().join(format!("pulse-name-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let base = "Pulse Test Helper (Long Process Name)";
    let exe = dir.join(base);
    std::fs::copy("/bin/sleep", &exe).unwrap();
    let mut child = std::process::Command::new(&exe).arg("10").spawn().unwrap();
    let pid = child.id() as i32;
    let mut mac = Mac::default();
    let cold = mac.row(pid, 1);
    let warm = mac.row(pid, 2);
    let cached = mac.names.get(&pid).map(|e| (e.generation, e.base.clone()));
    mac.read_system();
    let released = mac.names.capacity() == 0;
    mac.row(pid, 3);
    let rebuilt = mac.names.contains_key(&pid);
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_file(exe).unwrap();
    std::fs::remove_dir(dir).unwrap();
    mac.read(4).rows.unwrap();
    assert_eq!(cold.name.as_deref(), Ok(base));
    assert_eq!(cold.name, warm.name);
    assert_eq!(cached, Some((2, base.into())));
    assert_eq!(cold.name.unwrap().as_ptr(), warm.name.unwrap().as_ptr());
    assert!(released && rebuilt);
    assert!(!mac.names.contains_key(&pid));
}

#[test]
fn only_extend_matching_saturated_names() {
    let raw = |s: &str| {
        let mut out = [0; 32];
        for (slot, b) in out[..31].iter_mut().zip(s.bytes()) {
            *slot = b as c_char;
        }
        out
    };
    let renderer = "Google Chrome Helper (Aperitif Renderer)";
    let other = "Google Chrome Helper (Aperitif)";
    let unicode = "012345678901234567890123456789渲染";
    for full in [renderer, unicode] {
        assert_eq!(
            verified_name(raw(full), &format!("/app/{full}")).as_deref(),
            Some(full)
        );
    }
    assert_eq!(verified_name(raw(other), other).as_deref(), Some(other));
    assert_eq!(verified_name(raw(renderer), other), None);
    assert_eq!(verified_name(raw("node"), "node-extra"), None);
    assert_eq!(verified_name(raw(renderer), &format!("{renderer}\n")), None);
}

fn decode_name<const N: usize>(raw: [c_char; N]) -> Field<ProcessName> {
    // Both Darwin name fields are small inline arrays, not necessarily NUL-terminated.
    let end = raw.iter().position(|&c| c == 0).unwrap_or(N);
    if end == 0 {
        return Err(Missing::Failed);
    }
    let bytes = raw.map(|c| c as u8);
    Ok(ProcessName::new(String::from_utf8_lossy(&bytes[..end])))
}
#[test]
fn name_fields_are_bounded_and_lossy() {
    assert_eq!(decode_name([0; 16]), Err(Missing::Failed));
    assert_eq!(decode_name([65; 32]).unwrap(), "A".repeat(32));
    assert_eq!(decode_name([65, 0, 66]).unwrap(), "A");
    assert_eq!(decode_name([0xe5u8 as c_char, 0]).unwrap(), "�");
}
#[test]
fn process_names_stay_inline_or_share_long_utf8_storage() {
    assert!(size_of::<Field<ProcessName>>() <= size_of::<Field<String>>());
    let short = decode_name([65; 23]).unwrap();
    assert!(!short.is_heap_allocated());
    let full = "0123456789012345678901进程";
    let mut buf = [0; 32];
    for (ch, byte) in buf.iter_mut().zip(full.bytes()) {
        *ch = byte as c_char;
    }
    let long = decode_name(buf).unwrap();
    assert_eq!(long, full);
    let other = long.clone();
    assert_eq!(long.as_ptr(), other.as_ptr());
}
fn check(key: ProcessKey) -> Field<()> {
    if key.session != session_id() {
        return Err(Missing::Changed);
    }
    let ok = match key.start {
        Start::Mach(t) => usage(key.pid)?.ri_proc_start_abstime == t,
        Start::UnixMicros(t) => micros(bsd(key.pid)?)? == t,
        Start::Temporary(_) => return Err(Missing::Denied),
    };
    if ok { Ok(()) } else { Err(Missing::Changed) }
}
// Caller must verify process identity on both sides of this read.
fn read_path(pid: i32, bytes: &mut [u8]) -> Field<&str> {
    let n = unsafe { proc_pidpath(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    if n <= 0 {
        return Err(error());
    }
    std::str::from_utf8(bytes.get(..n as usize).ok_or(Missing::Failed)?)
        .map_err(|_| Missing::Failed)
}
pub fn path(key: ProcessKey) -> Field<String> {
    check(key)?;
    let mut bytes = [0; PROC_PIDPATHINFO_MAXSIZE as usize];
    let path = read_path(key.pid, &mut bytes)?;
    check(key)?;
    Ok(path.to_owned())
}

// Darwin returns argc, the saved executable path, NUL padding, then argv.
// Consume exactly argc terminated strings. Never iterate over the trailer.
fn parse_arguments(data: &[u8]) -> Field<Vec<Vec<u8>>> {
    let (count, rest) = data.split_first_chunk::<4>().ok_or(Missing::Failed)?;
    let count = i32::from_ne_bytes(*count);
    if count <= 0 || count as usize > rest.len() {
        return Err(Missing::Failed);
    }
    let path_end = rest.iter().position(|&b| b == 0).ok_or(Missing::Failed)?;
    // The saved path (including its terminator) is padded to a word
    // boundary on 64-bit Darwin. Scanning for the next nonzero byte would
    // skip an empty argv[0] and pull a value from the environment instead.
    let start = (path_end + 1).next_multiple_of(8);
    let (prefix, mut tail) = rest.split_at_checked(start).ok_or(Missing::Failed)?;
    if path_end == 0 || prefix[path_end..].iter().any(|&b| b != 0) {
        return Err(Missing::Failed);
    }
    let mut argv = Vec::new();
    for _ in 0..count {
        let end = tail.iter().position(|&b| b == 0).ok_or(Missing::Failed)?;
        argv.push(tail[..end].to_vec());
        tail = &tail[end + 1..];
    }
    Ok(argv)
}

#[test]
fn arguments_stop_at_count_even_with_empty_first_argument() {
    let mut data = 3i32.to_ne_bytes().to_vec();
    data.extend_from_slice(b"/bin/sh\0\0-c\0hello\0EXAMPLE=value\0");
    assert_eq!(
        parse_arguments(&data).unwrap(),
        [b"".as_slice(), b"-c", b"hello"]
    );
    assert_eq!(parse_arguments(&data[..21]), Err(Missing::Failed));
    assert_eq!(parse_arguments(&[]), Err(Missing::Failed));
    data[..4].fill(0);
    assert_eq!(parse_arguments(&data), Err(Missing::Failed));
}

fn check_owned(key: ProcessKey) -> Field<()> {
    check(key)?;
    let meta = bsd(key.pid)?;
    if meta.pbi_pid != key.pid as u32 || meta.pbi_uid != my_uid() {
        return Err(Missing::Denied);
    }
    Ok(())
}

fn with_working_directory<T>(
    key: ProcessKey,
    read: impl FnOnce(&std::path::Path) -> Field<T>,
) -> Field<T> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};
    check_owned(key)?;
    let data: proc_vnodepathinfo = unsafe { info(key.pid, PROC_PIDVNODEPATHINFO)? };
    check_owned(key)?;
    let bytes = data.pvi_cdir.vip_path.map(|row| row.map(|b| b as u8));
    let cwd = CStr::from_bytes_until_nul(bytes.as_flattened()).map_err(|_| Missing::Failed)?;
    let cwd = Path::new(OsStr::from_bytes(cwd.to_bytes()));
    if !cwd.is_absolute() {
        return Err(Missing::Failed);
    }
    read(cwd)
}

/// Only return a match bit. The path stays on the local search worker.
pub fn working_directory_matches(key: ProcessKey, root: &std::path::Path) -> Field<bool> {
    with_working_directory(key, |cwd| Ok(cwd.starts_with(root)))
}

/// One local inspector read, not a record of the launch directory.
pub fn working_directory(key: ProcessKey) -> Field<String> {
    with_working_directory(key, |cwd| {
        cwd.to_str()
            .filter(|s| !s.chars().any(char::is_control))
            .map(str::to_owned)
            .ok_or(Missing::Unsupported)
    })
}

/// For local inspector, role detection and explicit command search workers.
/// Never return the environment or expose these arguments to MCP.
pub fn arguments(key: ProcessKey) -> Field<Vec<Vec<u8>>> {
    check_owned(key)?;
    let mut mib = [CTL_KERN, KERN_PROCARGS2, key.pid];
    // A NULL output asks Darwin for this process's byte count. kern.argmax
    // is a system-wide maximum, not the size of each result in a search.
    let mut needed = 0;
    if unsafe { sysctl(mib.as_mut_ptr(), 3, null_mut(), &mut needed, null_mut(), 0) } != 0 {
        return Err(error());
    }
    if !(size_of::<i32>()..=4 * 1024 * 1024).contains(&needed) {
        return Err(Missing::Unsupported);
    }
    // A short buffer can succeed with a truncated result. Leave one extra
    // word so growth between the two calls cannot look like an exact fit.
    let mut buffer = vec![0u8; needed + size_of::<usize>()];
    let mut size = buffer.len();
    if unsafe {
        sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            null_mut(),
            0,
        )
    } != 0
    {
        return Err(error());
    }
    check_owned(key)?;
    if size > needed {
        return Err(Missing::Changed);
    }
    parse_arguments(&buffer[..size])
}

pub struct Mac {
    names: HashMap<i32, CachedName>,
    network: std::sync::Arc<std::sync::atomic::AtomicBool>,
    session: u64,
    host: mach_port_t,
    timebase: mach_timebase_info,
    page: u64,
}
impl Drop for Mac {
    fn drop(&mut self) {
        unsafe {
            mach_port_deallocate(mach_task_self(), self.host);
        }
    }
}
fn session_id() -> u64 {
    // The app cannot survive a reboot; when sysctl is denied use a single
    // in-process epoch shared by the sampler and all identity checks.
    static ID: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe {
        sys::<timeval>(c"kern.boottime")
            .map(|t| t.tv_sec as u64)
            .unwrap_or_else(|_| mach_absolute_time())
    })
}
impl Default for Mac {
    fn default() -> Self {
        unsafe {
            let mut timebase = zeroed();
            mach_timebase_info(&mut timebase);
            Self {
                names: HashMap::new(),
                network: Default::default(),
                session: session_id(),
                host: mach_host_self(),
                timebase,
                page: sysconf(_SC_PAGESIZE).try_into().unwrap_or(0),
            }
        }
    }
}
impl Mac {
    pub fn with_network(network: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        let mut mac = Self::default();
        mac.network = network;
        mac
    }
    fn ticks(&self) -> Field<Ticks> {
        let (mut cores, mut count, mut ptr) = (0, 0, null_mut());
        if unsafe {
            host_processor_info(
                self.host,
                PROCESSOR_CPU_LOAD_INFO,
                &mut cores,
                &mut ptr,
                &mut count,
            )
        } != 0
            || ptr.is_null()
        {
            return Err(Missing::Failed);
        }
        let result = if cores > 0 && count == cores * 4 {
            // The kernel returns count integer_t values in a caller-owned VM mapping.
            let raw = unsafe { std::slice::from_raw_parts(ptr.cast::<u32>(), count as usize) };
            Ok(raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| [c[0], c[3], c[1], c[2]])
                .collect())
        } else {
            Err(Missing::Failed)
        };
        unsafe {
            vm_deallocate(
                mach_task_self(),
                ptr as _,
                (count as usize * size_of::<integer_t>()) as _,
            );
        }
        result
    }
    fn pages(&self) -> Field<Pages> {
        let mut v: vm_statistics64 = unsafe { zeroed() };
        let mut n = HOST_VM_INFO64_COUNT;
        if unsafe { host_statistics64(self.host, HOST_VM_INFO64, (&raw mut v).cast(), &mut n) } != 0
            || (n as usize) * 4 < std::mem::offset_of!(vm_statistics64, internal_page_count) + 4
        {
            return Err(Missing::Failed);
        }
        Ok(Pages {
            internal: v.internal_page_count.into(),
            purgeable: v.purgeable_count.into(),
            wired: v.wire_count.into(),
            compressed: v.compressor_page_count.into(),
            size: self.page,
        })
    }
    fn row(&mut self, pid: i32, generation: u64) -> Process {
        let before = usage(pid);
        let all: Field<proc_taskallinfo> = unsafe { info(pid, PROC_PIDTASKALLINFO) };
        let mut meta = all.map(|v| v.pbsd).or_else(|_| bsd(pid));
        // Darwin may expose the short record without granting access to start time.
        // Never use a short record alone as a cross-snapshot identity.
        let short = if matches!(meta, Err(Missing::Denied | Missing::Failed)) {
            unsafe { info::<proc_bsdshortinfo>(pid, PROC_PIDT_SHORTBSDINFO) }
                .ok()
                .filter(|v| v.pbsi_pid == pid as u32)
        } else {
            None
        };
        let mut task = all.map(|v| v.ptinfo);
        let mut resources = Resources::default();
        let mut full_name = None;
        let mut r = before.and_then(|first| {
            // Reuse the surrounding start-time and image checks. Never infer
            // a suffix from the name alone or expose a directory in the list.
            let raw = meta
                .as_ref()
                .ok()
                .filter(|b| {
                    b.pbi_pid == pid as u32
                        && first.ri_proc_start_abstime != 0
                        && b.pbi_name[b.pbi_name.len() - 2] != 0
                })
                .map(|b| b.pbi_name);
            let cached = raw.and_then(|raw| {
                self.names
                    .get_mut(&pid)
                    .filter(|entry| entry.matches(&first, raw))
            });
            let fresh = raw.filter(|_| cached.is_none()).and_then(|raw| {
                let mut bytes = [0; PROC_PIDPATHINFO_MAXSIZE as usize];
                verified_name(raw, read_path(pid, &mut bytes).ok()?)
            });
            let (last, counters) = resources::usage(pid)?;
            if first.ri_proc_start_abstime != last.ri_proc_start_abstime
                || first.ri_uuid != last.ri_uuid
            {
                return Err(Missing::Changed);
            }
            // Commit only after both identity reads agree, including on hits.
            if let Some(entry) = cached {
                entry.generation = generation;
                full_name = Some(entry.base.clone());
            } else if let Some(base) = fresh {
                if first.ri_uuid != [0; 16] && self.names.len() < MAX_CACHED_NAMES {
                    self.names.insert(
                        pid,
                        CachedName {
                            start: first.ri_proc_start_abstime,
                            image: first.ri_uuid,
                            generation,
                            base: base.clone(),
                        },
                    );
                }
                full_name = Some(base);
            }
            resources = counters;
            Ok(last)
        });
        let at = Instant::now();
        if matches!(r, Err(Missing::Changed | Missing::Gone))
            || meta.is_ok_and(|b| b.pbi_pid != pid as u32)
        {
            meta = Err(Missing::Changed);
            task = Err(Missing::Changed);
            r = Err(Missing::Changed);
        }
        let short = short.filter(|_| !matches!(meta, Err(Missing::Changed)));
        let started = meta.and_then(micros);
        let start = match r {
            Ok(v) if v.ri_proc_start_abstime != 0 => Start::Mach(v.ri_proc_start_abstime),
            _ => started
                .map(Start::UnixMicros)
                .unwrap_or(Start::Temporary(generation)),
        };
        let cpu_ns = r.and_then(|v| {
            let ticks = u128::from(v.ri_system_time) + u128::from(v.ri_user_time);
            (ticks * self.timebase.numer as u128)
                .checked_div(self.timebase.denom as u128)
                .and_then(|v| v.try_into().ok())
                .ok_or(Missing::Failed)
        });
        Process {
            resources: match r {
                Ok(_) => resources,
                Err(e) => Resources {
                    disk: Traffic::missing(e),
                    energy_nj: Err(e),
                    wakeups: Err(e),
                    ..Resources::default()
                },
            },
            key: ProcessKey {
                session: self.session,
                pid,
                start,
            },
            at,
            name: full_name.map_or_else(
                || short.map_or_else(|| meta.and_then(name), |b| decode_name(b.pbsi_comm)),
                Ok,
            ),
            uid: short.map_or_else(|| meta.map(|b| b.pbi_uid), |b| Ok(b.pbsi_uid)),
            ppid: short.map_or_else(|| meta.map(|b| b.pbi_ppid), |b| Ok(b.pbsi_ppid)),
            started,
            cpu_ns,
            cpu: Err(Missing::Baseline),
            memory: r.map(|v| v.ri_phys_footprint),
            rss: r
                .map(|v| v.ri_resident_size)
                .or_else(|_| task.map(|t| t.pti_resident_size)),
            threads: task.and_then(|t| t.pti_threadnum.try_into().map_err(|_| Missing::Failed)),
        }
    }
    fn system_snapshot(&self) -> Raw {
        Raw {
            resources: SystemResources::default(),
            ticks: self.ticks(),
            pages: self.pages(),
            total: unsafe { sys(c"hw.memsize") },
            swap: unsafe { sys::<xsw_usage>(c"vm.swapusage") }.map(|v| v.xsu_used),
            rows: Ok(Vec::new()),
        }
    }
}
impl Source for Mac {
    fn read_system(&mut self) -> Raw {
        self.names = HashMap::new();
        self.system_snapshot()
    }
    fn read(&mut self, generation: u64) -> Raw {
        let mut raw = self.system_snapshot();
        raw.resources = resources::system();
        raw.rows = pids().map(|ids| ids.into_iter().map(|p| self.row(p, generation)).collect());
        self.names.retain(|_, entry| entry.generation == generation);
        if self.network.load(std::sync::atomic::Ordering::Relaxed)
            && let Ok(rows) = &mut raw.rows
        {
            resources::network_rows(rows);
        }
        raw
    }
}

pub const ICON_SIZE: u32 = 96;
pub const THUMBNAIL_SIZE: u32 = 32;
/// Resolve only this process's own bundle or AppKit icon, guarded against PID reuse.
pub fn application_icon(key: ProcessKey, size: u32) -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn pulse_application_icon(pid: i32, output: *mut u8, size: usize) -> i32;
    }
    check(key).ok()?;
    let rgba = icon_pixels(size, |out, side| unsafe {
        pulse_application_icon(key.pid, out, side)
    })?;
    check(key).ok()?;
    Some(rgba)
}

/// Main-thread control template, tinted for the CPUI surface.
pub fn symbol_icon(name: &CStr, rgb: [u8; 3], pixels: u32) -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn pulse_symbol_icon(name: *const c_char, output: *mut u8, size: usize) -> i32;
    }
    if !(1..=ICON_SIZE).contains(&pixels) {
        return None;
    }
    let side = pixels as usize;
    let mut rgba = vec![0; side * side * 4];
    // Only the coverage mask is used, so the RGB channels need no unpremultiplication.
    if unsafe { pulse_symbol_icon(name.as_ptr(), rgba.as_mut_ptr(), side) } == 0 {
        return None;
    }
    for p in rgba.as_chunks_mut::<4>().0 {
        p[..3].copy_from_slice(&rgb);
    }
    Some(rgba)
}

/// macOS's generic application icon, independent of any particular PID.
pub fn placeholder_icon() -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn pulse_placeholder_icon(output: *mut u8, size: usize) -> i32;
    }
    icon_pixels(ICON_SIZE, |out, side| unsafe {
        pulse_placeholder_icon(out, side)
    })
}

/// Look up a known bundle for the synthetic preview. Not a process-name fallback.
pub fn installed_icon(identifier: &CStr) -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn pulse_installed_icon(id: *const c_char, output: *mut u8, size: usize) -> i32;
    }
    icon_pixels(ICON_SIZE, |out, side| unsafe {
        pulse_installed_icon(identifier.as_ptr(), out, side)
    })
}

fn icon_pixels(size: u32, draw: impl FnOnce(*mut u8, usize) -> i32) -> Option<Vec<u8>> {
    if !matches!(size, THUMBNAIL_SIZE | ICON_SIZE) {
        return None;
    }
    let side = size as usize;
    let mut rgba = vec![0; side * side * 4];
    // The bridge writes side rows of side RGBA pixels and retains no pointer.
    if draw(rgba.as_mut_ptr(), side) == 0 {
        return None;
    }
    // A successful native draw can still be wholly transparent. Treat it as
    // a miss so the caller can keep the thumbnail or display a placeholder.
    let mut visible = false;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let a = u16::from(pixel[3]);
        visible |= a != 0;
        if a > 0 && a < 255 {
            for c in &mut pixel[..3] {
                *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    visible.then_some(rgba)
}
pub mod exit;
pub mod toolbar;

#[test]
fn transparent_native_icon_is_a_miss_at_both_sizes() {
    for size in [THUMBNAIL_SIZE, ICON_SIZE] {
        assert!(icon_pixels(size, |_, _| 1).is_none());
        let pixels = icon_pixels(size, |out, _| {
            // SAFETY: the bridge provides at least one zeroed RGBA pixel.
            unsafe { out.add(3).write(255) };
            1
        })
        .unwrap();
        assert_eq!(&pixels[..4], &[0, 0, 0, 255]);
    }
}
