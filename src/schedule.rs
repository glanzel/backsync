//! Übersetzt die Zeitplan-Auswahl der Oberfläche in Cron-Ausdrücke und
//! wieder zurück in lesbare Beschriftungen. Die eigentlichen Einträge
//! schreibt `cron.rs` in die Crontab.

use crate::config::{Config, ResticJob, SyncJob};

const MACROS: [(&str, &str); 7] = [
    ("@yearly", "0 0 1 1 *"),
    ("@annually", "0 0 1 1 *"),
    ("@monthly", "0 0 1 * *"),
    ("@weekly", "0 0 * * 0"),
    ("@daily", "0 0 * * *"),
    ("@midnight", "0 0 * * *"),
    ("@hourly", "0 * * * *"),
];

/// Prüft und normalisiert einen Cron-Ausdruck (5 Felder).
pub fn normalize_cron(input: &str) -> Option<String> {
    let mut s = input.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(macro_name) = s.split_whitespace().next() {
        if let Some((_, repl)) = MACROS.iter().find(|(m, _)| *m == macro_name) {
            return Some((*repl).to_string());
        }
    }
    if let Some(rest) = s.strip_prefix("cron:") {
        s = rest.trim();
    }
    let fields: Vec<&str> = s.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    for f in &fields {
        if f.is_empty() {
            return None;
        }
        if !f
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '*' | '/' | ',' | '-' | '?' | '#'))
        {
            return None;
        }
    }
    Some(fields.join(" "))
}

/// Leitet aus einem alten systemd-Intervall (12h, 30min, 2d) einen Cron-
/// Ausdruck ab, damit bestehende Konfigurationen weiterlaufen.
pub fn from_duration(input: &str) -> Option<String> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: u32 = num.parse().ok()?;
    if n == 0 {
        return None;
    }
    let unit = unit.trim();
    if unit.starts_with("min") || unit == "m" {
        if n >= 60 {
            return Some("0 * * * *".into());
        }
        return Some(format!("*/{} * * * *", n));
    }
    if unit.starts_with('h') {
        if n >= 24 {
            return Some("0 3 * * *".into());
        }
        return Some(format!("0 */{} * * *", n));
    }
    if unit.starts_with('d') {
        return Some(format!("0 3 */{} * *", n.min(31)));
    }
    if unit.starts_with('w') {
        return Some("0 3 * * 1".into());
    }
    None
}

#[allow(dead_code)]
fn time_fields(time: &str) -> (String, String) {
    let mut parts = time.split(':');
    let h = parts
        .next()
        .and_then(|x| x.trim().parse::<u32>().ok())
        .filter(|h| *h < 24)
        .unwrap_or(3);
    let m = parts
        .next()
        .and_then(|x| x.trim().parse::<u32>().ok())
        .filter(|m| *m < 60)
        .unwrap_or(0);
    (h.to_string(), m.to_string())
}

/// Baut aus der Auswahl im Assistenten einen Cron-Ausdruck.
#[allow(dead_code)]
pub fn preset(kind: &str, n: u32, time: &str, raw: &str) -> Option<String> {
    let (h, m) = time_fields(time);
    let n = n.max(1);
    match kind {
        "manual" | "" => None,
        "hourly" => Some("0 * * * *".into()),
        "daily" => Some(format!("{} {} * * *", m, h)),
        "weekly" => Some(format!("{} {} * * 1", m, h)),
        "monthly" => Some(format!("{} {} 1 * *", m, h)),
        "minutes" => Some(format!("*/{} * * * *", n.min(59))),
        "hours" => Some(format!("0 */{} * * *", n.min(23))),
        "days" => Some(format!("{} {} */{} * *", m, h, n.min(31))),
        "weeks" => Some(format!("{} {} * * 1", m, h)),
        "months" => Some(format!("{} {} 1 */{} *", m, h, n.min(12))),
        "cron" => normalize_cron(raw),
        _ => None,
    }
}

/// Gültige, grobe systemd-Dauer für einen Cron-Ausdruck. Wird nur als
/// Rückfall verwendet, wenn systemd-Timer statt cron aktiv sind.
pub fn systemd_duration(cron: &str) -> Option<String> {
    let f: Vec<&str> = cron.split_whitespace().collect();
    if f.len() != 5 {
        return None;
    }
    if cron == "0 * * * *" {
        return Some("1h".into());
    }
    if f[2] == "*" && f[3] == "*" && f[4] == "*" {
        if f[1] == "*" {
            if let Some(n) = f[0].strip_prefix("*/") {
                return Some(format!("{}min", n));
            }
            if f[0] != "*" {
                return Some("1h".into());
            }
        }
        if let Some(n) = f[1].strip_prefix("*/") {
            return Some(format!("{}h", n));
        }
        return Some("24h".into());
    }
    if f[4] != "*" && f[3] == "*" {
        return Some("7d".into());
    }
    if f[2] == "1" && f[3] == "*" && f[4] == "*" {
        return Some("30d".into());
    }
    if f[2].starts_with("*/") {
        return Some("24h".into());
    }
    if f[3].starts_with("*/") {
        return Some("30d".into());
    }
    Some("24h".into())
}

