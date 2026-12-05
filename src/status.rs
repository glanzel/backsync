use crate::config::{self, Config, ResticJob, SyncJob};
use crate::exec;
use crate::runner;
use serde::Serialize;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Serialize, Default, Clone)]
pub struct UnitInfo {
    pub state: String,
    pub result: String,
    pub last: String,
    pub next: String,
    pub tail: String,
    pub active: bool,
    pub failed: bool,
}

#[derive(Serialize, Default)]
pub struct SnapshotInfo {
    pub time: String,
    pub id: String,
    pub size: String,
    pub files: u64,
}

#[derive(Serialize, Default)]
pub struct ResticStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub repository: String,
    pub targets: Vec<String>,
    pub paths: Vec<String>,
    pub snapshot: Option<SnapshotInfo>,
    pub snapshots: u64,
    pub history: Vec<HistoryEntry>,
    pub progress: String,
    pub error: String,
    #[serde(flatten)]
    pub unit: UnitInfo,
}

#[derive(Serialize, Default, Clone)]
pub struct HistoryEntry {
    pub kind: String,
    pub job_id: String,
    pub name: String,
    pub detail: String,
    pub error: String,
    pub when: String,
    #[serde(default)]
    pub ts: String,
    pub status: String,
}

#[derive(Serialize, Default)]
pub struct SyncStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub source: String,
    pub target: String,
    pub mode: String,
    pub progress: String,
    pub error: String,
    pub history: Vec<HistoryEntry>,
    #[serde(flatten)]
    pub unit: UnitInfo,
    /// Status des inotify-Wächters (leer, wenn `watch = false`).
    pub watch: UnitInfo,
}

#[derive(Serialize, Default)]
pub struct CloudInfo {
    pub remote: String,
    pub used: String,
    pub free: String,
    pub total: String,
    pub percent: f64,
    pub ok: bool,
}

#[derive(Serialize, Default)]
pub struct Status {
    pub restic: Vec<ResticStatus>,
    pub sync: Vec<SyncStatus>,
    pub watchdog: UnitInfo,
    pub clouds: Vec<CloudInfo>,
    pub alarm: String,
    pub now: String,
    pub partial: bool,
    pub config_path: String,
    pub binary: String,
    pub restic_jobs: Vec<serde_json::Value>,
    pub sync_jobs: Vec<serde_json::Value>,
    pub jobs_total: u64,
    pub jobs_ok: u64,
    pub jobs_failed: u64,
    pub jobs_paused: u64,
    pub last_success: String,
    pub history: Vec<HistoryEntry>,
    pub checks: Vec<HistoryEntry>,
}

struct CachedJson {
    at: Instant,
    value: Option<serde_json::Value>,
    /// Letzter Abruf war erfolgreich (auch bei leerem, aber gültigem Ergebnis).
    ok: bool,
}

static CACHE: OnceLock<Mutex<std::collections::HashMap<String, CachedJson>>> = OnceLock::new();

const TTL: Duration = Duration::from_secs(300);
/// Snapshot-Listen ändern sich durch Läufe viel häufiger als Kontingente.
const SNAPSHOT_TTL: Duration = Duration::from_secs(60);

fn cache() -> &'static Mutex<std::collections::HashMap<String, CachedJson>> {
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn cached(
    key: &str,
    force: bool,
    f: impl FnOnce() -> Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    cached_ttl(key, force, TTL, f)
}

fn cached_ttl(
    key: &str,
    force: bool,
    ttl: Duration,
    f: impl FnOnce() -> Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if !force {
        if let Some(c) = guard.get(key) {
            let effective = if c.value.is_none() {
                ttl.min(Duration::from_secs(20))
            } else {
                ttl
            };
            if c.at.elapsed() < effective {
                return c.value.clone();
            }
        }
    }
    let value = f();
    guard.insert(
        key.to_string(),
        CachedJson {
            at: Instant::now(),
            value: value.clone(),
            ok: value.is_some(),
        },
    );
    value
}

