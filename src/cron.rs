//! Cron als gemeinsame, von außen lesbare Zeitplanung.
//!
//! Wir schreiben einen klar markierten Block in die Benutzer-Crontab und
//! lassen alle anderen Einträge unangetastet. Beim Einlesen werden sowohl
//! unsere Einträge als auch fremde restic-/rclone-Zeilen erkannt.

use crate::config::Config;
use crate::exec;
use crate::schedule;
use crate::units;
use serde::Serialize;
use std::io::Write;
use std::process::{Command, Stdio};

pub const BEGIN: &str = "# >>> backsync >>>";
pub const END: &str = "# <<< backsync <<<";

#[derive(Serialize, Clone, Debug, Default)]
pub struct CronEntry {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub schedule: String,
    pub command: String,
    /// true = Eintrag gehört zu backsync, false = fremde Zeile.
    pub managed: bool,
}

#[derive(Serialize, Default)]
pub struct CronRead {
    pub entries: Vec<CronEntry>,
    pub foreign: Vec<String>,
    pub raw: String,
}

fn read_crontab() -> Result<String, String> {
    let out = exec::run("crontab", &["-l"], &[], std::time::Duration::from_secs(10));
    if out.ok() {
        return Ok(out.stdout);
    }
    let err = out.stderr.to_lowercase();
    if err.contains("no crontab") || err.contains("keine crontab") || out.code == 1 {
        return Ok(String::new());
    }
    Err(out.stderr.trim().to_string())
}

fn write_crontab(text: &str) -> Result<(), String> {
    let mut child = Command::new("crontab")
        .arg("-")
        .env("PATH", exec::path_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("crontab: {}", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("crontab stdin: {}", e))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("crontab: {}", e))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn strip_block(text: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim() == BEGIN {
            inside = true;
            continue;
        }
        if line.trim() == END {
            inside = false;
            continue;
        }
        if !inside {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    }
}

fn shell_quote(s: &str) -> String {
    if s.is_empty()
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '+'))
    {
        format!("'{}'", s.replace('\'', "'\\''"))
    } else {
        s.to_string()
    }
}

fn command_for(kind: &str, id: &str) -> String {
    let bin = units::bin_path();
    if kind == "watchdog" {
        format!("{} run watchdog >/dev/null 2>&1", shell_quote(&bin))
    } else if kind.starts_with("vault-") {
        format!(
            "{} {} {} >/dev/null 2>&1",
            shell_quote(&bin),
            kind,
            shell_quote(id)
        )
    } else {
        format!(
            "{} run {} {} >/dev/null 2>&1",
            shell_quote(&bin),
            kind,
            shell_quote(id)
        )
    }
}

/// Alle Einträge, die aus der Konfiguration folgen.
pub fn desired(cfg: &Config) -> Vec<CronEntry> {
    let mut out = Vec::new();
    for job in &cfg.restic_jobs {
        if !job.enabled {
            continue;
        }
        if let Some(expr) = schedule::job_cron(job) {
            out.push(CronEntry {
                kind: "restic".into(),
                id: job.id.clone(),
                name: job.name.clone(),
                schedule: expr,
                command: command_for("restic", &job.id),
                managed: true,
            });
        }
    }
    for job in &cfg.sync_jobs {
        if !job.enabled {
            continue;
        }
        if let Some(expr) = schedule::sync_cron(job) {
            out.push(CronEntry {
                kind: "sync".into(),
                id: job.id.clone(),
                name: job.name.clone(),
                schedule: expr,
                command: command_for("sync", &job.id),
                managed: true,
            });
        }
    }
    if cfg.settings.watchdog_enabled {
        if let Some(expr) = schedule::watchdog_cron(cfg) {
            out.push(CronEntry {
                kind: "watchdog".into(),
                id: "main".into(),
                name: "Wächter".into(),
                schedule: expr,
                command: command_for("watchdog", "main"),
                managed: true,
            });
        }
    }
    out
}

fn block(cfg: &Config) -> String {
    let entries = desired(cfg);
    let mut s = String::new();
    s.push_str(BEGIN);
    s.push('\n');
    s.push_str("# Verwaltet von backsync. Änderungen werden beim nächsten\n");
    s.push_str("# Anwenden überschrieben. Eigene Zeilen bleiben erhalten.\n");
    for e in entries {
        s.push_str(&format!("# backsync:{}:{} {}\n", e.kind, e.id, e.name));
        s.push_str(&format!("{} {}\n", e.schedule, e.command));
    }
    s.push_str(END);
    s.push('\n');
    s
}

/// Schreibt den backsync-Block in die Crontab und schaltet die
/// systemd-Timer ab, damit nicht doppelt gestartet wird.
pub fn install(cfg: &Config) -> Result<Vec<String>, String> {
    let current = read_crontab()?;
    let mut text = strip_block(&current);
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&block(cfg));
    write_crontab(&text)?;
    let disabled = if cfg.settings.disable_legacy || cfg.settings.scheduler == "cron" {
        units::disable_timers(cfg)
    } else {
        Vec::new()
    };
    let mut lines: Vec<String> = desired(cfg)
        .into_iter()
        .map(|e| format!("{} {}  ({} – {})", e.schedule, e.command, e.kind, e.name))
        .collect();
    if !disabled.is_empty() {
        lines.push(format!(
            "systemd-Timer abgeschaltet: {}",
            disabled.join(", ")
        ));
    }
    let watchers = units::install_watchers(cfg)?;
    if !watchers.is_empty() {
        lines.push(format!("Sync-Wächter: {}", watchers.join(", ")));
    }
    Ok(lines)
}

