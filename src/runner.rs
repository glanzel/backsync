use crate::config::{self, Config, ResticJob, SyncJob};
use crate::exec::{self, Output};
use notify_debouncer_full::notify::{self, EventKind, RecursiveMode};
use notify_debouncer_full::{new_debouncer, DebounceEventResult};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub fn job_key(kind: &str, id: &str) -> String {
    format!("{}:{}", kind, id)
}

pub fn restic_bin(cfg: &Config) -> String {
    if !cfg.settings.binary.is_empty() {
        return config::expand(&cfg.settings.binary);
    }
    if let Ok(p) = std::env::var("BACKSYNC_RESTIC") {
        if !p.is_empty() {
            return p;
        }
    }
    if let Some(p) = exec::which(&["restic"]) {
        return p;
    }
    config::home()
        .join(".local/bin/restic")
        .to_string_lossy()
        .into_owned()
}

pub fn restic_env(_cfg: &Config, job: &ResticJob) -> Vec<(&'static str, String)> {
    let cache = if job.cache_dir.is_empty() {
        config::home()
            .join(".cache/restic")
            .to_string_lossy()
            .into_owned()
    } else {
        config::expand(&job.cache_dir)
    };
    let mut env = vec![
        ("RESTIC_REPOSITORY", config::expand(&job.repository)),
        ("RESTIC_PASSWORD_FILE", config::expand(&job.password_file)),
        ("RESTIC_CACHE_DIR", cache),
    ];
    // Von uns verwaltete rclone-Remotes liegen in einer eigenen, nur für
    // diesen Tresor gültigen Konfigurationsdatei.
    if !job.rclone_config.is_empty() {
        env.push(("RCLONE_CONFIG", config::expand(&job.rclone_config)));
    }
    env
}

fn parse_duration(s: &str, fallback: Duration) -> Duration {
    let s = s.trim();
    if s.is_empty() {
        return fallback;
    }
    let (num, unit) = s.split_at(s.trim_end_matches(|c: char| !c.is_ascii_digit()).len());
    let _ = unit;
    let n: u64 = match num.trim().parse() {
        Ok(n) => n,
        Err(_) => return fallback,
    };
    let mult = if s.ends_with("ms") {
        1
    } else if s.ends_with('s') {
        1000
    } else if s.ends_with('m') {
        60_000
    } else if s.ends_with('h') {
        3_600_000
    } else if s.ends_with('d') {
        86_400_000
    } else {
        1000
    };
    if s.ends_with("ms") {
        Duration::from_millis(n)
    } else {
        Duration::from_millis(n.saturating_mul(mult))
    }
}

pub fn restic_timeout(job: &ResticJob) -> Duration {
    parse_duration(&job.timeout, Duration::from_secs(12 * 3600))
}

pub fn sync_timeout(job: &SyncJob) -> Duration {
    parse_duration(&job.timeout, Duration::from_secs(24 * 3600))
}

fn opt(v: Option<u32>) -> Option<String> {
    v.map(|x| x.to_string())
}

pub fn restic_args_backup(job: &ResticJob) -> Vec<String> {
    let mut a = vec!["backup".to_string()];
    for p in &job.paths {
        a.push(config::expand(p));
    }
    if !job.exclude_file.is_empty() {
        a.push("--exclude-file".into());
        a.push(config::expand(&job.exclude_file));
    }
    for e in &job.exclude {
        a.push("--exclude".into());
        a.push(e.clone());
    }
    if job.exclude_caches {
        a.push("--exclude-caches".into());
    }
    if job.one_file_system {
        a.push("--one-file-system".into());
    }
    if !job.host.is_empty() {
        a.push("--host".into());
        a.push(job.host.clone());
    }
    for t in &job.tags {
        a.push("--tag".into());
        a.push(t.clone());
    }
    a.push("--verbose".into());
    a
}

pub fn restic_args_forget(job: &ResticJob) -> Vec<String> {
    let mut a = vec!["forget".to_string()];
    if !job.host.is_empty() {
        a.push("--host".into());
        a.push(job.host.clone());
    }
    for t in &job.tags {
        a.push("--tag".into());
        a.push(t.clone());
    }
    if let Some(v) = opt(job.keep_last) {
        a.push("--keep-last".into());
        a.push(v);
    }
    if let Some(v) = opt(job.keep_daily) {
        a.push("--keep-daily".into());
        a.push(v);
    }
    if let Some(v) = opt(job.keep_weekly) {
        a.push("--keep-weekly".into());
        a.push(v);
    }
    if let Some(v) = opt(job.keep_monthly) {
        a.push("--keep-monthly".into());
        a.push(v);
    }
    if let Some(v) = opt(job.keep_yearly) {
        a.push("--keep-yearly".into());
        a.push(v);
    }
    a
}