/// Wie [`cached_ttl`], behält aber bei einem fehlgeschlagenen Abruf den
/// zuletzt erfolgreichen Wert. Rückgabe: Wert und ob er aus einem
/// erfolgreichen Abruf in diesem Durchlauf stammt.
fn cached_keep_ttl(
    key: &str,
    force: bool,
    ttl: Duration,
    f: impl FnOnce() -> Option<serde_json::Value>,
) -> (Option<serde_json::Value>, bool) {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if !force {
        if let Some(c) = guard.get(key) {
            let effective = if c.ok {
                ttl
            } else {
                ttl.min(Duration::from_secs(20))
            };
            if c.at.elapsed() < effective {
                return (c.value.clone(), c.ok);
            }
        }
    }
    let value = f();
    if value.is_some() {
        guard.insert(
            key.to_string(),
            CachedJson {
                at: Instant::now(),
                value: value.clone(),
                ok: true,
            },
        );
        return (value, true);
    }
    if let Some(prev) = guard.get(key).and_then(|c| c.value.clone()) {
        // Fehler nicht als neuen (leeren) Stand speichern; alten Wert behalten
        // und den nächsten Versuch etwas hinauszögern.
        if let Some(c) = guard.get_mut(key) {
            c.at = Instant::now();
            c.ok = false;
        }
        return (Some(prev), false);
    }
    guard.insert(
        key.to_string(),
        CachedJson {
            at: Instant::now(),
            value: None,
            ok: false,
        },
    );
    (None, false)
}

fn peek(key: &str) -> Option<serde_json::Value> {
    cache().lock().ok()?.get(key).and_then(|c| c.value.clone())
}

fn prop(unit: &str, name: &str) -> String {
    exec::run(
        "systemctl",
        &["--user", "show", unit, &format!("-p{}", name), "--value"],
        &[],
        Duration::from_secs(5),
    )
    .stdout
    .trim()
    .to_string()
}

fn next_run(timer: &str) -> String {
    let out = exec::run(
        "systemctl",
        &["--user", "list-timers", timer, "--no-pager"],
        &[],
        Duration::from_secs(5),
    );
    let line = out.stdout.lines().nth(1).unwrap_or("").trim();
    if line.is_empty() || line.starts_with('-') {
        return "–".into();
    }
    line.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn unit_info(unit: &str, timer: &str, log: &str, lines: usize) -> UnitInfo {
    let state = prop(unit, "ActiveState");
    let result = prop(unit, "Result");
    let tail = exec::tail(std::path::Path::new(log), lines);
    UnitInfo {
        active: state == "active" || state == "activating",
        failed: !result.is_empty()
            && result != "success"
            && !(state == "active" || state == "activating"),
        state,
        result,
        last: exec::human(&prop(unit, "ExecMainExitTimestamp")),
        next: next_run(timer),
        tail,
    }
}

/// Erwartet die nach Zeit aufsteigend sortierte Snapshot-Liste.
fn snapshot_of(v: serde_json::Value) -> Option<SnapshotInfo> {
    let first = v.as_array()?.last()?;
    let time = first["time"].as_str().unwrap_or("");
    let bytes = first["summary"]["total_bytes_processed"]
        .as_f64()
        .unwrap_or(0.0);
    let files = first["summary"]["total_files_processed"]
        .as_u64()
        .unwrap_or(0);
    Some(SnapshotInfo {
        time: exec::human(time.replace('T', " ").trim_end_matches('Z')),
        id: first["short_id"].as_str().unwrap_or("").to_string(),
        size: exec::fmt_bytes(bytes),
        files,
    })
}

fn remote_of(target: &str) -> Option<String> {
    let t = target.trim();
    if t.starts_with("rclone:") {
        return Some(t.to_string());
    }
    let remote = t.split(':').next().unwrap_or("");
    if !remote.is_empty() && !t.starts_with('/') && !remote.contains('/') && t.contains(':') {
        return Some(format!("{}:", remote));
    }
    None
}

/// Wählt die Zeitleiste: höchstens `max` Einträge, aber mindestens der
/// neueste Lauf jedes Jobs.
fn timeline_entries(mut entries: Vec<HistoryEntry>, max: usize) -> Vec<HistoryEntry> {
    entries.sort_by(|a, b| b.ts.cmp(&a.ts));
    let mut chosen: Vec<usize> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let key = if e.job_id.is_empty() {
            format!("{}:{}", e.kind, e.name)
        } else {
            e.job_id.clone()
        };
        if !seen.iter().any(|k| k == &key) {
            seen.push(key);
            chosen.push(i);
        }
    }
    let limit = max.max(chosen.len());
    for (i, _) in entries.iter().enumerate() {
        if chosen.len() >= limit {
            break;
        }
        if !chosen.contains(&i) {
            chosen.push(i);
        }
    }
    chosen.sort_unstable();
    let mut out: Vec<HistoryEntry> = chosen.into_iter().map(|i| entries[i].clone()).collect();
    out.sort_by(|a, b| b.ts.cmp(&a.ts));
    out
}

