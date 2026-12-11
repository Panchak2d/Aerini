//! Built-in expression functions: string, number, date, array/object, conditional.

use serde_json::Value;
use super::resolver::value_to_string;

/// Longest string `replace_all` may produce, in bytes.
const MAX_REPLACE_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
/// Most decimal places `round` honours; `f64` holds about 15 significant digits.
const MAX_ROUND_DECIMALS: u32 = 15;

/// Apply a named function to resolved string arguments.
pub(super) fn apply_function(name: &str, args: &[String], warnings: &mut Vec<String>) -> String {
    macro_rules! need {
        ($n:expr) => {
            if args.len() < $n {
                warnings.push(format!(
                    "{}() requires at least {} argument(s), got {}",
                    name, $n, args.len()
                ));
                return String::new();
            }
        };
    }

    match name {
        // ── String ────────────────────────────────────────────────────────────
        "upper"      => return args.first().map(|s| s.to_uppercase()).unwrap_or_default(),
        "lower"      => return args.first().map(|s| s.to_lowercase()).unwrap_or_default(),
        "trim"       => return args.first().map(|s| s.trim().to_string()).unwrap_or_default(),
        "trim_start" => return args.first().map(|s| s.trim_start().to_string()).unwrap_or_default(),
        "trim_end"   => return args.first().map(|s| s.trim_end().to_string()).unwrap_or_default(),
        _ => {}
    }

    match name {
        "len" => {
            let s = args.first().map(String::as_str).unwrap_or("");
            if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(s) {
                return a.len().to_string();
            }
            s.chars().count().to_string()
        }
        "contains" => {
            need!(2);
            args[0].contains(args[1].as_str()).to_string()
        }
        "starts_with" => {
            need!(2);
            args[0].starts_with(args[1].as_str()).to_string()
        }
        "ends_with" => {
            need!(2);
            args[0].ends_with(args[1].as_str()).to_string()
        }
        "slice" => {
            need!(3);
            let chars: Vec<char> = args[0].chars().collect();
            let len = chars.len();
            let start = parse_usize_clamped(name, 2, &args[1], len, warnings);
            let end   = parse_usize_clamped(name, 3, &args[2], len, warnings);
            if start > end { return String::new(); }
            chars[start..end].iter().collect()
        }
        "replace" => {
            need!(3);
            if args[1].is_empty() {
                warnings.push("replace(): the text to find is empty, nothing was replaced".to_string());
                return args[0].clone();
            }
            match args[0].find(args[1].as_str()) {
                Some(pos) => {
                    let mut r = args[0][..pos].to_string();
                    r.push_str(&args[2]);
                    r.push_str(&args[0][pos + args[1].len()..]);
                    r
                }
                None => args[0].clone(),
            }
        }
        "replace_all" => {
            need!(3);
            if args[1].is_empty() {
                warnings.push("replace_all(): the text to find is empty, nothing was replaced".to_string());
                return args[0].clone();
            }
            let matches = args[0].matches(args[1].as_str()).count();
            let projected = args[0].len()
                .saturating_add(matches.saturating_mul(args[2].len()))
                .saturating_sub(matches.saturating_mul(args[1].len()));
            if projected > MAX_REPLACE_OUTPUT_BYTES {
                warnings.push(format!(
                    "replace_all(): the result would be {} bytes, above the {} byte limit",
                    projected, MAX_REPLACE_OUTPUT_BYTES
                ));
                return String::new();
            }
            args[0].replace(args[1].as_str(), &args[2])
        }
        "split" => {
            need!(2);
            let parts: Vec<Value> = args[0].split(args[1].as_str())
                .map(|p| Value::String(p.to_string()))
                .collect();
            Value::Array(parts).to_string()
        }
        "join" => {
            need!(2);
            match serde_json::from_str::<Value>(&args[0]) {
                Ok(Value::Array(arr)) => arr.iter()
                    .map(value_to_string)
                    .collect::<Vec<_>>()
                    .join(&args[1]),
                _ => args[0].clone(),
            }
        }
        "pad_start" => {
            need!(3);
            let target = parse_usize_clamped(name, 2, &args[1], 10_000, warnings);
            let pad_ch = args[2].chars().next().unwrap_or(' ');
            let n = args[0].chars().count();
            if n >= target { return args[0].clone(); }
            let padding: String = std::iter::repeat_n(pad_ch, target - n).collect();
            format!("{}{}", padding, args[0])
        }
        "pad_end" => {
            need!(3);
            let target = parse_usize_clamped(name, 2, &args[1], 10_000, warnings);
            let pad_ch = args[2].chars().next().unwrap_or(' ');
            let n = args[0].chars().count();
            if n >= target { return args[0].clone(); }
            let padding: String = std::iter::repeat_n(pad_ch, target - n).collect();
            format!("{}{}", args[0], padding)
        }

        // ── Number ────────────────────────────────────────────────────────────
        "round" => {
            let n = parse_f64_arg(name, 1, args.first(), warnings);
            let decimals = match args.get(1) {
                None => 0,
                Some(raw) => match raw.trim().parse::<u32>() {
                    Ok(d) if d <= MAX_ROUND_DECIMALS => d,
                    Ok(_) => {
                        warnings.push(format!(
                            "round(): decimals above {} are treated as {}",
                            MAX_ROUND_DECIMALS, MAX_ROUND_DECIMALS
                        ));
                        MAX_ROUND_DECIMALS
                    }
                    Err(_) => {
                        warnings.push(format!(
                            "round(): decimals '{}' is not a whole number from 0 up, using 0", raw
                        ));
                        0
                    }
                },
            };
            let factor = 10f64.powi(decimals as i32);
            format!("{:.prec$}", (n * factor).round() / factor, prec = decimals as usize)
        }
        "floor" => parse_f64_arg(name, 1, args.first(), warnings).floor().to_string(),
        "ceil"  => parse_f64_arg(name, 1, args.first(), warnings).ceil().to_string(),
        "abs"   => parse_f64_arg(name, 1, args.first(), warnings).abs().to_string(),
        "min"   => {
            need!(2);
            let a = parse_f64_arg(name, 1, args.first(), warnings);
            let b = parse_f64_arg(name, 2, args.get(1), warnings);
            a.min(b).to_string()
        }
        "max"   => {
            need!(2);
            let a = parse_f64_arg(name, 1, args.first(), warnings);
            let b = parse_f64_arg(name, 2, args.get(1), warnings);
            a.max(b).to_string()
        }
        "to_int" => {
            let s = args.first().map(|s| s.trim()).unwrap_or("");
            s.parse::<i64>()
                .or_else(|_| s.parse::<f64>().map(|f| f as i64))
                .map(|n| n.to_string())
                .unwrap_or_default()
        }
        "to_float" => {
            args.first().map(|s| s.trim()).unwrap_or("")
                .parse::<f64>().map(|n| n.to_string()).unwrap_or_default()
        }

        // ── Date ──────────────────────────────────────────────────────────────
        "now" => chrono::Utc::now().to_rfc3339(),
        "format_date" => {
            if args.is_empty() {
                warnings.push("format_date() requires at least 1 argument: format_date(timestamp, format)".to_string());
                return String::new();
            }
            let fmt = args.get(1).map(String::as_str).unwrap_or("YYYY-MM-DD");
            format_date_string(&args[0], fmt, warnings)
        }
        "parse_date" => {
            if args.is_empty() {
                warnings.push("parse_date() requires 1 argument: parse_date(string)".to_string());
                return String::new();
            }
            parse_date_to_iso(&args[0], warnings)
        }
        "add_days" => {
            need!(2);
            date_add(&args[0], &args[1], "days", warnings)
        }
        "add_hours" => {
            need!(2);
            date_add(&args[0], &args[1], "hours", warnings)
        }
        "add_minutes" => {
            need!(2);
            date_add(&args[0], &args[1], "minutes", warnings)
        }
        "date_diff" => {
            need!(3);
            date_diff(&args[0], &args[1], &args[2], warnings)
        }

        // ── Array / Object ────────────────────────────────────────────────────
        "first" => {
            let s = args.first().map(String::as_str).unwrap_or("[]");
            match serde_json::from_str::<Value>(s) {
                Ok(Value::Array(arr)) => arr.first().map(value_to_string).unwrap_or_default(),
                _ => String::new(),
            }
        }
        "last" => {
            let s = args.first().map(String::as_str).unwrap_or("[]");
            match serde_json::from_str::<Value>(s) {
                Ok(Value::Array(arr)) => arr.last().map(value_to_string).unwrap_or_default(),
                _ => String::new(),
            }
        }
        "nth" => {
            need!(2);
            let idx = parse_usize_clamped(name, 2, &args[1], usize::MAX, warnings);
            match serde_json::from_str::<Value>(&args[0]) {
                Ok(Value::Array(arr)) => arr.get(idx).map(value_to_string).unwrap_or_default(),
                _ => String::new(),
            }
        }
        "keys" => {
            let s = args.first().map(String::as_str).unwrap_or("{}");
            match serde_json::from_str::<Value>(s) {
                Ok(Value::Object(map)) => {
                    let keys: Vec<Value> = map.keys().map(|k| Value::String(k.clone())).collect();
                    Value::Array(keys).to_string()
                }
                _ => "[]".to_string(),
            }
        }
        "values" => {
            let s = args.first().map(String::as_str).unwrap_or("{}");
            match serde_json::from_str::<Value>(s) {
                Ok(Value::Object(map)) => {
                    let vals: Vec<Value> = map.values().cloned().collect();
                    Value::Array(vals).to_string()
                }
                _ => "[]".to_string(),
            }
        }

        // ── Conditional ───────────────────────────────────────────────────────
        "if" => {
            need!(3);
            if is_truthy(&args[0]) { args[1].clone() } else { args[2].clone() }
        }

        // ── Unknown ───────────────────────────────────────────────────────────
        other => {
            warnings.push(format!(
                "Unknown function '{}'. See the Functions section in the expression picker for all available functions.",
                other
            ));
            String::new()
        }
    }
}