pub fn job_cron(job: &ResticJob) -> Option<String> {
    normalize_cron(&job.schedule_cron).or_else(|| from_duration(&job.schedule))
}

pub fn sync_cron(job: &SyncJob) -> Option<String> {
    normalize_cron(&job.schedule_cron).or_else(|| from_duration(&job.schedule))
}

pub fn watchdog_cron(cfg: &Config) -> Option<String> {
    from_duration(&cfg.settings.watchdog_schedule).or_else(|| Some("0 * * * *".into()))
}

fn is_number(s: &str) -> Option<u32> {
    s.parse().ok()
}

fn hour_minute(a: &str, b: &str) -> Option<(u32, u32)> {
    let h = is_number(a)?;
    let m = is_number(b)?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

/// Menschliche Kurzbeschreibung, passend zu den Vorgaben im Assistenten.
pub fn describe(cron: &str) -> String {
    let f: Vec<&str> = cron.split_whitespace().collect();
    if f.len() != 5 {
        return cron.trim().to_string();
    }
    if cron == "0 * * * *" {
        return "Stündlich".into();
    }
    if cron == "0 0 * * *" {
        return "Täglich 00:00".into();
    }
    if let (Some((h, m)), "*", "*", "*") = (hour_minute(f[1], f[0]), f[2], f[3], f[4]) {
        return format!("Täglich {:02}:{:02}", h, m);
    }
    if let (Some((h, m)), "*", "*", "1") = (hour_minute(f[1], f[0]), f[2], f[3], f[4]) {
        return format!("Wöchentlich, Mo {:02}:{:02}", h, m);
    }
    if let (Some((h, m)), "1", "*", "*") = (hour_minute(f[1], f[0]), f[2], f[3], f[4]) {
        return format!("Monatlich, 1. {:02}:{:02}", h, m);
    }
    if let Some(step) = f[0].strip_prefix("*/") {
        if f[1] == "*" && f[2] == "*" && f[3] == "*" && f[4] == "*" {
            return format!("Alle {} Minuten", step);
        }
    }
    if f[0] == "0" {
        if let Some(step) = f[1].strip_prefix("*/") {
            if f[2] == "*" && f[3] == "*" && f[4] == "*" {
                return format!("Alle {} Stunden", step);
            }
        }
    }
    if let (Some((h, m)), Some(step)) = (hour_minute(f[1], f[0]), f[2].strip_prefix("*/")) {
        if f[3] == "*" && f[4] == "*" {
            return format!("Alle {} Tage, {:02}:{:02}", step, h, m);
        }
    }
    if let (Some((h, m)), Some(step)) = (hour_minute(f[1], f[0]), f[3].strip_prefix("*/")) {
        if f[2] == "1" && f[4] == "*" {
            return format!("Alle {} Monate, 1. {:02}:{:02}", step, h, m);
        }
    }
    format!("Cron {}", cron)
}

/// Wählt eine sinnvolle Vorgabe für die Assistenten-Auswahl.
#[allow(dead_code)]
pub fn preset_of(cron: &str) -> (&'static str, u32, String) {
    let f: Vec<&str> = cron.split_whitespace().collect();
    if f.len() == 5 {
        let time = if let Some((h, m)) = hour_minute(f[1], f[0]) {
            format!("{:02}:{:02}", h, m)
        } else {
            "03:00".into()
        };
        if cron == "0 * * * *" {
            return ("hourly", 1, time);
        }
        if f[2] == "*" && f[3] == "*" && f[4] == "*" {
            if f[1] == "*" && f[0].starts_with("*/") {
                if let Some(n) = f[0].trim_start_matches("*/").parse().ok() {
                    return ("minutes", n, time);
                }
            }
            if f[1].starts_with("*/") {
                if let Some(n) = f[1].trim_start_matches("*/").parse().ok() {
                    return ("hours", n, time);
                }
            }
            return ("daily", 1, time);
        }
        if f[4] == "1" && f[3] == "*" {
            return ("weekly", 1, time);
        }
        if f[2] == "1" && f[3] == "*" && f[4] == "*" {
            return ("monthly", 1, time);
        }
        if f[2].starts_with("*/") {
            if let Some(n) = f[2].trim_start_matches("*/").parse().ok() {
                return ("days", n, time);
            }
        }
        if f[3].starts_with("*/") {
            if let Some(n) = f[3].trim_start_matches("*/").parse().ok() {
                return ("months", n, time);
            }
        }
    }
    ("cron", 1, "03:00".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_to_cron() {
        assert_eq!(from_duration("12h").as_deref(), Some("0 */12 * * *"));
        assert_eq!(from_duration("30min").as_deref(), Some("*/30 * * * *"));
        assert_eq!(from_duration("2d").as_deref(), Some("0 3 */2 * *"));
    }

    #[test]
    fn presets_roundtrip() {
        let c = preset("daily", 1, "03:30", "").unwrap();
        assert_eq!(c, "30 3 * * *");
        assert_eq!(describe(&c), "Täglich 03:30");
        assert_eq!(preset_of(&c).0, "daily");
    }
}