pub fn collect(force: bool, network: bool) -> Status {
    let cfg = config::load();
    let mut s = Status {
        partial: !network,
        now: exec::run("date", &["+%d.%m.%Y %H:%M:%S"], &[], Duration::from_secs(5))
            .stdout
            .trim()
            .to_string(),
        config_path: config::config_path().to_string_lossy().into_owned(),
        binary: runner::restic_bin(&cfg),
        ..Default::default()
    };

    for job in &cfg.restic_jobs {
        s.restic.push(restic_status(&cfg, job, force, network));
    }
    for job in &cfg.sync_jobs {
        s.sync.push(sync_status(&cfg, job));
    }
    let watchdog_log = config::log_path(&cfg, "watchdog", "main");
    s.watchdog = if cfg.settings.scheduler == "cron" {
        cron_unit_info(
            &cfg,
            "watchdog",
            "main",
            &watchdog_log.to_string_lossy(),
            crate::schedule::watchdog_cron(&cfg),
        )
    } else {
        unit_info(
            &config::watchdog_unit(&cfg),
            &config::watchdog_timer(&cfg),
            &watchdog_log.to_string_lossy(),
            3,
        )
    };

    let mut remotes: Vec<String> = Vec::new();
    for job in &cfg.sync_jobs {
        if let Some(r) = remote_of(&job.target) {
            if !remotes.contains(&r) {
                remotes.push(r);
            }
        }
    }
    for job in &cfg.restic_jobs {
        let repos = if job.vaults.is_empty() {
            vec![job.repository.clone()]
        } else {
            job.vaults
                .iter()
                .filter_map(|id| config::find_vault(&cfg, id))
                .map(|v| v.repository.clone())
                .collect()
        };
        for repo in repos {
            if let Some(r) = remote_of(&repo) {
                let r = r.replace("rclone:", "");
                let r = r.split('/').next().unwrap_or("").to_string();
                let r = if r.contains(':') {
                    format!("{}:", r.split(':').next().unwrap_or(""))
                } else {
                    r
                };
                if !r.is_empty() && !remotes.contains(&r) {
                    remotes.push(r);
                }
            }
        }
    }
    for remote in remotes {
        s.clouds.push(cloud_info(&remote, force, network));
    }

    s.alarm = std::fs::read_to_string(config::alarm_path(&cfg))
        .unwrap_or_default()
        .trim()
        .to_string();

    for r in &s.restic {
        s.jobs_total += 1;
        if !r.enabled {
            s.jobs_paused += 1;
        } else if r.unit.failed {
            s.jobs_failed += 1;
        } else if r.unit.result == "success" {
            s.jobs_ok += 1;
        }
        s.history.extend(r.history.clone());
    }
    for y in &s.sync {
        s.jobs_total += 1;
        if !y.enabled {
            s.jobs_paused += 1;
        } else if y.unit.failed {
            s.jobs_failed += 1;
        } else if y.unit.result == "success" {
            s.jobs_ok += 1;
        }
        s.history.extend(y.history.clone());
    }
    s.history.sort_by(|a, b| b.ts.cmp(&a.ts));
    s.history = timeline_entries(s.history, 7);

    s.checks = {
        let mut checks: Vec<HistoryEntry> = s
            .restic
            .iter()
            .flat_map(|r| r.history.iter().filter(|h| h.kind != "Backup").cloned())
            .collect();
        checks.sort_by(|a, b| b.ts.cmp(&a.ts));
        checks
    };

    s.last_success = s
        .restic
        .iter()
        .filter_map(|r| r.snapshot.as_ref().map(|x| x.time.clone()))
        .max()
        .or_else(|| {
            s.history
                .iter()
                .find(|h| h.kind == "Backup" && h.status == "success")
                .map(|h| h.when.clone())
        })
        .unwrap_or_default();

    s.restic_jobs = serde_json::to_value(&cfg.restic_jobs)
        .unwrap_or_default()
        .as_array()
        .cloned()
        .unwrap_or_default();
    s.sync_jobs = serde_json::to_value(&cfg.sync_jobs)
        .unwrap_or_default()
        .as_array()
        .cloned()
        .unwrap_or_default();
    s
}

