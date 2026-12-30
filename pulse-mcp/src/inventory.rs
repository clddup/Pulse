use super::query::{State, reference};
use pulse_core::inventory::{Details, Item};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{hash::BuildHasher, time::Instant};

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Filter {
    scope: String,
    name: String,
    state: Option<String>,
    kind: Option<String>,
    enabled: Option<String>,
    limit: usize,
    cursor: Option<String>,
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            scope: "user".into(),
            name: String::new(),
            state: None,
            kind: None,
            enabled: None,
            limit: 20,
            cursor: None,
        }
    }
}
fn allowed(value: &Option<String>, options: &[&str]) -> bool {
    value.as_deref().is_none_or(|s| options.contains(&s))
}

fn sort_key(row: &Item) -> (&str, &str, &str, &str) {
    let kind = match &row.details {
        Details::Service { .. } => "",
        Details::Startup { kind, .. } => *kind,
    };
    (row.scope, &row.label, kind, row.source)
}

pub fn list(state: &State, uid: u32, startup: bool, args: Value, deadline: Instant) -> Value {
    let ctx = &state.ctx;
    let bad = json!({"error":"invalid_arguments"});
    let Ok(f) = serde_json::from_value::<Filter>(args) else {
        return bad;
    };
    if !matches!(f.scope.as_str(), "user" | "system" | "all")
        || f.name.chars().count() > 128
        || !(1..=50).contains(&f.limit)
        || !allowed(
            &f.state,
            if startup {
                &[]
            } else {
                &["running", "loaded_idle", "unknown"]
            },
        )
        || !allowed(
            &f.kind,
            if startup {
                &["login", "launch_agent", "launch_daemon", "background"]
            } else {
                &[]
            },
        )
        || !allowed(
            &f.enabled,
            if startup {
                &["enabled", "disabled", "requires_approval", "unknown"]
            } else {
                &[]
            },
        )
    {
        return bad;
    }
    let Some(src) = ctx.sources else {
        return json!({"status":"unsupported"});
    };
    let mut domains = vec![];
    let mut stamps = vec![];
    // Keep the batches alive while sorting references, even on cache expiry.
    let mut batches = [None, None];
    let mut rows = vec![];
    let needle = f.name.to_lowercase();
    let active = || ctx.active() && Instant::now() < deadline;
    for (system, slot) in [false, true].into_iter().zip(&mut batches) {
        if f.scope != "all" && system != (f.scope == "system") {
            continue;
        }
        let scope = if system { "system" } else { "user" };
        let batch = slot.insert(ctx.inventory[2 * startup as usize + system as usize].batch(15));
        let data = batch.data.get_or_init(|| {
            if active() {
                (src.inventory)(startup, system, &active)
            } else {
                None
            }
        });
        let Some(data) = data else {
            domains.push(json!({"scope":scope,"status":"unavailable"}));
            continue;
        };
        stamps.push(batch.stamp);
        domains.push(
            json!({"scope":scope,"status":"ok","observed_at_ms":batch.stamp,"checked":data.checked,
            "unavailable":data.unavailable,"skipped":data.skipped}),
        );
        for row in &data.items {
            let matches = match &row.details {
                Details::Service { state, .. } => {
                    !startup && f.state.as_ref().is_none_or(|v| v == state)
                }
                Details::Startup { kind, enabled, .. } => {
                    startup
                        && f.kind.as_ref().is_none_or(|v| v == kind)
                        && f.enabled.as_ref().is_none_or(|v| v == enabled)
                }
            };
            if matches && (needle.is_empty() || row.label.to_lowercase().contains(&needle)) {
                rows.push(row);
            }
        }
    }
    let complete = !startup
        && domains
            .iter()
            .all(|d| d["status"] == "ok" && d["skipped"] == 0);
    let coverage = json!({"complete":complete,"domains":domains});
    let Some(stamp) = stamps.iter().min() else {
        return json!({"status":"unavailable","coverage":coverage});
    };
    rows.sort_unstable_by_key(|row| sort_key(row));
    rows.dedup();
    let cursor = |offset: usize| {
        format!(
            "{offset}:{:016x}",
            ctx.salt.hash_one((
                startup, &stamps, &f.scope, &needle, &f.state, &f.kind, &f.enabled, f.limit, offset
            ))
        )
    };
    let start = if let Some(c) = f.cursor {
        let Some(i) = c
            .split(':')
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&i| i < rows.len() && cursor(i) == c)
        else {
            return json!({"status":"cursor_expired"});
        };
        i
    } else {
        0
    };
    let end = (start + f.limit).min(rows.len());
    let total = rows.len();
    // Enrich only the requested page; never write process refs into the cache.
    let mut page: Vec<_> = rows[start..end].iter().map(|row| json!(row)).collect();
    if !startup
        && !state.failed
        && let Some(s) = state
            .snapshot
            .as_deref()
            .filter(|s| s.wall.elapsed().is_ok_and(|t| t <= state.period * 3))
    {
        for row in page.iter_mut() {
            if let Some(pid) = row["pid"].as_i64()
                && let Some(p) = s
                    .rows
                    .iter()
                    .find(|p| p.key.pid as i64 == pid && p.uid == Ok(uid))
                && p.started.is_ok_and(|us| us / 1000 < *stamp)
                && active()
                && (src.owned)(p.key)
            {
                row["process_ref"] = json!(reference(p).ok());
            }
        }
    }
    let mut result = json!({"status":"ok","observed_at_ms":stamp,"coverage":coverage,"data":{"matched":total,
        "next_cursor":(end<total).then(||cursor(end))}});
    result["data"]["items"] = Value::Array(page);
    result
}