pub fn sync_args(job: &SyncJob, stamp: &str) -> Vec<String> {
    let mode = if job.mode == "copy" { "copy" } else { "sync" };
    let mut a = vec![
        mode.to_string(),
        config::expand(&job.source),
        config::expand(&job.target),
    ];
    if !job.backup_dir.is_empty() {
        let dir = job.backup_dir.replace("{timestamp}", stamp);
        let dir = if dir.starts_with('/') || dir.contains(':') {
            dir
        } else {
            format!("{}/{}", job.target.trim_end_matches('/'), dir)
        };
        a.push("--backup-dir".into());
        a.push(dir);
    }
    a.push("--size-only".into());
    for e in &job.exclude {
        a.push("--exclude".into());
        a.push(e.clone());
    }
    if let Some(t) = job.transfers {
        a.push("--transfers".into());
        a.push(t.to_string());
    }
    if let Some(c) = job.checkers {
        a.push("--checkers".into());
        a.push(c.to_string());
    }
    a.push("--retries".into());
    a.push("3".into());
    a.push("--low-level-retries".into());
    a.push("20".into());
    a.push("--timeout".into());
    a.push("10m".into());
    a.push("--contimeout".into());
    a.push("1m".into());
    a.push("--stats".into());
    a.push("15s".into());
    a.push("--stats-one-line".into());
    a.push("-v".into());
    for f in &job.extra_flags {
        a.push(f.clone());
    }
    a
}

pub fn network_ok(timeout: Duration) -> bool {
    crate::exec::run(
        "rclone",
        &[
            "about",
            "pcloud:",
            "--timeout",
            "20s",
            "--contimeout",
            "10s",
        ],
        &[],
        timeout,
    )
    .ok()
}

pub fn run_restic_job(cfg: &Config, job: &ResticJob) -> Result<i32, String> {
    let targets = config::resolved_restic_jobs(cfg, job);
    if targets.is_empty() {
        return Err(format!("{}: kein Tresor ausgewählt", job.name));
    }
    let log = config::log_path(cfg, "restic", &job.id);
    if targets.len() > 1 {
        exec::append_log(
            &log,
            &format!("Auftrag „{}“ für {} Tresore", job.name, targets.len()),
        );
    }
    let mut first_error: Option<String> = None;
    let mut last_code = 0;
    for (idx, target) in targets.iter().enumerate() {
        if targets.len() > 1 {
            let vault_name = config::find_vault(cfg, &target.vault_id)
                .map(|v| v.name.clone())
                .unwrap_or_else(|| target.repository.clone());
            exec::append_log(
                &log,
                &format!(
                    "Tresor {}/{}: {} ({})",
                    idx + 1,
                    targets.len(),
                    vault_name,
                    target.repository
                ),
            );
        }
        match run_restic_target(cfg, target) {
            Ok(0) => {}
            Ok(code) => {
                last_code = code;
                first_error.get_or_insert_with(|| {
                    format!(
                        "Tresor {}: restic endete mit Code {}",
                        target.repository, code
                    )
                });
            }
            Err(e) => {
                last_code = 2;
                first_error.get_or_insert(e);
            }
        }
    }
    if let Some(e) = first_error {
        if last_code == 0 {
            last_code = 2;
        }
        let _ = e;
    }
    if last_code == 0 {
        refresh_alarm_after_success(cfg);
    }
    Ok(last_code)
}

/// Nach einem erfolgreichen Lauf den Wächter anstoßen, damit ein alter Alarm
/// sofort verschwindet und nicht bis zum nächsten Zeitplan stehen bleibt.
fn refresh_alarm_after_success(cfg: &Config) {
    if !config::alarm_path(cfg).exists() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = Command::new(exe)
        .args(["run", "watchdog"])
        .env("PATH", exec::path_env())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Entfernt veraltete restic-Locks. `restic unlock` lässt Locks laufender
/// Prozesse stehen und räumt nur die auf, deren Prozess nicht mehr existiert.
pub fn restic_unlock(cfg: &Config, job: &ResticJob) -> Result<i32, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let log = config::log_path(cfg, "restic", &job.id);
    let args = ["unlock".to_string()];
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run(
        &bin,
        &args_ref,
        &env,
        Duration::from_secs(300),
    );
    let mut text = out.stdout.trim().to_string();
    if !out.stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(out.stderr.trim());
    }
    if !text.is_empty() {
        exec::append_log(&log, &format!("restic unlock: {}", text));
    }
    Ok(out.code)
}

