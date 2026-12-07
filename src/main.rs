#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod cron;
mod exec;
mod install;
mod runner;
mod schedule;
mod status;
mod units;
mod vault;
mod watch;

use config::Config;
use serde::Serialize;
use std::env;
use std::io::{BufRead, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

/// Beim Start über den Autostart soll nur das Tray-Symbol erscheinen.
static START_HIDDEN: AtomicBool = AtomicBool::new(false);
/// Nur mit erfolgreich angelegtem Tray wird das Schließen des Fensters
/// abgefangen und die App bleibt im Hintergrund.
static TRAY_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Serialize)]
struct RestoreResult {
    code: i32,
    target: String,
    log: String,
}

#[tauri::command]
async fn status() -> status::Status {
    tauri::async_runtime::spawn_blocking(|| status::collect_status(false))
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn status_fast() -> status::Status {
    tauri::async_runtime::spawn_blocking(status::collect_fast)
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn refresh() -> status::Status {
    tauri::async_runtime::spawn_blocking(|| status::collect_status(true))
        .await
        .unwrap_or_default()
}

#[tauri::command]
fn ready(window: tauri::WebviewWindow) {
    if !START_HIDDEN.load(Ordering::Relaxed) {
        let _ = window.show();
    }
}

#[tauri::command]
fn config_get() -> serde_json::Value {
    let cfg = config::load();
    serde_json::to_value(&cfg).unwrap_or_default()
}

#[tauri::command]
fn config_path() -> String {
    config::config_path().to_string_lossy().into_owned()
}

#[tauri::command]
async fn config_save(cfg: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let parsed: Config = serde_json::from_value(cfg).map_err(|e| e.to_string())?;
        config::save(&parsed)?;
        Ok(serde_json::to_value(config::load()).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn target_save(input: vault::VaultInput) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let (cfg, id) = vault::save(&cfg, input)?;
        let mut v = serde_json::to_value(&cfg).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("saved_target".into(), serde_json::json!(id));
        }
        Ok(v)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn target_remove(id: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let cfg = vault::remove(&cfg, &id)?;
        Ok(serde_json::to_value(&cfg).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn rclone_remotes() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(vault::rclone_remotes)
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn rclone_configs() -> Vec<vault::RcloneRemoteConfig> {
    tauri::async_runtime::spawn_blocking(vault::rclone_configs)
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn rclone_authorize(provider: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || vault::rclone_authorize(&provider))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn target_dirs(
    target_id: String,
    path: Option<String>,
) -> Result<Vec<vault::TargetDir>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        vault::target_dirs(&cfg, &target_id, path.as_deref().unwrap_or(""))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn system_scan() -> vault::ScanResult {
    tauri::async_runtime::spawn_blocking(|| {
        let cfg = config::load();
        vault::scan(&cfg)
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn system_import() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cfg = config::load();
        let (cfg, count) = vault::import_scan(&cfg)?;
        let mut v = serde_json::to_value(&cfg).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("imported".into(), serde_json::json!(count));
        }
        Ok(v)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn migrate() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cfg = config::load();
        let (cfg, report) = vault::migrate(&cfg)?;
        let mut v = serde_json::to_value(&cfg).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("migrated_targets".into(), serde_json::json!(report.targets));
            obj.insert("migrated_jobs".into(), serde_json::json!(report.jobs));
            obj.insert(
                "migrated_native".into(),
                serde_json::json!(report.converted),
            );
            obj.insert(
                "migration_warnings".into(),
                serde_json::json!(report.warnings),
            );
        }
        Ok(v)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn job_save(
    job: config::ResticJob,
    password: Option<String>,
    password_confirm: Option<String>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut cfg = config::load();
        let mut job = job;
        job.id = job.id.trim().to_string();
        if job.id.is_empty() {
            let base = config::unit_id(&job.name);
            let mut id = base.clone();
            let mut n = 2;
            while cfg.restic_jobs.iter().any(|j| j.id == id) {
                id = format!("{}-{}", base, n);
                n += 1;
            }
            job.id = id;
        }
        let existing_password = cfg
            .restic_jobs
            .iter()
            .find(|j| j.id == job.id)
            .map(|j| j.password_file.clone())
            .unwrap_or_default();
        if job.password_file.is_empty() {
            job.password_file = existing_password;
        }
        let new_password = password.unwrap_or_default();
        if !new_password.trim().is_empty() {
            if let Some(confirm) = password_confirm {
                if confirm != new_password {
                    return Err("Die Passwörter stimmen nicht überein".into());
                }
            }
            job.password_file = vault::write_job_password(&job.id, &new_password)?;
        }
        if job.password_file.trim().is_empty() {
            return Err("restic-Passwort fehlt".into());
        }
        if let Some(cron) = schedule::normalize_cron(&job.schedule_cron) {
            job.schedule =
                schedule::systemd_duration(&cron).unwrap_or_else(|| job.schedule.clone());
            job.schedule_cron = cron;
        }
        if let Some(existing) = cfg.restic_jobs.iter_mut().find(|j| j.id == job.id) {
            *existing = job;
        } else {
            cfg.restic_jobs.push(job);
        }
        config::save(&cfg)?;
        Ok(serde_json::to_value(config::load()).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn job_remove(id: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut cfg = config::load();
        cfg.restic_jobs.retain(|j| j.id != id);
        config::save(&cfg)?;
        Ok(serde_json::to_value(config::load()).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn cron_read() -> Result<cron::CronRead, String> {
    tauri::async_runtime::spawn_blocking(cron::read)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn cron_absorb() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let read = cron::read()?;
        let mut cfg = config::load();
        let count = cron::absorb(&mut cfg, &read);
        config::save(&cfg)?;
        let mut v = serde_json::to_value(config::load()).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("absorbed".into(), serde_json::json!(count));
        }
        Ok(v)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn apply_units() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cfg = config::load();
        if cfg.settings.scheduler == "cron" {
            cron::install(&cfg)
        } else {
            let _ = cron::remove();
            units::install(&cfg)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn remove_units() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cfg = config::load();
        units::uninstall(&cfg)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn disable_legacy_units() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cfg = config::load();
        units::disable_legacy(&cfg)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn run_job(kind: String, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let unit = match kind.as_str() {
            "restic" => config::find_restic(&cfg, &id).map(config::restic_unit),
            "sync" => config::find_sync(&cfg, &id).map(config::sync_unit),
            "watchdog" => Some(config::watchdog_unit(&cfg)),
            _ => None,
        }
        .ok_or_else(|| format!("unbekannter Job: {} {}", kind, id))?;

        if matches!(kind.as_str(), "restic" | "sync")
            && exec::is_running(&runner::job_key(&kind, &id))
        {
            return Err("Der Job läuft bereits".into());
        }

        let installed = units::is_installed(&unit);
        if installed {
            let mut child = Command::new("systemctl")
                .args(["--user", "start", "--no-block", &unit])
                .env("PATH", exec::path_env())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(());
        }

        // Nicht installiert: direkt im Hintergrund ausführen und loggen.
        thread::spawn(move || {
            let cfg = config::load();
            let _ = runner::run_job_by_id(&cfg, &kind, &id);
        });
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn cancel_job(kind: String, id: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let unit = match kind.as_str() {
            "restic" => config::find_restic(&cfg, &id).map(config::restic_unit),
            "sync" => config::find_sync(&cfg, &id).map(config::sync_unit),
            "watchdog" => Some(config::watchdog_unit(&cfg)),
            _ => None,
        }
        .ok_or_else(|| format!("unbekannter Job: {} {}", kind, id))?;

        let mut stopped = false;
        if units::is_installed(&unit) {
            let out = exec::run(
                "systemctl",
                &["--user", "stop", &unit],
                &[],
                Duration::from_secs(20),
            );
            stopped = out.ok();
        }
        if matches!(kind.as_str(), "restic" | "sync") {
            stopped = exec::cancel_running(&runner::job_key(&kind, &id)) || stopped;
        }
        // Den Wächter erst nach dem Lauf stoppen: So kann der Runner noch ein
        // sauberes Ende in das Log schreiben und startet nicht sofort neu.
        if kind == "sync" {
            if let Some(job) = config::find_sync(&cfg, &id) {
                if job.watch {
                    let watch_unit = config::sync_watch_unit(job);
                    if units::is_installed(&watch_unit) {
                        let out = exec::run(
                            "systemctl",
                            &["--user", "stop", &watch_unit],
                            &[],
                            Duration::from_secs(20),
                        );
                        stopped |= out.ok();
                    }
                }
            }
        }
        if kind == "restic" {
            if let Some(job) = config::find_restic(&cfg, &id) {
                for target in config::resolved_restic_jobs(&cfg, job) {
                    let _ = runner::restic_unlock(&cfg, &target);
                }
            }
        }
        Ok(stopped)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn job_log(kind: String, id: String, lines: Option<usize>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let path = match kind.as_str() {
            "restic" => config::log_path(&cfg, "restic", &id),
            "sync" => config::log_path(&cfg, "sync", &id),
            "check" => config::log_path(&cfg, "check", &id),
            "prune" => config::log_path(&cfg, "prune", &id),
            _ => return Err(format!("unbekannter Job: {} {}", kind, id)),
        };
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let all: Vec<&str> = text.lines().collect();
        // Nur den letzten Lauf zeigen, nicht den Anfang des gesamten Logs.
        let start = all
            .iter()
            .rposition(|l| l.trim_start().starts_with("=== ") && l.contains("start:"))
            .unwrap_or(0);
        let take = lines.unwrap_or(300).max(1);
        let out: Vec<&str> = all[start..].iter().rev().take(take).cloned().collect();
        Ok(out.join("\n"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Öffnet einen möglichst natives Ordner-Auswahldialog. Gibt bei Abbruch
/// eine leere Liste zurück.
fn pick_dirs(multiple: bool) -> Result<Vec<String>, String> {
    let start = format!(
        "{}/",
        config::home().to_string_lossy().trim_end_matches('/')
    );
    let mut errors: Vec<String> = Vec::new();

    for bin in ["zenity", "qarma", "yad"] {
        if exec::which(&[bin]).is_none() {
            continue;
        }
        let mut args: Vec<String> = vec![
            "--file-selection".into(),
            "--directory".into(),
            "--title=Ordner auswählen".into(),
            format!("--filename={}", start),
        ];
        if bin == "zenity" {
            args.push("--modal".into());
        }
        if multiple {
            args.push("--multiple".into());
            args.push("--separator=\n".into());
        }
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let out = exec::run(bin, &refs, &[], Duration::from_secs(30 * 60));
        if out.ok() {
            return Ok(out
                .stdout
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect());
        }
        if out.code == 1 {
            return Ok(Vec::new());
        }
        errors.push(format!("{}: {}", bin, out.stderr.trim()));
    }

    if exec::which(&["kdialog"]).is_some() {
        let home = config::home().to_string_lossy().into_owned();
        let out = exec::run(
            "kdialog",
            &[
                "--getexistingdirectory",
                &home,
                "--title",
                "Ordner auswählen",
            ],
            &[],
            Duration::from_secs(30 * 60),
        );
        if out.ok() {
            let p = out.stdout.trim().to_string();
            return Ok(if p.is_empty() { Vec::new() } else { vec![p] });
        }
        if out.code == 1 {
            return Ok(Vec::new());
        }
        errors.push(format!("kdialog: {}", out.stderr.trim()));
    }

    let detail = errors
        .into_iter()
        .filter(|e| !e.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if detail.is_empty() {
        Err(
            "Kein Ordnerdialog gefunden. Bitte zenity, qarma, yad oder kdialog installieren."
                .into(),
        )
    } else {
        Err(detail)
    }
}

#[tauri::command]
async fn pick_folder() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| Ok(pick_dirs(false)?.into_iter().next()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pick_folders() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| pick_dirs(true))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn add_paths(job_id: String, paths: Vec<String>) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::add_path(&job_id, &paths)?;
        Ok(serde_json::to_value(&cfg).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn remove_path(job_id: String, path: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::remove_path(&job_id, &path)?;
        Ok(serde_json::to_value(&cfg).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn snapshots(
    job_id: String,
    limit: Option<u32>,
    vault: Option<String>,
) -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        let v = runner::restic_snapshots(&cfg, &job, limit)?;
        let mut arr = v.as_array().cloned().unwrap_or_default();
        arr.sort_by_key(|x| x["time"].as_str().unwrap_or("").to_string());
        arr.reverse();
        Ok(arr)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn snapshot_files(
    job_id: String,
    snapshot: String,
    dir: String,
    vault: Option<String>,
) -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        runner::restic_ls(&cfg, &job, &snapshot, &dir, false)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn search_files(
    job_id: String,
    snapshot: String,
    pattern: String,
    vault: Option<String>,
) -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        runner::restic_search(&cfg, &job, &snapshot, &pattern)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn history(
    job_id: String,
    pattern: String,
    vault: Option<String>,
) -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        runner::restic_history(&cfg, &job, &pattern)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn check_repo(
    job_id: String,
    read_data: bool,
    vault: Option<String>,
) -> Result<RestoreResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        let code = runner::restic_check(&cfg, &job, read_data)?;
        let log = exec::tail(&config::log_path(&cfg, "check", &job.id), 12);
        Ok(RestoreResult {
            code,
            target: job.repository.clone(),
            log,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn prune_repo(job_id: String, vault: Option<String>) -> Result<RestoreResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        let code = runner::restic_prune(&cfg, &job)?;
        let log = exec::tail(&config::log_path(&cfg, "prune", &job.id), 12);
        Ok(RestoreResult {
            code,
            target: job.repository.clone(),
            log,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn init_repo(job_id: String, vault: Option<String>) -> Result<RestoreResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        let code = runner::restic_init(&cfg, &job)?;
        let log = exec::tail(&config::log_path(&cfg, "init", &job.id), 12);
        Ok(RestoreResult {
            code,
            target: job.repository.clone(),
            log,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn restore(
    job_id: String,
    snapshot: String,
    target: String,
    include: Option<String>,
    dry_run: bool,
    vault: Option<String>,
) -> Result<RestoreResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = config::load();
        let job = config::find_restic(&cfg, &job_id)
            .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
        let job = config::resolved_restic_job(&cfg, job, vault.as_deref());
        let code =
            runner::restic_restore(&cfg, &job, &snapshot, &target, include.as_deref(), dry_run)?;
        let log = exec::tail(&config::log_path(&cfg, "restore", &job.id), 12);
        Ok(RestoreResult {
            code,
            target: config::expand(&target),
            log,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn open_path(path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || runner::open_in_filemanager(&path))
        .await
        .map_err(|e| e.to_string())?
}

fn focus_existing() -> bool {
    Command::new("wmctrl")
        .args(["-a", "Backsync"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn instance_lock_path() -> std::path::PathBuf {
    config::state_dir(&config::load()).join(".ui.lock")
}

/// Prüft, ob hinter einer PID wirklich noch diese App steckt. Der Name kann
/// je nach Aufruf (`backsync`, `backsync-linux-x86_64`, …) variieren.
fn running_backsync(pid: u32) -> bool {
    if pid == std::process::id() {
        return false;
    }
    let status = std::fs::read_to_string(format!("/proc/{}/status", pid)).unwrap_or_default();
    if status
        .lines()
        .any(|l| l.starts_with("State:") && l.contains('Z'))
    {
        return false;
    }
    let comm = std::fs::read_to_string(format!("/proc/{}/comm", pid)).unwrap_or_default();
    if comm.trim().starts_with("backsync") {
        return true;
    }
    std::fs::read_link(format!("/proc/{}/exe", pid))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .map(|n| n.starts_with("backsync"))
        .unwrap_or(false)
}

fn single_instance() -> Option<std::fs::File> {
    use std::io::Write;
    let path = instance_lock_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(pid) = std::fs::read_to_string(&path) {
        if let Ok(pid) = pid.trim().parse::<u32>() {
            if running_backsync(pid) {
                return None;
            }
        }
    }
    let mut file = std::fs::File::create(path).ok()?;
    let _ = write!(file, "{}", std::process::id());
    Some(file)
}

fn print_json<T: Serialize>(v: &T) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn cli() -> Option<i32> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "ui" {
        return None;
    }
    if matches!(args[0].as_str(), "--tray" | "tray" | "--hidden") {
        START_HIDDEN.store(true, Ordering::Relaxed);
        return None;
    }
    match args[0].as_str() {
        "install" => {
            let autostart = !args.iter().any(|a| a == "--no-autostart");
            let start = !args.iter().any(|a| a == "--no-start");
            match install::install(&config::load(), autostart, start) {
                Ok(list) => {
                    for line in list {
                        println!("{}", line);
                    }
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "uninstall" => {
            let _ = ipc_send("quit");
            match install::uninstall(&config::load()) {
                Ok(list) => {
                    for line in list {
                        println!("{}", line);
                    }
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "version" | "--version" | "-V" => {
            println!("backsync {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        "--print" | "status" => {
            let wait = args.iter().any(|a| a == "--full");
            let s = if wait {
                status::collect_status(true)
            } else {
                status::collect_fast()
            };
            print_json(&s);
            Some(0)
        }
        "list" => {
            let cfg = config::load();
            let mut lines = Vec::new();
            for v in &cfg.vaults {
                lines.push(format!(
                    "target\t{}\t{}\t{}\t{}\t{}",
                    v.id,
                    if v.enabled { "an" } else { "aus" },
                    v.name,
                    v.storage,
                    v.location
                ));
            }
            for j in &cfg.restic_jobs {
                lines.push(format!(
                    "restic\t{}\t{}\t{}\t{}",
                    j.id,
                    if j.enabled { "an" } else { "aus" },
                    j.name,
                    j.paths.join(", ")
                ));
            }
            for j in &cfg.sync_jobs {
                lines.push(format!(
                    "sync\t{}\t{}\t{}\t{} -> {}",
                    j.id,
                    if j.enabled { "an" } else { "aus" },
                    j.name,
                    j.source,
                    j.target
                ));
            }
            println!("{}", lines.join("\n"));
            Some(0)
        }
        "config-path" => {
            println!("{}", config::config_path().display());
            Some(0)
        }
        "config" | "config-json" => {
            print_json(&config::load());
            Some(0)
        }
        "run" => {
            let cfg = config::load();
            let kind = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let id = args.get(2).map(|s| s.as_str()).unwrap_or("");
            match runner::run_job_by_id(&cfg, kind, id) {
                Ok(code) => Some(code),
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "watch" => {
            let kind = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let id = args.get(2).map(|s| s.as_str()).unwrap_or("");
            if kind != "sync" || id.is_empty() {
                eprintln!("Aufruf: backsync watch sync <id>");
                return Some(2);
            }
            let cfg = config::load();
            match config::find_sync(&cfg, id) {
                Some(job) => match runner::run_sync_watch(&cfg, job) {
                    Ok(code) => Some(code),
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Sync-Job {} nicht gefunden", id);
                    Some(2)
                }
            }
        }
        "watchdog" => {
            let cfg = config::load();
            match runner::run_watchdog(&cfg) {
                Ok(code) => Some(code),
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "apply" => {
            let cfg = config::load();
            let result = if cfg.settings.scheduler == "cron" {
                cron::install(&cfg)
            } else {
                let _ = cron::remove();
                units::install(&cfg)
            };
            match result {
                Ok(list) => {
                    println!("geschrieben: {}", list.join(", "));
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "cron-read" => match cron::read() {
            Ok(read) => {
                print_json(&read);
                Some(0)
            }
            Err(e) => {
                eprintln!("{}", e);
                Some(2)
            }
        },
        "cron-clear" => match cron::remove() {
            Ok(()) => Some(0),
            Err(e) => {
                eprintln!("{}", e);
                Some(2)
            }
        },
        "cron-print" => {
            let cfg = config::load();
            print_json(&cron::desired(&cfg));
            Some(0)
        }
        "scan" => {
            let cfg = config::load();
            print_json(&vault::scan(&cfg));
            Some(0)
        }
        "import" => {
            let cfg = config::load();
            match vault::import_scan(&cfg) {
                Ok((_, n)) => {
                    println!("übernommen: {}", n);
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "migrate" => {
            let cfg = config::load();
            match vault::migrate(&cfg) {
                Ok((_, report)) => {
                    println!(
                        "Migration: {} neue Ziele, {} neue Aufträge, {} native Repositories auf rclone umgestellt",
                        report.targets, report.jobs, report.converted
                    );
                    for w in report.warnings {
                        println!("Hinweis: {}", w);
                    }
                    println!(
                        "Hinweis: Es werden nur Standard-restic-Repositories, rclone-Remotes \
                         und cron-Einträge verwendet. restic, rclone und cron funktionieren \
                         auch ohne backsync weiter."
                    );
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "disable-legacy" => match units::disable_legacy(&config::load()) {
            Ok(list) => {
                println!("deaktiviert: {}", list.join(", "));
                Some(0)
            }
            Err(e) => {
                eprintln!("{}", e);
                Some(2)
            }
        },
        "add-path" => {
            // backsync add-path <job> <pfad>...
            let job = args.get(1).cloned().unwrap_or_default();
            let paths = args[2..].to_vec();
            match config::add_path(&job, &paths) {
                Ok(_) => Some(0),
                Err(e) => {
                    eprintln!("{}", e);
                    Some(2)
                }
            }
        }
        "snapshots" => {
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_snapshots(&cfg, j, None) {
                    Ok(v) => {
                        print_json(&v);
                        Some(0)
                    }
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "ls" => {
            // backsync ls <job> <snapshot> [pfad]
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            let snap = args.get(2).cloned().unwrap_or_else(|| "latest".into());
            let dir = args.get(3).cloned().unwrap_or_default();
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_ls(&cfg, j, &snap, &dir, false) {
                    Ok(v) => {
                        print_json(&v);
                        Some(0)
                    }
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "search" => {
            // backsync search <job> <snapshot> <muster>
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            let snap = args.get(2).cloned().unwrap_or_else(|| "latest".into());
            let pat = args.get(3).cloned().unwrap_or_default();
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_search(&cfg, j, &snap, &pat) {
                    Ok(v) => {
                        print_json(&v);
                        Some(0)
                    }
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "check" => {
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            let read_data = args.iter().any(|a| a == "--read-data");
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_check(&cfg, j, read_data) {
                    Ok(code) => Some(code),
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "prune" => {
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_prune(&cfg, j) {
                    Ok(code) => Some(code),
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "init" => {
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_init(&cfg, j) {
                    Ok(code) => Some(code),
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "history" => {
            // backsync history <job> <muster>
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            let pat = args.get(2).cloned().unwrap_or_default();
            match config::find_restic(&cfg, &job) {
                Some(j) => match runner::restic_history(&cfg, j, &pat) {
                    Ok(v) => {
                        print_json(&v);
                        Some(0)
                    }
                    Err(e) => {
                        eprintln!("{}", e);
                        Some(2)
                    }
                },
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "restore" => {
            // backsync restore <job> <snapshot> <ziel> [--include pfad] [--dry-run]
            let cfg = config::load();
            let job = args.get(1).cloned().unwrap_or_default();
            let snap = args.get(2).cloned().unwrap_or_default();
            let target = args.get(3).cloned().unwrap_or_default();
            let dry = args.iter().any(|a| a == "--dry-run");
            let include = args
                .iter()
                .position(|a| a == "--include")
                .and_then(|i| args.get(i + 1))
                .cloned();
            match config::find_restic(&cfg, &job) {
                Some(j) => {
                    match runner::restic_restore(&cfg, j, &snap, &target, include.as_deref(), dry) {
                        Ok(code) => Some(code),
                        Err(e) => {
                            eprintln!("{}", e);
                            Some(2)
                        }
                    }
                }
                None => {
                    eprintln!("Job {} nicht gefunden", job);
                    Some(2)
                }
            }
        }
        "-h" | "--help" | "help" => {
            println!(
                "backsync – Backup- und Sync-Verwaltung\n\n\
                 Aufruf ohne Argumente startet die Oberfläche,\n\
                 --tray startet nur das Symbol in der Leiste.\n\n\
                 Befehle:\n\
                   install [--no-autostart] [--no-start]   Programm, Menü, Autostart, Units\n\
                   uninstall                    Autostart, Menü und Units entfernen\n\
                   version                      Version anzeigen\n\
                   status [--full]              Status als JSON\n\
                   list                         Tresore und Jobs\n\
                   config                       Konfiguration als JSON\n\
                   add-path <job> <pfad>...     Ordner zum Backup hinzufügen\n\
                   run restic|sync|watchdog <id>\n\
                   watch sync <id>              Quellordner per inotify überwachen\n\
                   watchdog                     Wächter einmal ausführen\n\
                   apply                        Zeitpläne (cron/systemd) schreiben\n\
                   cron-print                   geplante cron-Zeilen als JSON\n\
                   cron-read                    Crontab als JSON lesen\n\
                   cron-clear                   backsync-Block entfernen\n\
                   scan                         Kandidaten aus rclone/cron/systemd\n\
                   import                       Kandidaten übernehmen\n\
                   migrate                      alles importieren (rclone/cron/systemd)\n\
                   disable-legacy               alte Units abschalten\n\
                   snapshots <job>              Snapshots als JSON\n\
                   ls <job> <snapshot> [pfad]   Dateien im Snapshot\n\
                   search <job> <snapshot> <muster>\n\
                   history <job> <muster>       Verlauf über alle Snapshots\n\
                   check <job> [--read-data]    Repository prüfen\n\
                   prune <job>                  nicht benötigte Daten entfernen\n\
                   init <job>                   Repository anlegen\n\
                   restore <job> <snapshot> <ziel> [--include pfad] [--dry-run]\n\
                   config-path                  Pfad der Konfigurationsdatei"
            );
            Some(0)
        }
        other => {
            eprintln!("Unbekannter Befehl: {}", other);
            Some(2)
        }
    }
}

fn show_main(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};

    let show = MenuItem::with_id(app, "show", "Fenster öffnen", true, None::<&str>)?;
    let backup = MenuItem::with_id(app, "backup", "Backups jetzt starten", true, None::<&str>)?;
    let sync = MenuItem::with_id(app, "sync", "Sync jetzt starten", true, None::<&str>)?;
    let watchdog = MenuItem::with_id(app, "watchdog", "Wächter prüfen", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Beenden", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(
        app,
        &[&show, &sep1, &backup, &sync, &watchdog, &sep2, &quit],
    )?;

    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
    tauri::tray::TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("Backsync")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main(app),
            "backup" => start_jobs_async("restic"),
            "sync" => start_jobs_async("sync"),
            "watchdog" => start_watchdog_async(),
            "quit" => {
                TRAY_ACTIVE.store(false, Ordering::Relaxed);
                app.exit(0);
            }
            _ => {}
        })
        .build(app)?;

    TRAY_ACTIVE.store(true, Ordering::Relaxed);
    Ok(())
}

/// Startet alle aktiven Jobs einer Art. Sind die systemd-Units installiert,
/// übernimmt systemd den Lauf; sonst läuft der Job direkt im Hintergrund.
fn start_jobs_async(kind: &'static str) {
    thread::spawn(move || {
        let cfg = config::load();
        let mut targets: Vec<(String, String, bool)> = Vec::new();
        if kind == "restic" {
            for job in cfg.restic_jobs.iter().filter(|j| j.enabled) {
                let unit = config::restic_unit(job);
                let installed = units::is_installed(&unit);
                targets.push((job.id.clone(), unit, installed));
            }
        } else {
            for job in cfg.sync_jobs.iter().filter(|j| j.enabled) {
                let unit = config::sync_unit(job);
                let installed = units::is_installed(&unit);
                targets.push((job.id.clone(), unit, installed));
            }
        }

        for (id, unit, installed) in targets {
            if installed {
                let _ = Command::new("systemctl")
                    .args(["--user", "start", "--no-block", &unit])
                    .env("PATH", exec::path_env())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            } else {
                let _ = runner::run_job_by_id(&cfg, kind, &id);
            }
        }
    });
}

fn start_watchdog_async() {
    thread::spawn(|| {
        let _ = runner::run_watchdog(&config::load());
    });
}

fn ipc_path() -> std::path::PathBuf {
    config::state_dir(&config::load()).join(".ui.sock")
}

fn ipc_send(msg: &str) -> bool {
    let path = ipc_path();
    for _ in 0..20 {
        if let Ok(mut stream) = UnixStream::connect(&path) {
            if writeln!(stream, "{}", msg).is_ok() && stream.flush().is_ok() {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Kleiner Steuerkanal, damit ein zweiter Aufruf das bereits laufende
/// Tray-Fenster öffnet bzw. die Instanz beenden kann.
fn start_ipc_server(app: tauri::AppHandle) {
    let path = ipc_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("IPC-Socket {}: {}", path.display(), e);
            return;
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));

    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => continue,
            };
            let msg = {
                let mut reader = std::io::BufReader::new(&stream);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                line.trim().to_string()
            };
            match msg.as_str() {
                "show" => show_main(&app),
                "quit" => {
                    TRAY_ACTIVE.store(false, Ordering::Relaxed);
                    app.exit(0);
                    return;
                }
                "ping" => {
                    let _ = stream.write_all(b"ok\n");
                }
                _ => {}
            }
        }
    });
}

fn run_ui() {
    let _instance = match single_instance() {
        Some(f) => f,
        None => {
            if !ipc_send("show") {
                focus_existing();
            }
            return;
        }
    };

    if env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    tauri::Builder::default()
        .setup(|app| {
            use tauri::Manager;
            if setup_tray(app.handle()).is_err() {
                // Ohne Tray darf ein verborgener Start nicht ohne Fenster enden.
                START_HIDDEN.store(false, Ordering::Relaxed);
            }
            start_ipc_server(app.handle().clone());
            watch::start(app.handle().clone());
            if !START_HIDDEN.load(Ordering::Relaxed) {
                let window = app.get_webview_window("main");
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(1500));
                    if let Some(w) = window {
                        let _ = w.show();
                    }
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if TRAY_ACTIVE.load(Ordering::Relaxed) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            status,
            status_fast,
            refresh,
            ready,
            config_get,
            config_path,
            config_save,
            target_save,
            target_remove,
            rclone_remotes,
            rclone_configs,
            rclone_authorize,
            target_dirs,
            system_scan,
            system_import,
            migrate,
            job_save,
            job_remove,
            cron_read,
            cron_absorb,
            apply_units,
            remove_units,
            disable_legacy_units,
            run_job,
            cancel_job,
            job_log,
            pick_folder,
            pick_folders,
            add_paths,
            remove_path,
            snapshots,
            snapshot_files,
            search_files,
            history,
            check_repo,
            prune_repo,
            init_repo,
            restore,
            open_path
        ])
        .run(tauri::generate_context!())
        .expect("Fehler beim Start der Tauri-App");
}

fn main() {
    static CLI_RESULT: OnceLock<Option<i32>> = OnceLock::new();
    let code = *CLI_RESULT.get_or_init(cli);
    if let Some(c) = code {
        std::process::exit(c);
    }
    run_ui();
}