fn cron_unit_info(
    cfg: &Config,
    kind: &str,
    id: &str,
    log_path: &str,
    cron: Option<String>,
) -> UnitInfo {
    let running = exec::is_running(&runner::job_key(kind, id));
    let text = std::fs::read_to_string(log_path).unwrap_or_default();
    let (failed, result) = last_result_from_log(&text);
    let last = last_run_from_log(&text);
    let next = cron
        .map(|c| crate::schedule::describe(&c))
        .unwrap_or_else(|| "–".into());
    let _ = cfg;
    UnitInfo {
        state: if running {
            "running".into()
        } else {
            "cron".into()
        },
        result,
        last,
        next,
        tail: exec::tail(std::path::Path::new(log_path), 5),
        active: running,
        failed: failed && !running,
    }
}

/// Letztes Ergebnis aus `=== … ende: Code N` bzw. Fehlerzeilen.
fn last_result_from_log(text: &str) -> (bool, String) {
    for line in text.lines().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== ") {
            if let Some(pos) = rest.find("ende: Code ") {
                let code = rest[pos + "ende: Code ".len()..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if code == "0" {
                    return (false, "success".into());
                }
                return (true, format!("failed ({})", code));
            }
        }
        if t.contains("Fatal:") || t.contains("FEHLER") {
            return (true, "failed".into());
        }
    }
    (false, String::new())
}