fn run_restic_target(cfg: &Config, job: &ResticJob) -> Result<i32, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let log = config::log_path(cfg, "restic", &job.id);
    let key = job_key("restic", &job.id);
    if exec::is_running(&key) {
        return Err(format!("{}: läuft bereits", job.name));
    }
    // Ein abgebrochener oder abgestürzter Lauf kann einen Lock hinterlassen.
    let _ = restic_unlock(cfg, job);
    let env_refs: Vec<(&str, String)> = env.clone();
    let args = restic_args_backup(job);
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let mut code = exec::run_logged(
        &bin,
        &args_ref,
        &env_refs,
        restic_timeout(job),
        &log,
        Some(&key),
    )?;
    if code == 11 {
        let _ = restic_unlock(cfg, job);
        code = exec::run_logged(
            &bin,
            &args_ref,
            &env_refs,
            restic_timeout(job),
            &log,
            Some(&key),
        )?;
    }
    if code != 0 {
        return Ok(code);
    }
    let has_policy = job.keep_last.is_some()
        || job.keep_daily.is_some()
        || job.keep_weekly.is_some()
        || job.keep_monthly.is_some()
        || job.keep_yearly.is_some();
    if !has_policy {
        return Ok(0);
    }
    let forget = restic_args_forget(job);
    let forget_ref: Vec<&str> = forget.iter().map(|s| s.as_str()).collect();
    let mut code = exec::run_logged(
        &bin,
        &forget_ref,
        &env_refs,
        Duration::from_secs(3600),
        &log,
        Some(&key),
    )?;
    if code == 11 {
        let _ = restic_unlock(cfg, job);
        code = exec::run_logged(
            &bin,
            &forget_ref,
            &env_refs,
            Duration::from_secs(3600),
            &log,
            Some(&key),
        )?;
    }
    Ok(code)
}

pub fn run_sync_job(cfg: &Config, job: &SyncJob) -> Result<i32, String> {
    let log = config::log_path(cfg, "sync", &job.id);
    let key = job_key("sync", &job.id);
    if exec::is_running(&key) {
        return Err(format!("{}: läuft bereits", job.name));
    }
    let stamp = exec::now_iso()
        .replace([':', '-'], "")
        .chars()
        .take(15)
        .collect::<String>();
    let args = sync_args(job, &stamp);
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let env = if job.rclone_config.is_empty() {
        Vec::new()
    } else {
        vec![("RCLONE_CONFIG", config::expand(&job.rclone_config))]
    };
    let env_ref: Vec<(&str, String)> = env;
    let code = exec::run_logged(
        "rclone",
        &args_ref,
        &env_ref,
        sync_timeout(job),
        &log,
        Some(&key),
    )?;
    if code == 0 {
        refresh_alarm_after_success(cfg);
    }
    Ok(code)
}

fn parse_watch_duration(s: &str, fallback: Duration) -> Duration {
    let duration = parse_duration(s, fallback);
    if duration < Duration::from_secs(1) {
        Duration::from_secs(1)
    } else {
        duration
    }
}

fn relevant_event(event: &notify_debouncer_full::DebouncedEvent) -> bool {
    !matches!(event.event.kind, EventKind::Access(_) | EventKind::Other)
}

fn is_watch_limit_error(error: &notify::Error) -> bool {
    match &error.kind {
        notify::ErrorKind::MaxFilesWatch => true,
        notify::ErrorKind::Io(io) => io.raw_os_error() == Some(28),
        _ => false,
    }
}

