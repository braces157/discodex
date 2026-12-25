//! Turns numbers and times into the words shown in the window and the HUD.
use super::model::Metric;

pub fn format_cost(value: (Option<f64>, bool)) -> String {
    value
        .0
        .map(|n| format!("{}{}", money(n), if value.1 { "*" } else { "" }))
        .unwrap_or_else(|| "Unpriced".into())
}

fn money(value: f64) -> String {
    if value > 0.0 && value < 0.01 {
        format!("${value:.4}")
    } else {
        format!("${value:.2}")
    }
}

fn grouped(digits: &str) -> String {
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Dollars with thousands separators, such as `$1,034` or `$17.84`.
pub fn dollars(value: f64, decimals: usize) -> String {
    let text = format!("{:.decimals$}", value.abs());
    let (whole, cents) = text.split_once('.').unwrap_or((&text, ""));
    let grouped = grouped(whole);
    let sign = if value < 0.0 { "-" } else { "" };
    if cents.is_empty() {
        format!("{sign}${grouped}")
    } else {
        format!("{sign}${grouped}.{cents}")
    }
}

/// Token and request counts, such as `3.60B`, `96.4M` or `20.1K`.
pub fn compact(value: f64) -> String {
    if value >= 1e9 {
        format!("{:.2}B", value / 1e9)
    } else if value >= 1e8 {
        format!("{:.0}M", value / 1e6)
    } else if value >= 1e6 {
        format!("{:.1}M", value / 1e6)
    } else if value >= 1e3 {
        format!("{:.1}K", value / 1e3)
    } else {
        format!("{value:.0}")
    }
}

pub fn amount(metric: Metric, value: f64, decimals: usize) -> String {
    match metric {
        // Whole dollars would round small amounts to nothing.
        Metric::Cost if value < 10.0 => dollars(value, 2),
        Metric::Cost => dollars(value, decimals),
        Metric::Tokens => compact(value),
    }
}

/// Working time without seconds, such as `48h 50m` or `14m`.
pub fn work_time(ms: u64) -> String {
    let minutes = ms / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, 0) if ms > 0 => format!("{}s", (ms / 1_000).max(1)),
        (0, minutes) => format!("{minutes}m"),
        (hours, minutes) => format!("{hours}h {minutes:02}m"),
    }
}

/// Half-hour slots as time, such as `36h 30m` or `7h`.
pub fn half_hours(slots: usize) -> String {
    match (slots / 2, slots % 2) {
        (0, 1) => "30m".into(),
        (hours, 1) => format!("{hours}h 30m"),
        (hours, _) => format!("{hours}h"),
    }
}

pub fn count_of(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", grouped(&count.to_string()))
    }
}

/// A model without the route some tools put in front of it, such as `codex/gpt-5`.
pub fn model_name(model: &str) -> &str {
    let name = model.rsplit('/').next().unwrap_or(model);
    name.strip_prefix("system.ai.").unwrap_or(name)
}

pub fn elide(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

pub fn format_relative_time(last_seen_ms: i64, now_ms: i64) -> String {
    if last_seen_ms <= 0 || now_ms < last_seen_ms {
        return "—".into();
    }
    let secs = (now_ms - last_seen_ms) / 1000;
    if secs < 60 {
        "Just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_and_counts_read_naturally_at_every_size() {
        assert_eq!(dollars(1_034.4, 0), "$1,034");
        assert_eq!(dollars(1_234_567.891, 2), "$1,234,567.89");
        assert_eq!(dollars(999.0, 2), "$999.00");
        assert_eq!(dollars(-166.2, 0), "-$166");
        assert_eq!(amount(Metric::Cost, 4.66, 0), "$4.66");
        assert_eq!(amount(Metric::Cost, 46.6, 0), "$47");
        assert_eq!(amount(Metric::Tokens, 3.6e9, 2), "3.60B");
        assert_eq!(compact(278_400_000.0), "278M");
        assert_eq!(compact(96_400_000.0), "96.4M");
        assert_eq!(compact(20_100.0), "20.1K");
        assert_eq!(compact(7.0), "7");
    }

    #[test]
    fn times_drop_the_parts_that_do_not_matter() {
        assert_eq!(work_time(175_800_000), "48h 50m");
        assert_eq!(work_time(840_000), "14m");
        assert_eq!(work_time(4_000), "4s");
        assert_eq!(work_time(0), "0m");
        assert_eq!(half_hours(73), "36h 30m");
        assert_eq!(half_hours(14), "7h");
        assert_eq!(half_hours(1), "30m");
        assert_eq!(format_relative_time(1_000, 4_000), "Just now");
        assert_eq!(format_relative_time(1_000, 7_201_000), "2h ago");
        assert_eq!(format_relative_time(0, 5_000), "—");
    }

    #[test]
    fn names_stay_short_and_readable() {
        assert_eq!(model_name("codex/gpt-6.3-astra"), "gpt-6.3-astra");
        assert_eq!(model_name("system.ai.claude-opus-5-6"), "claude-opus-5-6");
        assert_eq!(model_name("gemini-helium"), "gemini-helium");
        assert_eq!(elide("a-long-project", 8), "a-long-…");
        assert_eq!(elide("short", 8), "short");
        assert_eq!(count_of(1_057, "session", "sessions"), "1,057 sessions");
    }

    #[test]
    fn partial_and_missing_costs_stay_marked() {
        assert_eq!(format_cost((Some(12.5), true)), "$12.50*");
        assert_eq!(format_cost((Some(0.004), false)), "$0.0040");
        assert_eq!(format_cost((None, true)), "Unpriced");
    }
}