fn format_date_string(ts: &str, fmt: &str, warnings: &mut Vec<String>) -> String {
    use chrono::{Datelike, DateTime, Timelike, Utc};
    let dt: DateTime<Utc> = match ts.parse::<DateTime<Utc>>()
        .or_else(|_| chrono::DateTime::parse_from_rfc2822(ts).map(|d| d.with_timezone(&Utc)))
    {
        Ok(d) => d,
        Err(_) => {
            warnings.push(format!("format_date(): could not parse '{}' as an ISO 8601 timestamp", ts));
            return String::new();
        }
    };
    fmt.replace("YYYY", &format!("{:04}", dt.year()))
       .replace("MM",   &format!("{:02}", dt.month()))
       .replace("DD",   &format!("{:02}", dt.day()))
       .replace("HH",   &format!("{:02}", dt.hour()))
       .replace("mm",   &format!("{:02}", dt.minute()))
       .replace("ss",   &format!("{:02}", dt.second()))
}

fn parse_date_to_iso(s: &str, warnings: &mut Vec<String>) -> String {
    use chrono::{DateTime, NaiveDate, TimeZone, Utc};
    if let Ok(d) = s.parse::<DateTime<Utc>>() { return d.to_rfc3339(); }
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(s).map(|d| d.with_timezone(&Utc)) {
        return d.to_rfc3339();
    }
    if let Ok(nd) = NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d") {
        if let Some(naive_dt) = nd.and_hms_opt(0, 0, 0) {
            return Utc.from_utc_datetime(&naive_dt).to_rfc3339();
        }
    }
    warnings.push(format!("parse_date(): could not parse '{}' as a date", s));
    String::new()
}