fn run_watch_sync(cfg: &Config, job: &SyncJob) -> Result<i32, String> {
    for attempt in 1..=3 {
        match run_sync_job(cfg, job) {
            Ok(code) => return Ok(code),
            Err(e) if e.contains("läuft bereits") => {
                if attempt < 3 {
                    eprintln!("{} (warte auf laufenden Abgleich)", e);
                    thread::sleep(Duration::from_secs(5));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err("Abgleich läuft bereits seit längerem; nächster Versuch beim nächsten Ereignis".into())
}

fn initial_sync(cfg: &Config, job: &SyncJob) {
    println!("Startabgleich: {}", job.name);
    match run_watch_sync(cfg, job) {
        Ok(0) => println!("Startabgleich OK"),
        Ok(code) => eprintln!("Startabgleich: rclone endete mit Code {}", code),
        Err(e) => eprintln!("Startabgleich: {}", e),
    }
}

fn interval_watch(cfg: &Config, job: &SyncJob) -> Result<i32, String> {
    let mut interval = parse_duration(&job.schedule, Duration::from_secs(6 * 3600));
    if interval < Duration::from_secs(60) {
        interval = Duration::from_secs(60);
    }
    println!(
        "Fallback: periodischer Abgleich alle {} s",
        interval.as_secs()
    );
    loop {
        if let Err(e) = run_watch_sync(cfg, job) {
            eprintln!("Sync: {}", e);
        }
        thread::sleep(interval);
    }
}

fn watch_fallback(
    cfg: &Config,
    job: &SyncJob,
    source: &str,
    error: &notify::Error,
) -> Result<i32, String> {
    let watches = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .unwrap_or_else(|_| "?".into());
    let msg = format!(
        "inotify-Watch für {} nicht möglich: {}\n\
         Erhöhe fs.inotify.max_user_watches (aktuell {}).",
        source,
        error,
        watches.trim()
    );
    eprintln!("{}", msg);
    let _ = exec::run(
        "notify-send",
        &[
            "-u",
            "critical",
            "-a",
            "Backsync",
            "Sync-Wächter",
            &msg,
        ],
        &[],
        Duration::from_secs(10),
    );

    match job.watch_fallback.as_str() {
        "interval" => interval_watch(cfg, job),
        "none" => Ok(0),
        _ => {
            println!("Fallback: cron übernimmt die regelmäßigen Abgleiche.");
            Ok(0)
        }
    }
}

/// Überwacht den Quellordner per inotify. Zu Beginn läuft ein vollständiger
/// Abgleich, danach löst jede Änderungsserie nach der Debounce-Zeit einen
/// weiteren rclone-Lauf aus.
pub fn run_sync_watch(cfg: &Config, job: &SyncJob) -> Result<i32, String> {
    let source = config::expand(&job.source);
    let source_path = Path::new(&source);
    if !source_path.exists() {
        return Err(format!("Quelle existiert nicht: {}", source));
    }
    if !source_path.is_dir() {
        return Err(format!("Quelle ist kein Ordner: {}", source));
    }

    let debounce = parse_watch_duration(&job.watch_debounce, Duration::from_secs(5));
    let (tx, rx) = mpsc::channel::<DebounceEventResult>();
    let mut debouncer = new_debouncer(debounce, None, move |result| {
        let _ = tx.send(result);
    })
    .map_err(|e| format!("inotify: {}", e))?;

    if let Err(e) = debouncer.watch(source_path, RecursiveMode::Recursive) {
        if is_watch_limit_error(&e) {
            return watch_fallback(cfg, job, &source, &e);
        }
        return Err(format!("Wächter für {}: {}", source, e));
    }

    println!("Wächter aktiv: {}", source);
    // Erst nach dem Scharfschalten des Watchers abgleichen, damit Änderungen
    // zwischen Scan und Watch-Start nicht verloren gehen.
    initial_sync(cfg, job);

    loop {
        let result = rx.recv().map_err(|e| format!("Wächter-Kanal: {}", e))?;
        match result {
            Ok(events) => {
                if !events.iter().any(relevant_event) {
                    continue;
                }
                // Bereits eingetroffene Stapel einsammeln, damit eine große
                // Änderungsserie nur einen Lauf auslöst.
                while let Ok(next) = rx.try_recv() {
                    if let Err(errors) = next {
                        if let Some(e) = errors.iter().find(|e| is_watch_limit_error(e)) {
                            return watch_fallback(cfg, job, &source, e);
                        }
                    }
                }
                println!("Änderungen erkannt, starte Abgleich");
                if let Err(e) = run_watch_sync(cfg, job) {
                    eprintln!("Sync: {}", e);
                }
            }
            Err(errors) => {
                if let Some(e) = errors.iter().find(|e| is_watch_limit_error(e)) {
                    return watch_fallback(cfg, job, &source, e);
                }
                for e in errors {
                    eprintln!("Wächter: {}", e);
                }
            }
        }
    }
}

pub fn run_watchdog(cfg: &Config) -> Result<i32, String> {
    let log = config::log_path(cfg, "watchdog", "main");
    let alarm = config::alarm_path(cfg);
    let mut problems: Vec<String> = Vec::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    for job in cfg.restic_jobs.iter().filter(|j| j.enabled) {
        if exec::is_running(&job_key("restic", &job.id)) {
            continue;
        }
        if cfg.settings.scheduler == "cron" {
            let log = config::log_path(cfg, "restic", &job.id);
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if let Some(code) = last_code(&text) {
                if code != 0 {
                    let detail = crate::status::run_error_from_log(&text, "Backup");
                    let msg = if detail.is_empty() {
                        format!("letzter Lauf fehlgeschlagen (Code {})", code)
                    } else {
                        detail
                    };
                    problems.push(format!("{}: {}", job.name, msg));
                    continue;
                }
            }
            match last_start(&text).and_then(|ts| age_hours(&ts, now)) {
                Some(age) if age >= cfg.settings.max_restic_h => problems.push(format!(
                    "{}: letzter Erfolg vor {} h (Grenze {} h)",
                    job.name, age, cfg.settings.max_restic_h
                )),
                None => problems.push(format!("{}: noch kein Lauf im Log", job.name)),
                _ => {}
            }
            continue;
        }
        let unit = config::restic_unit(job);
        let state = prop(&unit, "ActiveState");
        let result = prop(&unit, "Result");
        if state == "active" || state == "activating" {
            continue;
        }
        if !result.is_empty() && result != "success" {
            problems.push(format!(
                "{}: letzter Lauf fehlgeschlagen (Result: {})",
                job.name, result
            ));
            continue;
        }
        if let Some(age) = age_hours(&prop(&unit, "ExecMainExitTimestamp"), now) {
            if age >= cfg.settings.max_restic_h {
                problems.push(format!(
                    "{}: letzter Erfolg vor {} h (Grenze {} h)",
                    job.name, age, cfg.settings.max_restic_h
                ));
            }
        }
    }

    for job in cfg.sync_jobs.iter().filter(|j| j.enabled) {
        if exec::is_running(&job_key("sync", &job.id)) {
            continue;
        }
        if cfg.settings.scheduler == "cron" {
            let log = config::log_path(cfg, "sync", &job.id);
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if let Some(code) = last_code(&text) {
                if code != 0 {
                    let detail = crate::status::run_error_from_log(&text, "Sync");
                    let msg = if detail.is_empty() {
                        format!("letzter Lauf fehlgeschlagen (Code {})", code)
                    } else {
                        detail
                    };
                    problems.push(format!("{}: {}", job.name, msg));
                    continue;
                }
            }
            match last_start(&text).and_then(|ts| age_hours(&ts, now)) {
                Some(age) if age >= cfg.settings.max_sync_h => problems.push(format!(
                    "{}: letzter Erfolg vor {} h (Grenze {} h)",
                    job.name, age, cfg.settings.max_sync_h
                )),
                None => problems.push(format!("{}: noch kein Lauf im Log", job.name)),
                _ => {}
            }
            continue;
        }
        let unit = config::sync_unit(job);
        let state = prop(&unit, "ActiveState");
        let result = prop(&unit, "Result");
        if state == "active" || state == "activating" {
            continue;
        }
        if !result.is_empty() && result != "success" {
            problems.push(format!(
                "{}: letzter Lauf fehlgeschlagen (Result: {})",
                job.name, result
            ));
            continue;
        }
        if let Some(age) = age_hours(&prop(&unit, "ExecMainExitTimestamp"), now) {
            if age >= cfg.settings.max_sync_h {
                problems.push(format!(
                    "{}: letzter Erfolg vor {} h (Grenze {} h)",
                    job.name, age, cfg.settings.max_sync_h
                ));
            }
        }
    }

    let needs_net = !cfg.restic_jobs.is_empty() || !cfg.sync_jobs.is_empty();
    if needs_net && !network_ok(Duration::from_secs(60)) {
        problems.push("pCloud/Remote nicht erreichbar".into());
    }

    let text = problems.join("\n");
    let _ = std::fs::create_dir_all(config::state_dir(cfg));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| format!("{}: {}", log.display(), e))?;
    use std::io::Write;
    let _ = writeln!(file, "=== {}", exec::now_iso());

    if problems.is_empty() {
        let _ = std::fs::remove_file(&alarm);
        let _ = writeln!(file, "OK: alles aktuell");
        return Ok(0);
    }
    let _ = writeln!(file, "PROBLEM:\n{}", text);
    let msg = format!(
        "Backup-Problem am {}:\n\n{}",
        exec::human(&exec::now_iso()),
        text
    );
    let _ = std::fs::write(&alarm, &msg);
    let _ = exec::run(
        "notify-send",
        &[
            "-u",
            "critical",
            "-a",
            "Backup",
            "-i",
            "dialog-error",
            "Backup-Problem",
            &msg,
        ],
        &[],
        Duration::from_secs(10),
    );
    Ok(1)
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

fn last_start(log: &str) -> Option<String> {
    for line in log.lines().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== ") {
            if rest.contains(" start:") {
                return Some(rest.split_whitespace().next()?.to_string());
            }
        }
    }
    None
}

fn last_code(log: &str) -> Option<i32> {
    for line in log.lines().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== ") {
            if let Some(pos) = rest.find("ende: Code ") {
                return rest[pos + "ende: Code ".len()..]
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok();
            }
        }
    }
    None
}

