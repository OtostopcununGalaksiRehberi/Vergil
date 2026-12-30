//! Telemetry collectors for Vergil Desktop.

pub mod adapters;
pub mod agent_stats;
pub mod deepseek_ledger;
pub mod passive;
pub mod progress;
pub mod projects;
pub mod quotas;
pub mod stats;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use serde_json::{Map as JsonMap, Value as JsonValue};

pub(crate) fn is_json_truthy(val: &JsonValue) -> bool {
    match val {
        JsonValue::Null => false,
        JsonValue::Bool(b) => *b,
        JsonValue::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        JsonValue::String(s) => !s.is_empty(),
        JsonValue::Array(a) => !a.is_empty(),
        JsonValue::Object(m) => !m.is_empty(),
    }
}

pub(crate) fn first_truthy_value<'a>(
    map: &'a JsonMap<String, JsonValue>,
    keys: &[&str],
) -> Option<&'a JsonValue> {
    for key in keys {
        if let Some(v) = map.get(*key) {
            if is_json_truthy(v) {
                return Some(v);
            }
        }
    }
    None
}

fn json_non_negative_u64(val: &JsonValue) -> Option<u64> {
    match val {
        JsonValue::Number(num) => {
            if let Some(u) = num.as_u64() {
                Some(u)
            } else if let Some(i) = num.as_i64() {
                (i >= 0).then_some(i as u64)
            } else {
                let f = num.as_f64().filter(|f| f.is_finite() && *f >= 0.0)?;
                Some(f.trunc() as u64)
            }
        }
        JsonValue::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(u) = trimmed.parse::<u64>() {
                Some(u)
            } else if let Ok(f) = trimmed.parse::<f64>() {
                if f.is_finite() && f >= 0.0 {
                    Some(f.trunc() as u64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Return the first present, non-null, valid non-negative token count across `keys`.
///
/// Treats an explicit `0` on a primary key as valid instead of falling through to
/// fallback keys (e.g. `cache_miss_tokens: 0` will not fall back to `input_tokens`).
pub(crate) fn first_token_u64(map: &JsonMap<String, JsonValue>, keys: &[&str]) -> u64 {
    for key in keys {
        if let Some(v) = map.get(*key) {
            if let Some(count) = json_non_negative_u64(v) {
                return count;
            }
        }
    }
    0
}

/// Convert a numeric epoch timestamp (milliseconds when >= `1e12`, else seconds) to local time.
fn epoch_to_local(val: f64) -> Option<DateTime<Local>> {
    if !val.is_finite() {
        return None;
    }
    let secs_f64 = if val >= 1e12 { val / 1000.0 } else { val };
    let secs = secs_f64.trunc() as i64;
    let nanos = ((secs_f64 - secs_f64.trunc()).abs() * 1e9).round() as u32;
    let (adj_secs, adj_nanos) = if secs_f64 < 0.0 && nanos > 0 {
        (secs - 1, 1_000_000_000 - nanos)
    } else if nanos >= 1_000_000_000 {
        (secs + 1, nanos - 1_000_000_000)
    } else {
        (secs, nanos)
    };
    DateTime::from_timestamp(adj_secs, adj_nanos).map(|dt| dt.with_timezone(&Local))
}

/// Parse an arbitrary JSON timestamp value (epoch number or ISO/date-time string) into local time.
pub(crate) fn parse_timestamp_value(val: &JsonValue) -> Option<DateTime<Local>> {
    match val {
        JsonValue::Number(num) => {
            if let Some(i) = num.as_i64() {
                epoch_to_local(i as f64)
            } else {
                num.as_f64().and_then(epoch_to_local)
            }
        }
        JsonValue::String(s) => parse_timestamp_str(s),
        _ => None,
    }
}

/// Parse a timestamp string into local time.
///
/// Accepts RFC 3339, `Z`/`z` or space-separated variants, `%Y-%m-%d[T ]%H:%M:%S%.f%z`,
/// naive local datetimes (`%Y-%m-%d[T ]%H:%M[:%S%.f]`), and numeric epoch strings.
pub(crate) fn parse_timestamp_str(raw: &str) -> Option<DateTime<Local>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    // 1. Strict RFC 3339
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Local));
    }

    // 2. Normalize trailing Z/z -> +00:00 and space separator -> T, retry RFC 3339
    let mut normalized = if let Some(prefix) = s.strip_suffix('Z').or_else(|| s.strip_suffix('z')) {
        format!("{prefix}+00:00")
    } else {
        s.to_string()
    };
    if normalized.len() > 10 && normalized.as_bytes()[10] == b' ' {
        normalized.replace_range(10..11, "T");
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(dt.with_timezone(&Local));
    }

    // 3. Offset-bearing formats via parse_from_str
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%d %H:%M:%S%.f%z"] {
        if let Ok(dt) = DateTime::parse_from_str(&normalized, fmt) {
            return Some(dt.with_timezone(&Local));
        }
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return Some(dt.with_timezone(&Local));
        }
    }

    // 4. Naive local datetime formats
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            if let Some(dt) = Local.from_local_datetime(&naive).earliest() {
                return Some(dt);
            }
        }
        if let Ok(naive) = NaiveDateTime::parse_from_str(&normalized, fmt) {
            if let Some(dt) = Local.from_local_datetime(&naive).earliest() {
                return Some(dt);
            }
        }
    }

    // 5. Numeric epoch string fallback
    if let Ok(num) = s.parse::<f64>() {
        return epoch_to_local(num);
    }

    None
}
