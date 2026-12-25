//! On-demand totals only. Never expose tool output, mapped paths, addresses or zone names.
use crate::{diagnostics::owned, resources::output_until};
use pulse_core::{Missing, ProcessKey};
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

// footprint -f bytes: Dirty, Clean and Reclaimable are separate columns.
// Only the first adds up to the physical footprint. Reject incomplete tables.
fn categories(raw: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.lines().skip_while(|l| {
        !l.split_whitespace()
            .eq(["Dirty", "Clean", "Reclaimable", "Regions", "Category"])
    });
    lines.next()?;
    lines.next()?;
    let mut bytes = [0_u64; 8];
    let mut total = None;
    for line in lines.by_ref() {
        let mut parts = line.split_whitespace();
        let first = parts.next()?;
        if first == "---" {
            continue;
        }
        let n = first.parse::<u64>().ok()?;
        if parts.next()? != "B" {
            return None;
        }
        for _ in 0..2 {
            parts.next()?.parse::<u64>().ok()?;
            if parts.next()? != "B" {
                return None;
            }
        }
        parts.next()?.parse::<u64>().ok()?;
        let category = parts.collect::<Vec<_>>().join(" ");
        let i = match category.as_str() {
            "TOTAL" => {
                total = Some(n);
                break;
            }
            "" => return None,
            "Malloc Metadata" | "Malloc Metadata metadata" | "Malloc Nano metadata" => 1,
            s if s.starts_with("Malloc ") || s.starts_with("MALLOC_") => 0,
            "IOSurface"
            | "CoreAnimation"
            | "CoreGraphics"
            | "CoreUI Image Data"
            | "CG Image"
            | "IOAccelerator"
            | "IOAccelerator (graphics)"
            | "Metal" => 2,
            "CoreServices" => 3,
            "Stack" | "Stack Guard" => 4,
            "page table" => 5,
            s if s.starts_with("__") || s == "unused dyld shared cache area" => 6,
            _ => 7,
        };
        bytes[i] = bytes[i].checked_add(n)?;
    }
    let total = total?;
    if total == 0 || bytes.iter().try_fold(0u64, |a, b| a.checked_add(*b))? != total {
        return None;
    }
    let aux = lines.find_map(|l| l.trim().strip_prefix("phys_footprint: "))?;
    if aux.strip_suffix(" B")?.parse::<u64>().ok()? != total {
        return None;
    }
    Some(json!({"total_bytes":total,"categories_bytes":{
        "malloc":bytes[0],"allocator_metadata":bytes[1],"graphics":bytes[2],
        "core_services":bytes[3],"stacks":bytes[4],"page_tables":bytes[5],
        "image_segments_and_dyld":bytes[6],"other":bytes[7]
    }}))
}

// vmmap rounds the displayed units. Do not infer fragmentation by subtracting
// live allocations from footprint: they are different accounting domains.
fn size(s: &str) -> Option<u64> {
    let shift = match s.as_bytes().last()? {
        b'B' => 0,
        b'K' => 10,
        b'M' => 20,
        b'G' => 30,
        b'T' => 40,
        _ => return None,
    };
    let n = s[..s.len() - 1].parse::<f64>().ok()? * (1u64 << shift) as f64;
    (n >= 0. && n < u64::MAX as f64).then(|| n.round() as u64)
}

fn heap(raw: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.lines();
    lines.find(|l| {
        l.starts_with("MALLOC ZONE") && l.contains("ALLOCATED") && l.contains("FRAG SIZE")
    })?;
    let line = lines.find(|l| l.starts_with("TOTAL "))?;
    let fields: Vec<_> = line.split_whitespace().collect();
    let ["TOTAL", _, _, _, _, count, allocated, frag, pct, _] = fields.as_slice() else {
        return None;
    };
    let pct = pct.strip_suffix('%')?.parse::<u8>().ok()?;
    if pct > 100 {
        return None;
    }
    Some(json!({
        "allocation_count":count.parse::<u64>().ok()?,
        "allocated_bytes":size(allocated)?,"fragmentation_bytes":size(frag)?,
        "fragmentation_percent":pct,"rounded":true
    }))
}

fn peak(pid: i32) -> Option<u64> {
    // A lifetime counter does not require access to the target's VM map.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) };
    (rc == 0 && usage.ri_lifetime_max_phys_footprint > 0)
        .then_some(usage.ri_lifetime_max_phys_footprint)
}

fn report(
    raw: Result<Vec<u8>, Missing>,
    parse: fn(&[u8]) -> Option<Value>,
) -> (&'static str, Value) {
    match raw {
        Ok(bytes) => match parse(&bytes) {
            Some(mut data) => {
                data["observed_at_ms"] = json!(now_ms());
                ("ok", data)
            }
            None => ("invalid_format", Value::Null),
        },
        Err(Missing::Stale) => ("timeout", Value::Null),
        Err(Missing::Unsupported) => ("unsupported", Value::Null),
        // A nonzero exit code alone does not prove a permissions problem.
        Err(_) => ("unavailable", Value::Null),
    }
}