fn date_add(ts: &str, n_str: &str, unit: &str, warnings: &mut Vec<String>) -> String {
    use chrono::{DateTime, Datelike, TimeDelta, Utc};
    let dt: DateTime<Utc> = match ts.parse() {
        Ok(d) => d,
        Err(_) => { warnings.push(format!("date arithmetic: invalid timestamp '{}'", ts)); return String::new(); }
    };
    let n: i64 = match n_str.trim().parse() {
        Ok(v) => v,
        Err(_) => { warnings.push(format!("date arithmetic: '{}' is not a valid integer", n_str)); return String::new(); }
    };
    let delta = match unit {
        "days"    => TimeDelta::try_days(n),
        "hours"   => TimeDelta::try_hours(n),
        "minutes" => TimeDelta::try_minutes(n),
        _         => Some(TimeDelta::zero()),
    };
    // RFC 3339 has four-digit years; a later or earlier result would not read back.
    let result = delta
        .and_then(|d| dt.checked_add_signed(d))
        .filter(|r| (0..=9999).contains(&r.year()));
    match result {
        Some(r) => r.to_rfc3339(),
        None => {
            warnings.push(format!(
                "date arithmetic: adding {} {} to '{}' is outside the supported date range (years 0000 to 9999)",
                n, unit, ts
            ));
            String::new()
        }
    }
}

fn date_diff(ts1: &str, ts2: &str, unit: &str, warnings: &mut Vec<String>) -> String {
    use chrono::{DateTime, Utc};
    let d1: DateTime<Utc> = match ts1.parse() {
        Ok(d) => d,
        Err(_) => { warnings.push(format!("date_diff(): invalid timestamp '{}'", ts1)); return String::new(); }
    };
    let d2: DateTime<Utc> = match ts2.parse() {
        Ok(d) => d,
        Err(_) => { warnings.push(format!("date_diff(): invalid timestamp '{}'", ts2)); return String::new(); }
    };
    let diff = d1.signed_duration_since(d2);
    match unit {
        "days"    => diff.num_days().to_string(),
        "hours"   => diff.num_hours().to_string(),
        "minutes" => diff.num_minutes().to_string(),
        "seconds" => diff.num_seconds().to_string(),
        _ => {
            warnings.push(format!("date_diff(): unknown unit '{}'. Valid: days, hours, minutes, seconds", unit));
            String::new()
        }
    }
}