fn restic_status(cfg: &Config, job: &ResticJob, force: bool, network: bool) -> ResticStatus {
    let targets = config::resolved_restic_jobs(cfg, job);
    let mut snapshot: Option<SnapshotInfo> = None;
    let mut snapshots = 0u64;
    let mut error = String::new();
    let mut data_any = false;
    for target in &targets {
        let key = format!(
            "restic:{}:{}",
            target.id,
            if target.vault_id.is_empty() {
                target.repository.as_str()
            } else {
                target.vault_id.as_str()
            }
        );
        let (data, fresh) = if network {
            cached_keep_ttl(&key, force, SNAPSHOT_TTL, || {
                // Ein Abruf liefert Anzahl und neuesten Snapshot zugleich.
                runner::restic_snapshots(cfg, target, None).ok().map(|v| {
                    let mut arr: Vec<serde_json::Value> = v.as_array().cloned().unwrap_or_default();
                    arr.sort_by_key(|x| x["time"].as_str().unwrap_or("").to_string());
                    serde_json::Value::Array(arr)
                })
            })
        } else {
            (peek(&key), true)
        };
        if let Some(v) = &data {
            data_any = true;
            snapshots += v.as_array().map(|a| a.len() as u64).unwrap_or(0);
            if let Some(s) = snapshot_of(v.clone()) {
                let newer = snapshot
                    .as_ref()
                    .map(|cur| s.time > cur.time)
                    .unwrap_or(true);
                if newer {
                    snapshot = Some(s);
                }
            }
        } else if network && !fresh && error.is_empty() {
            error = if targets.len() == 1 {
                "Repository nicht erreichbar oder Passwort falsch".into()
            } else {
                format!(
                    "Tresor {} nicht erreichbar oder Passwort falsch",
                    target.repository
                )
            };
        }
    }
    let _ = data_any;

    let log_path = config::log_path(cfg, "restic", &job.id);
    let mut unit = if cfg.settings.scheduler == "cron" {
        cron_unit_info(
            cfg,
            "restic",
            &job.id,
            &log_path.to_string_lossy(),
            crate::schedule::job_cron(job),
        )
    } else {
        let mut info = unit_info(
            &config::restic_unit(job),
            &config::restic_timer(job),
            &log_path.to_string_lossy(),
            5,
        );
        info.next = crate::schedule::job_cron(job)
            .map(|c| crate::schedule::describe(&c))
            .unwrap_or(info.next);
        info
    };
    // Läufe, die die Oberfläche ohne systemd startet, stehen in keiner Unit.
    if exec::is_running(&runner::job_key("restic", &job.id)) {
        unit.active = true;
        unit.state = "running".into();
    }
    let log = merged_log(&log_path, config::legacy_log("restic"));
    let progress = if unit.active {
        live_progress(&log)
    } else {
        String::new()
    };
    let mut history = history_from_log(&log, &job.id, &job.name, "Backup");
    for (kind, label) in [("check", "Prüfung"), ("prune", "Aufräumen")] {
        let p = config::log_path(cfg, kind, &job.id);
        if let Ok(text) = std::fs::read_to_string(&p) {
            let mut extra = history_from_log(&text, &job.id, &job.name, label);
            extra.truncate(2);
            history.extend(extra);
        }
    }
    history.sort_by(|a, b| b.ts.cmp(&a.ts));
    history.truncate(10);

    if unit.failed {
        let detail = run_error_from_log(&log, "Backup");
        if !detail.is_empty() {
            error = detail;
        } else if error.is_empty() {
            error = format!("Lauf fehlgeschlagen ({})", unit.result);
        }
    }

    if unit.last.trim().is_empty() || unit.last == "–" {
        unit.last = snapshot
            .as_ref()
            .map(|s| s.time.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| last_run_from_log(&log));
    }

    let repository = if targets.len() == 1 {
        targets[0].repository.clone()
    } else {
        format!("{} Tresore", targets.len())
    };
    ResticStatus {
        id: job.id.clone(),
        name: job.name.clone(),
        enabled: job.enabled,
        repository,
        targets: config::vault_names(cfg, job),
        paths: job.paths.clone(),
        snapshot,
        snapshots,
        history,
        progress,
        error,
        unit,
    }
}

/// Letzte Fortschrittszeile eines laufenden restic-Laufs.
/// Liest die eigene Logdatei und, falls vorhanden, die der Altinstallation.
fn merged_log(own: &std::path::Path, legacy: Option<std::path::PathBuf>) -> String {
    let mut text = String::new();
    if let Some(l) = legacy {
        text.push_str(&std::fs::read_to_string(l).unwrap_or_default());
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    text.push_str(&std::fs::read_to_string(own).unwrap_or_default());
    text
}

/// Letzter Lauf laut Log. Nötig, weil systemd bei manchen oneshot-Units keine
/// ExecMainExitTimestamp mehr vorhält.
fn last_run_from_log(log: &str) -> String {
    for line in log.lines().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== ") {
            if rest.contains(" start:") {
                let ts = rest.split_whitespace().next().unwrap_or("");
                return exec::human(ts);
            }
        }
    }
    String::new()
}

