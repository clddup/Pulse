//! Darwin-only adapter. All out buffers are sized from the matching libc ABI.
#![allow(deprecated)]
pub mod diagnostics;
pub mod memory;
mod resources;
use libc::*;
use pulse_core::*;
use std::{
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
fn name(p: proc_bsdinfo) -> Field<String> {
    if p.pbi_name[0] != 0 {
        decode_name(p.pbi_name)
    } else {
        decode_name(p.pbi_comm)
    }
}
fn decode_name<const N: usize>(raw: [c_char; N]) -> Field<String> {
    // Both Darwin name fields are small inline arrays, not necessarily NUL-terminated.
    let end = raw.iter().position(|&c| c == 0).unwrap_or(N);
    if end == 0 {
        return Err(Missing::Failed);
    }
    let bytes = raw.map(|c| c as u8);
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}
#[test]
fn name_fields_are_bounded_and_lossy() {
    assert_eq!(decode_name([0; 16]), Err(Missing::Failed));
    assert_eq!(decode_name([65; 32]).unwrap(), "A".repeat(32));
    assert_eq!(decode_name([65, 0, 66]).unwrap(), "A");
    assert_eq!(decode_name([0xe5u8 as c_char, 0]).unwrap(), "�");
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
pub fn path(key: ProcessKey) -> Field<String> {
    check(key)?;
    let mut bytes = vec![0; PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { proc_pidpath(key.pid, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    if n <= 0 {
        return Err(error());
    }
    check(key)?;
    bytes.truncate(n as usize);
    String::from_utf8(bytes).map_err(|_| Missing::Failed)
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

/// Only called by the inspector worker for the selected process or its
/// verified parent. A missing command must not suppress the executable path.
pub fn arguments(key: ProcessKey) -> Field<Vec<Vec<u8>>> {
    let verify = || {
        check(key)?;
        let meta = bsd(key.pid)?;
        if meta.pbi_pid != key.pid as u32 || meta.pbi_uid != my_uid() {
            return Err(Missing::Denied);
        }
        Ok(())
    };
    verify()?;
    let limit: i32 = unsafe { sys(c"kern.argmax")? };
    if !(1..=4 * 1024 * 1024).contains(&limit) {
        return Err(Missing::Unsupported);
    }
    let mut buffer = vec![0u8; limit as usize];
    let mut size = buffer.len();
    let mut mib = [CTL_KERN, KERN_PROCARGS2, key.pid];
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
    verify()?;
    parse_arguments(buffer.get(..size).ok_or(Missing::Failed)?)
}

pub struct Mac {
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
    fn row(&self, pid: i32, generation: u64) -> Process {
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
        let mut r = before.and_then(|first| {
            let (last, counters) = resources::usage(pid)?;
            if first.ri_proc_start_abstime != last.ri_proc_start_abstime
                || first.ri_uuid != last.ri_uuid
            {
                return Err(Missing::Changed);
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
            name: short.map_or_else(|| meta.and_then(name), |b| decode_name(b.pbsi_comm)),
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
}
impl Source for Mac {
    fn read_system(&mut self) -> Raw {
        Raw {
            resources: SystemResources::default(),
            ticks: self.ticks(),
            pages: self.pages(),
            total: unsafe { sys(c"hw.memsize") },
            swap: unsafe { sys::<xsw_usage>(c"vm.swapusage") }.map(|v| v.xsu_used),
            rows: Ok(Vec::new()),
        }
    }
    fn read(&mut self, generation: u64) -> Raw {
        let mut raw = self.read_system();
        raw.resources = resources::system();
        raw.rows = pids().map(|ids| ids.into_iter().map(|p| self.row(p, generation)).collect());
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
/// Resolve only this process's AppKit icon, guarded against PID reuse.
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

/// Main-thread SF Symbol template, tinted for the CPUI surface.
pub fn symbol_icon(name: &CStr, rgb: [u8; 3]) -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn pulse_symbol_icon(name: *const c_char, output: *mut u8, size: usize) -> i32;
    }
    let mut rgba = icon_pixels(THUMBNAIL_SIZE, |out, side| unsafe {
        pulse_symbol_icon(name.as_ptr(), out, side)
    })?;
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
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let a = u16::from(pixel[3]);
        if a > 0 && a < 255 {
            for c in &mut pixel[..3] {
                *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(rgba)
}
pub mod exit;
pub mod toolbar;