fn age_hours(ts: &str, now: u64) -> Option<u64> {
    let ts = ts.trim();
    if ts.is_empty() || ts == "n/a" {
        return None;
    }
    let out = exec::run("date", &["-d", ts, "+%s"], &[], Duration::from_secs(5));
    let secs: u64 = out.stdout.trim().parse().ok()?;
    Some(now.saturating_sub(secs) / 3600)
}

pub fn run_job_by_id(cfg: &Config, kind: &str, id: &str) -> Result<i32, String> {
    match kind {
        "restic" => {
            let job = config::find_restic(cfg, id)
                .ok_or_else(|| format!("Restic-Job {} nicht gefunden", id))?;
            run_restic_job(cfg, job)
        }
        "sync" => {
            let job = config::find_sync(cfg, id)
                .ok_or_else(|| format!("Sync-Job {} nicht gefunden", id))?;
            run_sync_job(cfg, job)
        }
        "watchdog" => run_watchdog(cfg),
        _ => Err(format!("unbekannte Art: {}", kind)),
    }
}

pub fn restic_snapshots(
    cfg: &Config,
    job: &ResticJob,
    limit: Option<u32>,
) -> Result<serde_json::Value, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let env_ref: Vec<(&str, String)> = env;
    let mut args = vec!["snapshots".to_string(), "--json".to_string()];
    if let Some(n) = limit {
        args.push("--latest".into());
        args.push(n.to_string());
    }
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run(&bin, &args_ref, &env_ref, Duration::from_secs(120));
    if !out.ok() {
        return Err(out.stderr.trim().to_string());
    }
    serde_json::from_str(&out.stdout).map_err(|e| format!("restic-Ausgabe: {}", e))
}