fn live_progress(log: &str) -> String {
    // Nur den aktuellen Lauf betrachten: Alte Fortschrittszeilen aus früheren
    // Läufen stehen oberhalb der letzten Startzeile.
    for line in log.lines().rev() {
        let t = line.trim();
        if t.starts_with("=== ") {
            break;
        }
        if t.contains("Files:")
            || t.contains("processed")
            || (t.contains('%') && (t.contains("GiB") || t.contains("MiB") || t.contains("KiB")))
        {
            return t.to_string();
        }
    }
    String::new()
}

/// Liefert eine kurze Erklärung zu bekannten Exit-Codes.
fn code_hint(kind: &str, code: &str) -> &'static str {
    if kind == "Backup" {
        match code {
            "-1" => " – unerwartet beendet",
            "3" => " – Backup unvollständig",
            "10" => " – Repository nicht gefunden",
            "11" => " – Repository ist gesperrt (alter Lock)",
            "12" => " – falsches Passwort",
            _ => "",
        }
    } else {
        match code {
            "-1" => " – unerwartet beendet",
            "130" | "143" => " – Lauf abgebrochen",
            _ => "",
        }
    }
}

/// Grobe Fortschrittszeilen tragen zu einer Fehlermeldung nichts bei.
fn is_log_noise(line: &str) -> bool {
    (line.contains("INFO  :")
        && (line.contains("B /") || line.contains("ETA") || line.contains("nothing to transfer")))
        || (line.starts_with("NOTICE:") && line.contains("symlink"))
        || line.starts_with("Files:")
        || line.starts_with("Dirs:")
        || (line.contains("processed ") && line.contains(" files"))
}

/// Sammelt die Logzeilen direkt vor einem Fehler.
fn error_detail_at(lines: &[&str], idx: usize, include_line: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    if include_line {
        let t = lines[idx].trim();
        if !t.is_empty() && !is_log_noise(t) {
            out.push(t.to_string());
        }
    }
    for prev in lines[..idx].iter().rev() {
        let p = prev.trim();
        if p.is_empty() {
            continue;
        }
        if p.starts_with("=== ") {
            break;
        }
        if is_log_noise(p) {
            continue;
        }
        out.push(p.to_string());
        if out.len() >= 8 {
            break;
        }
    }
    out.reverse();
    out.join("\n")
}

/// Erkennt aus der zugehörigen Startzeile, welcher Schritt fehlgeschlagen ist.
fn action_label(lines: &[&str], idx: usize, fallback: &str) -> String {
    for line in lines[..idx].iter().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== ") {
            if let Some(pos) = rest.find("start:") {
                let cmd = &rest[pos + "start:".len()..];
                if cmd.contains(" forget") || cmd.contains(" prune") {
                    return "Aufräumen".into();
                }
                if cmd.contains(" check") {
                    return "Prüfung".into();
                }
                if cmd.contains(" backup") {
                    return "Backup".into();
                }
                if cmd.contains("rclone") {
                    return "Sync".into();
                }
            }
            break;
        }
    }
    fallback.into()
}