pub fn breakdown(
    key: ProcessKey,
    include_heap: bool,
    deadline: Instant,
    active: &dyn Fn() -> bool,
) -> Option<Value> {
    let valid = || active() && owned(key);
    if key.pid <= 0 || !valid() {
        return None;
    }
    let pid = key.pid.to_string();
    let until = deadline.min(Instant::now() + Duration::from_millis(900));
    let (category_status, categories) = report(
        output_until(
            "/usr/bin/footprint",
            &["-f", "bytes", "-p", &pid],
            until,
            active,
        ),
        categories,
    );
    if !valid() {
        return None;
    }
    let (heap_status, heap) = if !include_heap {
        ("not_requested", Value::Null)
    } else if category_status != "ok" {
        ("skipped", Value::Null)
    } else {
        report(
            output_until("/usr/bin/vmmap", &["-summary", &pid], deadline, active),
            heap,
        )
    };
    let peak = peak(key.pid);
    if !valid() {
        return None;
    }
    Some(
        json!({"observed_at_ms":now_ms(),"peak_footprint_bytes":peak,
        "footprint":categories,"heap":heap,
        "coverage":{"footprint":category_status,"heap":heap_status,
                    "peak":if peak.is_some(){"ok"}else{"unavailable"}}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_categories_reconcile_without_exposing_labels() {
        let rows = "Dirty Clean Reclaimable Regions Category
--- --- --- --- ---
10 B 0 B 0 B 1 Malloc Small
15 B 0 B 0 B 1 Malloc Tiny
12 B 0 B 0 B 1 Malloc Metadata
8 B 99 B 0 B 2 IOSurface
5 B 0 B 0 B 1 __DATA
4 B 0 B 0 B 1 page table
2 B 0 B 0 B 1 CoreServices
3 B 0 B 0 B 1 Stack
1 B 0 B 0 B 1 /private/example
--- --- --- --- ---
60 B 99 B 0 B 10 TOTAL
Auxiliary data:
    phys_footprint: 60 B";
        let v = categories(rows.as_bytes()).unwrap();
        assert_eq!(v["total_bytes"], 60);
        assert_eq!(
            v["categories_bytes"],
            json!({
                "malloc":25, "allocator_metadata":12, "graphics":8,
                "image_segments_and_dyld":5, "page_tables":4,"core_services":2,"stacks":3,"other":1
            })
        );
        assert!(!v.to_string().contains("private"));
        for bad in [
            rows.replace("15 B", "14 B"),
            rows.replace("60 B", "59 B"),
            rows.replace("phys_footprint: 60", "phys_footprint: 61"),
            rows.replace("TOTAL", "OTHER"),
        ] {
            assert!(categories(bad.as_bytes()).is_none());
        }
    }

    #[test]
    fn fragmentation_uses_only_zone_totals_and_preserves_missing_data() {
        let vm = "TOTAL 2.0G 1.0G\nMALLOC ZONE ALLOCATED FRAG SIZE\nTOTAL 45.1M 13.1M 12.5M 5888K 82145 12.5M 6084K 33% 139";
        let v = heap(vm.as_bytes()).unwrap();
        assert_eq!(v["allocated_bytes"], 13107200);
        assert_eq!(v["fragmentation_bytes"], 6084 * 1024);
        assert_eq!(v["allocation_count"], 82145);
        assert_eq!(v["fragmentation_percent"], 33);
        for bad in ["101%", "-", "unknown"] {
            assert!(heap(vm.replace("33%", bad).as_bytes()).is_none());
        }
        assert_eq!(
            report(Ok(Vec::new()), heap),
            ("invalid_format", Value::Null)
        );
        assert_eq!(
            report(Err(Missing::Denied), heap),
            ("unavailable", Value::Null)
        );
        assert_eq!(report(Err(Missing::Stale), heap), ("timeout", Value::Null));
        assert_eq!(
            report(Err(Missing::Unsupported), heap),
            ("unsupported", Value::Null)
        );
    }

    #[test]
    fn cancelled_or_timed_out_diagnostics_stop_the_child() {
        use std::cell::Cell;
        let polls = Cell::new(0);
        let active = || {
            polls.set(polls.get() + 1);
            polls.get() < 4
        };
        for (budget, check) in [
            (Duration::from_secs(1), &active as &dyn Fn() -> bool),
            (Duration::from_millis(25), &|| true),
        ] {
            let start = Instant::now();
            assert_eq!(
                output_until("/bin/sleep", &["3"], start + budget, check),
                Err(Missing::Stale)
            );
            assert!(start.elapsed() < Duration::from_secs(2));
        }
        assert!(polls.get() >= 4);
    }

    #[test]
    #[ignore = "requires macOS process diagnostics on a child of the test runner"]
    fn live_memory_child() {
        use pulse_core::Source;
        use std::process::{Command, Stdio};
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let rows = crate::Mac::default().read(1).rows.unwrap();
        let key = rows
            .iter()
            .find(|p| p.key.pid as u32 == child.id())
            .unwrap()
            .key;
        let start = Instant::now();
        let deadline = start + Duration::from_secs(5);
        assert!(breakdown(key, true, deadline, &|| false).is_none());
        let fast = breakdown(key, false, deadline, &|| true).unwrap();
        eprintln!("categories: {:?} {}", start.elapsed(), fast);
        let full = breakdown(key, true, deadline, &|| true).unwrap();
        eprintln!("both queries: {:?} {}", start.elapsed(), full);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(breakdown(key, true, deadline, &|| true).is_none());
        assert_eq!(fast["coverage"]["heap"], "not_requested");
        assert!(fast["heap"].is_null());
        assert_eq!(
            full["coverage"],
            json!({"footprint":"ok","heap":"ok","peak":"ok"})
        );
    }
}