pub fn restic_ls(
    cfg: &Config,
    job: &ResticJob,
    snapshot: &str,
    dir: &str,
    recursive: bool,
) -> Result<Vec<serde_json::Value>, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let mut args = vec!["ls".to_string(), "--json".to_string(), "-l".to_string()];
    if recursive {
        args.push("--recursive".into());
    }
    args.push(snapshot.to_string());
    if !dir.is_empty() {
        args.push(dir.to_string());
    }
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run(&bin, &args_ref, &env, Duration::from_secs(180));
    if !out.ok() {
        return Err(out.stderr.trim().to_string());
    }
    let mut nodes = Vec::new();
    for line in out.stdout.lines() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            if v.get("message_type").and_then(|x| x.as_str()) == Some("node") {
                nodes.push(v);
            }
        }
    }
    Ok(nodes)
}

/// `snapshot` leer lassen, um über alle Snapshots zu suchen.
pub fn restic_search(
    cfg: &Config,
    job: &ResticJob,
    snapshot: &str,
    pattern: &str,
) -> Result<Vec<serde_json::Value>, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let mut args = vec!["find".to_string(), "--json".to_string(), "-l".to_string()];
    if !snapshot.trim().is_empty() {
        args.push("--snapshot".into());
        args.push(snapshot.to_string());
    }
    if !job.host.is_empty() && snapshot.trim().is_empty() {
        args.push("--host".into());
        args.push(job.host.clone());
    }
    args.push(pattern.to_string());
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run(&bin, &args_ref, &env, Duration::from_secs(180));
    if !out.ok() {
        return Err(out.stderr.trim().to_string());
    }
    Ok(serde_json::from_str(&out.stdout).unwrap_or_default())
}