/// Baut aus dem Log eine verständliche Fehlermeldung für den letzten Lauf.
pub fn run_error_from_log(log: &str, kind: &str) -> String {
    let lines: Vec<&str> = log.lines().collect();
    for idx in (0..lines.len()).rev() {
        let t = lines[idx].trim();
        if let Some(pos) = t.find("ende: Code ") {
            let code = t[pos + "ende: Code ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("");
            if code == "0" {
                continue;
            }
            let detail = error_detail_at(&lines, idx, false);
            let label = action_label(&lines, idx, kind);
            let mut msg = format!(
                "{} fehlgeschlagen (Code {}){}",
                label,
                code,
                code_hint(kind, code)
            );
            if !detail.is_empty() {
                msg.push('\n');
                msg.push_str(&detail);
            }
            return msg;
        }
        if t.contains("Fatal:") || t.contains("FEHLER") {
            let detail = error_detail_at(&lines, idx, true);
            return if detail.is_empty() {
                t.to_string()
            } else {
                detail
            };
        }
    }
    String::new()
}

/// Baut aus Logzeilen eine kurze Ereignisliste (Backups, Restores, Prüfungen).
fn history_from_log(log: &str, job_id: &str, name: &str, kind: &str) -> Vec<HistoryEntry> {
    let lines: Vec<&str> = log.lines().collect();
    let mut out = Vec::new();
    for idx in (0..lines.len()).rev() {
        let t = lines[idx].trim();
        if out.len() >= 8 {
            break;
        }
        if t.contains("snapshot ") && t.contains(" saved") {
            let id = t
                .split("snapshot ")
                .nth(1)
                .and_then(|x| x.split_whitespace().next())
                .unwrap_or("");
            out.push(HistoryEntry {
                kind: kind.into(),
                job_id: job_id.into(),
                name: name.into(),
                detail: if id.is_empty() {
                    String::new()
                } else {
                    id.to_string()
                },
                error: String::new(),
                when: String::new(),
                ts: String::new(),
                status: "success".into(),
            });
        } else if t.starts_with("=== ")
            && (t.contains("start:") || t.contains("Start:") || t.contains(" Lauf"))
        {
            // Zeitstempel für den zuletzt gefundenen Eintrag nachreichen
            if let Some(last) = out.last_mut() {
                if last.when.is_empty() {
                    let ts = t
                        .trim_start_matches("=== ")
                        .split_whitespace()
                        .next()
                        .unwrap_or("");
                    last.ts = ts.to_string();
                    last.when = exec::human(ts);
                }
            }
        } else if t.starts_with("=== ") && t.contains("ende: Code ") {
            let ts = t
                .trim_start_matches("=== ")
                .split_whitespace()
                .next()
                .unwrap_or("");
            let code = t
                .split("ende: Code ")
                .nth(1)
                .and_then(|x| x.split_whitespace().next())
                .unwrap_or("");
            let ok = code == "0";
            if ok && kind == "Backup" {
                continue;
            }
            let detail = if ok {
                String::new()
            } else {
                error_detail_at(&lines, idx, false)
            };
            let summary = format!(
                "{} fehlgeschlagen (Code {}){}",
                action_label(&lines, idx, kind),
                code,
                code_hint(kind, code)
            );
            let label = if ok {
                kind.to_string()
            } else {
                action_label(&lines, idx, kind)
            };
            out.push(HistoryEntry {
                kind: label,
                job_id: job_id.into(),
                name: name.into(),
                detail: if ok {
                    String::new()
                } else {
                    format!("Code {}", code)
                },
                error: if ok {
                    String::new()
                } else if detail.is_empty() {
                    summary
                } else {
                    format!("{}\n{}", summary, detail)
                },
                when: exec::human(ts),
                ts: ts.to_string(),
                status: if ok { "success" } else { "failed" }.into(),
            });
        } else if t.contains("Fatal:") || t.contains("FEHLER") {
            let detail = error_detail_at(&lines, idx, true);
            out.push(HistoryEntry {
                kind: kind.into(),
                job_id: job_id.into(),
                name: name.into(),
                detail: t.chars().take(120).collect(),
                error: if detail.is_empty() {
                    t.to_string()
                } else {
                    detail
                },
                when: String::new(),
                ts: String::new(),
                status: "failed".into(),
            });
        }
    }
    out
}

fn sync_status(cfg: &Config, job: &SyncJob) -> SyncStatus {
    let log_path = config::log_path(cfg, "sync", &job.id);
    let mut unit = if cfg.settings.scheduler == "cron" {
        cron_unit_info(
            cfg,
            "sync",
            &job.id,
            &log_path.to_string_lossy(),
            crate::schedule::sync_cron(job),
        )
    } else {
        let mut info = unit_info(
            &config::sync_unit(job),
            &config::sync_timer(job),
            &log_path.to_string_lossy(),
            5,
        );
        info.next = crate::schedule::sync_cron(job)
            .map(|c| crate::schedule::describe(&c))
            .unwrap_or(info.next);
        info
    };
    if exec::is_running(&runner::job_key("sync", &job.id)) {
        unit.active = true;
        unit.state = "running".into();
    }
    let log = merged_log(&log_path, config::legacy_log("sync"));
    let progress = if unit.active {
        live_progress(&log)
    } else {
        String::new()
    };
    let error = if unit.failed {
        let detail = run_error_from_log(&log, "Sync");
        if detail.is_empty() {
            format!("Lauf fehlgeschlagen ({})", unit.result)
        } else {
            detail
        }
    } else {
        String::new()
    };
    // Für Syncs reicht der letzte erfolgreiche Lauf plus alle seither
    // fehlgeschlagenen Läufe; ältere Erfolge würden die Zeitleiste nur füllen.
    let mut history = history_from_log(&log, &job.id, &job.name, "Sync");
    history.sort_by(|a, b| b.ts.cmp(&a.ts));
    if let Some(idx) = history.iter().position(|h| h.status == "success") {
        history.truncate(idx + 1);
    }
    history.truncate(8);
    if unit.active {
        let ts = exec::now_iso();
        history.insert(
            0,
            HistoryEntry {
                kind: "Sync".into(),
                job_id: job.id.clone(),
                name: job.name.clone(),
                detail: progress.clone(),
                error: String::new(),
                when: exec::human(&ts),
                ts,
                status: "running".into(),
            },
        );
    }
    if let Some(line) = log
        .lines()
        .rev()
        .find(|l| l.contains("Sync fertig") || l.contains("Transferred:"))
    {
        unit.tail = line.trim().to_string();
    }
    if unit.last.trim().is_empty() || unit.last == "–" {
        unit.last = last_run_from_log(&log);
    }

    let mut watch = UnitInfo::default();
    if job.watch {
        let watch_unit = config::sync_watch_unit(job);
        let watch_log = config::log_path(cfg, "watch", &job.id);
        watch = unit_info(
            &watch_unit,
            &watch_unit,
            &watch_log.to_string_lossy(),
            3,
        );
        if watch.active {
            watch.next = "inotify".into();
        }
    }

    SyncStatus {
        id: job.id.clone(),
        name: job.name.clone(),
        enabled: job.enabled,
        source: job.source.clone(),
        target: job.target.clone(),
        mode: job.mode.clone(),
        progress,
        error,
        history,
        unit,
        watch,
    }
}

fn cloud_info(remote: &str, force: bool, network: bool) -> CloudInfo {
    let key = format!("cloud:{}", remote);
    let data = if network {
        cached(&key, force, || {
            let out = exec::run(
                "rclone",
                &["about", remote, "--json"],
                &[],
                Duration::from_secs(25),
            );
            serde_json::from_str::<serde_json::Value>(out.stdout.trim()).ok()
        })
    } else {
        peek(&key)
    };

    let mut info = CloudInfo {
        remote: remote.to_string(),
        ..Default::default()
    };
    if let Some(v) = data {
        let used = v["used"].as_f64().unwrap_or(0.0);
        let total = v["total"].as_f64().unwrap_or(0.0);
        let free = v["free"].as_f64().unwrap_or(0.0);
        info.used = exec::fmt_bytes(used);
        info.free = exec::fmt_bytes(free);
        info.total = exec::fmt_bytes(total);
        info.percent = if total > 0.0 {
            used / total * 100.0
        } else {
            0.0
        };
        info.ok = true;
    }
    info
}

pub fn collect_status(force: bool) -> Status {
    collect(force, true)
}

pub fn collect_fast() -> Status {
    collect(false, false)
}