/// A number argument. One that is present but not a number counts as 0, with a warning.
fn parse_f64_arg(name: &str, position: usize, s: Option<&String>, warnings: &mut Vec<String>) -> f64 {
    let Some(raw) = s else { return 0.0 };
    raw.trim().parse::<f64>().unwrap_or_else(|_| {
        warnings.push(format!("{name}(): argument {position} '{raw}' is not a number, using 0"));
        0.0
    })
}

/// A whole-number argument limited to `0..=max`. One that is not a whole number counts
/// as 0 and a negative one as 0, each with a warning.
fn parse_usize_clamped(name: &str, position: usize, s: &str, max: usize, warnings: &mut Vec<String>) -> usize {
    match s.trim().parse::<i64>() {
        Ok(n) if n >= 0 => usize::try_from(n).unwrap_or(usize::MAX).min(max),
        Ok(_) => {
            warnings.push(format!("{name}(): argument {position} '{s}' is negative, using 0"));
            0
        }
        Err(_) => {
            warnings.push(format!("{name}(): argument {position} '{s}' is not a whole number, using 0"));
            0
        }
    }
}

pub(crate) fn is_truthy(s: &str) -> bool {
    !s.is_empty() && s != "false" && s != "0" && s != "null"
}

#[cfg(test)]
mod tests {
    use super::apply_function;

    fn call(name: &str, args: &[&str]) -> (String, Vec<String>) {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut warnings = Vec::new();
        let out = apply_function(name, &args, &mut warnings);
        (out, warnings)
    }

    #[test]
    fn date_addition_adds_the_amount_and_rejects_a_result_out_of_range() {
        let (out, warnings) = call("add_days", &["2026-01-31T00:00:00Z", "1"]);
        assert_eq!(out, "2026-02-01T00:00:00+00:00");
        assert!(warnings.is_empty());

        for unit in ["add_days", "add_hours", "add_minutes"] {
            for amount in ["100000000000000", "-100000000000000", "9223372036854775807", "-9223372036854775808"] {
                let (out, warnings) = call(unit, &["2026-01-01T00:00:00Z", amount]);
                assert_eq!(out, "", "{unit}({amount})");
                assert_eq!(warnings.len(), 1, "{unit}({amount})");
            }
        }
        // Inside chrono's range but past year 9999.
        let (out, warnings) = call("add_days", &["2026-01-01T00:00:00Z", "80000000"]);
        assert_eq!((out.as_str(), warnings.len()), ("", 1));
    }

    #[test]
    fn round_caps_the_decimals_and_keeps_the_normal_result() {
        assert_eq!(call("round", &["3.14159", "2"]).0, "3.14");
        let (capped, warnings) = call("round", &["2.5", "4294967295"]);
        assert_eq!(capped, call("round", &["2.5", "15"]).0);
        assert_eq!(warnings.len(), 1);
        assert_eq!(call("round", &["2.5", "65536"]).0, capped);
        assert_eq!(call("round", &["2.5", "309"]).0, capped);
    }

    #[test]
    fn replace_with_empty_find_returns_the_text_unchanged_with_a_warning() {
        for name in ["replace", "replace_all"] {
            let (out, warnings) = call(name, &["abc", "", "X"]);
            assert_eq!(out, "abc", "{name}");
            assert_eq!(warnings.len(), 1, "{name}");
        }
        assert_eq!(call("replace_all", &["aaa", "a", "b"]), ("bbb".to_string(), vec![]));
    }

    #[test]
    fn replace_all_refuses_a_result_above_the_size_limit() {
        let text = "a".repeat(5_000_000);
        let (out, warnings) = call("replace_all", &[&text, "a", "bbbbbbbbbb"]);
        assert_eq!(out, "");
        assert_eq!(warnings.len(), 1);
        let (out, warnings) = call("replace_all", &[&text, "a", "bb"]);
        assert_eq!((out.len(), warnings.len()), (10_000_000, 0));
    }

    #[test]
    fn unparsable_or_negative_numbers_warn_and_keep_the_zero_value() {
        let (out, warnings) = call("nth", &["[1,2,3]", "-1"]);
        assert_eq!((out.as_str(), warnings.len()), ("1", 1));
        let (out, warnings) = call("slice", &["abcdef", "x", "3"]);
        assert_eq!((out.as_str(), warnings.len()), ("abc", 1));
        let (out, warnings) = call("min", &["abc", "5"]);
        assert_eq!((out.as_str(), warnings.len()), ("0", 1));
        let (out, warnings) = call("round", &["abc"]);
        assert_eq!((out.as_str(), warnings.len()), ("0", 1));
        assert!(call("nth", &["[1,2,3]", "1"]).1.is_empty());
    }
}