/// Sucht eine Datei über alle Snapshots und liefert flache Treffer.
pub fn restic_history(
    cfg: &Config,
    job: &ResticJob,
    pattern: &str,
) -> Result<Vec<serde_json::Value>, String> {
    let blocks = restic_search(cfg, job, "", pattern)?;
    let mut out = Vec::new();
    for block in blocks {
        let sid = block["snapshot"].as_str().unwrap_or("").to_string();
        let short: String = sid.chars().take(8).collect();
        for m in block["matches"].as_array().cloned().unwrap_or_default() {
            out.push(serde_json::json!({
                "snapshot": sid,
                "short_id": short,
                "path": m["path"],
                "name": m["path"].as_str().unwrap_or("").rsplit('/').next().unwrap_or(""),
                "type": m["type"],
                "size": m["size"],
                "mtime": m["mtime"],
            }));
        }
    }
    Ok(out)
}

/// Prüft das Repository (restic check, optional mit Datenprüfung).
pub fn restic_check(cfg: &Config, job: &ResticJob, read_data: bool) -> Result<i32, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let log = config::log_path(cfg, "check", &job.id);
    let _ = restic_unlock(cfg, job);
    let mut args = vec!["check".to_string()];
    if read_data {
        args.push("--read-data-subset".into());
        args.push("5%".into());
    }
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    exec::run_logged(
        &bin,
        &args_ref,
        &env,
        Duration::from_secs(12 * 3600),
        &log,
        Some(&job_key("check", &job.id)),
    )
}

/// Entfernt nicht mehr benötigte Daten (restic prune).
pub fn restic_prune(cfg: &Config, job: &ResticJob) -> Result<i32, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let log = config::log_path(cfg, "prune", &job.id);
    let _ = restic_unlock(cfg, job);
    let args = ["prune".to_string()];
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    exec::run_logged(
        &bin,
        &args_ref,
        &env,
        Duration::from_secs(12 * 3600),
        &log,
        Some(&job_key("prune", &job.id)),
    )
}

/// Legt ein neues Repository an.
pub fn restic_init(cfg: &Config, job: &ResticJob) -> Result<i32, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let log = config::log_path(cfg, "init", &job.id);
    let args = ["init".to_string()];
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    exec::run_logged(
        &bin,
        &args_ref,
        &env,
        Duration::from_secs(600),
        &log,
        Some(&job_key("init", &job.id)),
    )
}

pub fn restic_restore(
    cfg: &Config,
    job: &ResticJob,
    snapshot: &str,
    target: &str,
    include: Option<&str>,
    dry_run: bool,
) -> Result<i32, String> {
    let bin = restic_bin(cfg);
    let env = restic_env(cfg, job);
    let log = config::log_path(cfg, "restore", &job.id);
    let target = config::expand(target);
    let _ = std::fs::create_dir_all(&target);
    let mut args = vec![
        "restore".to_string(),
        snapshot.to_string(),
        "--target".to_string(),
        target,
    ];
    if let Some(i) = include {
        if !i.trim().is_empty() {
            args.push("--include".into());
            args.push(i.to_string());
        }
    }
    if dry_run {
        args.push("--dry-run".into());
        args.push("-v".into());
    }
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    exec::run_logged(
        &bin,
        &args_ref,
        &env,
        Duration::from_secs(6 * 3600),
        &log,
        Some(&job_key("restore", &job.id)),
    )
}

pub fn open_in_filemanager(path: &str) -> Result<(), String> {
    let p = config::expand(path);
    if !Path::new(&p).exists() {
        if let Some(parent) = Path::new(&p).parent() {
            if parent.exists() {
                return exec::run(
                    "xdg-open",
                    &[parent.to_string_lossy().as_ref()],
                    &[],
                    Duration::from_secs(10),
                )
                .ok()
                .then_some(())
                .ok_or_else(|| "xdg-open fehlgeschlagen".into());
            }
        }
        return Err(format!("Pfad existiert nicht: {}", p));
    }
    let out: Output = exec::run("xdg-open", &[&p], &[], Duration::from_secs(10));
    if out.ok() {
        Ok(())
    } else {
        Err(out.stderr)
    }
}