pub fn remove() -> Result<(), String> {
    let current = read_crontab()?;
    let text = strip_block(&current);
    write_crontab(&text)
}

/// Liest unsere Einträge und fremde restic-/rclone-Zeilen aus der Crontab.
pub fn read() -> Result<CronRead, String> {
    let raw = read_crontab()?;
    Ok(parse(&raw))
}

pub fn parse(raw: &str) -> CronRead {
    let mut read = CronRead {
        raw: raw.to_string(),
        ..Default::default()
    };
    let mut pending: Option<CronEntry> = None;
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            if let Some(rest) = t.strip_prefix("# backsync:") {
                let mut parts = rest.splitn(2, ' ');
                let tag = parts.next().unwrap_or("");
                let name = parts.next().unwrap_or("").to_string();
                let mut kv = tag.splitn(2, ':');
                let kind = kv.next().unwrap_or("").to_string();
                let id = kv.next().unwrap_or("").to_string();
                pending = Some(CronEntry {
                    kind,
                    id,
                    name,
                    managed: true,
                    ..Default::default()
                });
            }
            continue;
        }
        let mut entry = pending.take();
        let lower = t.to_lowercase();
        let managed = lower.contains("backsync") || entry.is_some();
        if entry.is_none() && managed {
            // Zeile ohne Kommentar, aber mit unserem Programmnamen.
            let kind = if lower.contains(" run restic ") {
                "restic"
            } else if lower.contains(" run sync ") {
                "sync"
            } else if lower.contains(" run watchdog") {
                "watchdog"
            } else {
                ""
            };
            if !kind.is_empty() {
                entry = Some(CronEntry {
                    kind: kind.into(),
                    id: String::new(),
                    name: String::new(),
                    managed: true,
                    ..Default::default()
                });
            }
        }
        if let Some(mut e) = entry {
            let mut fields = t.splitn(6, char::is_whitespace);
            e.schedule = fields.by_ref().take(5).collect::<Vec<_>>().join(" ");
            e.command = fields.next().unwrap_or("").to_string();
            if e.id.is_empty() {
                e.id = parse_id(&e.command, &e.kind);
            }
            read.entries.push(e);
            continue;
        }
        let foreign_restic =
            lower.contains("restic") && (lower.contains(" backup") || lower.contains(" forget"));
        let foreign_rclone =
            lower.contains("rclone") && (lower.contains(" sync") || lower.contains(" copy"));
        if foreign_restic || foreign_rclone {
            read.foreign.push(t.to_string());
        }
    }
    read
}

fn parse_id(command: &str, kind: &str) -> String {
    let words: Vec<&str> = command.split_whitespace().collect();
    if let Some(pos) = words.iter().position(|w| *w == "run") {
        let k = words.get(pos + 1).copied().unwrap_or("");
        if k == kind || kind.is_empty() {
            return words.get(pos + 2).copied().unwrap_or("").to_string();
        }
    }
    if let Some(pos) = words.iter().position(|w| *w == kind) {
        return words.get(pos + 1).copied().unwrap_or("").to_string();
    }
    String::new()
}

/// Überträgt gelesene Cron-Zeitpläne in die Konfiguration. Gibt die Anzahl
/// der übernommenen Aufträge zurück.
pub fn absorb(cfg: &mut Config, read: &CronRead) -> usize {
    let mut count = 0;
    for e in read
        .entries
        .iter()
        .filter(|e| e.managed && !e.id.is_empty())
    {
        let expr = schedule::normalize_cron(&e.schedule).unwrap_or_default();
        if expr.is_empty() {
            continue;
        }
        match e.kind.as_str() {
            "restic" => {
                if let Some(j) = cfg.restic_jobs.iter_mut().find(|j| j.id == e.id) {
                    j.schedule_cron = expr.clone();
                    j.schedule = schedule::systemd_duration(&expr).unwrap_or_else(|| "24h".into());
                    count += 1;
                }
            }
            "sync" => {
                if let Some(j) = cfg.sync_jobs.iter_mut().find(|j| j.id == e.id) {
                    j.schedule_cron = expr.clone();
                    j.schedule = schedule::systemd_duration(&expr).unwrap_or_else(|| "24h".into());
                    count += 1;
                }
            }
            _ => {}
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_managed_and_foreign_lines() {
        let text = "# >>> backsync >>>\n\
                    # backsync:restic:dokumente Dokumente\n\
                    0 3 * * * /home/u/.local/bin/backsync run restic dokumente >/dev/null 2>&1\n\
                    # <<< backsync <<<\n\
                    15 2 * * * /usr/bin/restic -r /srv/repo backup /home/u --password-file /home/u/p.pass\n";
        let r = parse(text);
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.entries[0].kind, "restic");
        assert_eq!(r.entries[0].id, "dokumente");
        assert_eq!(r.entries[0].schedule, "0 3 * * *");
        assert_eq!(r.foreign.len(), 1);
    }

    #[test]
    fn block_replaces_only_our_section() {
        let text = "0 0 * * * user-job\n# >>> backsync >>>\nold\n# <<< backsync <<<\n";
        let clean = strip_block(text);
        assert!(clean.contains("user-job"));
        assert!(!clean.contains("old"));
    }
}
