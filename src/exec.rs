use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub fn path_env() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() {
        "/usr/local/bin:/usr/bin:/bin:/snap/bin".into()
    } else {
        format!("{}/.local/bin:/usr/local/bin:/usr/bin:/bin:/snap/bin", home)
    }
}

#[derive(Default, Debug)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

fn base(cmd: &str, args: &[&str], envs: &[(&str, String)]) -> Command {
    let mut c = Command::new(cmd);
    c.args(args)
        .env("PATH", path_env())
        .stdin(Stdio::null())
        // Eigene Prozessgruppe, damit beim Timeout auch rclone-Kinder beendet werden.
        .process_group(0);
    for (k, v) in envs {
        c.env(k, v);
    }
    c
}

fn kill_group(pgid: i32) {
    // `--` ist nötig: sonst interpretiert kill die negative Gruppen-ID als
    // Signalangabe und beendet nichts.
    let _ = Command::new("kill")
        .args(["-TERM", "--", &format!("-{}", pgid)])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn kill_group_hard(pgid: i32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", pgid)])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Laufende Prozessgruppen, die aus der Oberfläche gestartet wurden.
/// Schlüssel ist z. B. `restic:dokumente`. Nur so lässt sich ein Lauf, der
/// nicht über systemd läuft, gezielt wieder abbrechen.
fn running_map() -> &'static Mutex<HashMap<String, i32>> {
    static RUNNING: OnceLock<Mutex<HashMap<String, i32>>> = OnceLock::new();
    RUNNING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn run_dir() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home).join(".local/state/backsync/runs")
}

fn pid_file(key: &str) -> std::path::PathBuf {
    let safe: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    run_dir().join(format!("{}.pid", safe))
}

fn read_pid(key: &str) -> Option<i32> {
    let text = fs::read_to_string(pid_file(key)).ok()?;
    text.trim().parse::<i32>().ok().filter(|pid| *pid > 0)
}

fn pid_alive(pid: i32) -> bool {
    std::path::Path::new(&format!("/proc/{}", pid)).exists()
}

fn write_pid(key: &str, pid: i32) -> bool {
    let path = pid_file(key);
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Some(old) = read_pid(key) {
        if pid_alive(old) {
            return false;
        }
        let _ = fs::remove_file(&path);
    }
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .and_then(|mut f| writeln!(f, "{}", pid))
        .is_ok()
}

fn clear_pid(key: &str) {
    let _ = fs::remove_file(pid_file(key));
}

struct RunningGuard(Option<String>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if let Some(key) = &self.0 {
            unregister_running(key);
            clear_pid(key);
        }
    }
}

fn register_running(key: &str, pgid: i32) {
    if key.is_empty() {
        return;
    }
    running_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_string(), pgid);
}

fn unregister_running(key: &str) {
    running_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
}

pub fn is_running(key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    if running_map()
        .lock()
        .map(|m| m.contains_key(key))
        .unwrap_or(false)
    {
        return true;
    }
    // Läufe aus cron/systemd sind eigene Prozesse. Die PID-Datei macht sie
    // auch für die Oberfläche sichtbar.
    match read_pid(key) {
        Some(pid) if pid_alive(pid) => true,
        Some(_) => {
            let _ = fs::remove_file(pid_file(key));
            false
        }
        None => false,
    }
}

/// Bricht eine laufende Prozessgruppe ab. Gibt `false` zurück, wenn unter
/// diesem Schlüssel nichts läuft.
pub fn cancel_running(key: &str) -> bool {
    let pid = running_map()
        .lock()
        .ok()
        .and_then(|m| m.get(key).copied())
        .or_else(|| read_pid(key).filter(|pid| pid_alive(*pid)));
    match pid {
        Some(pid) => {
            kill_group(pid);
            // Kurz auf das saubere Ende warten; danach hart nachfassen.
            for _ in 0..20 {
                if !pid_alive(pid) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            if pid_alive(pid) {
                kill_group_hard(pid);
                thread::sleep(Duration::from_millis(100));
            }
            let _ = fs::remove_file(pid_file(key));
            true
        }
        None => false,
    }
}

pub fn run(cmd: &str, args: &[&str], envs: &[(&str, String)], timeout: Duration) -> Output {
    let mut child = match base(cmd, args, envs)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return Output {
                code: -1,
                stdout: String::new(),
                stderr: format!("{}: {}", cmd, e),
            }
        }
    };
    let pgid = child.id() as i32;
    let (tx, rx) = mpsc::channel();
    let (tx2, rx2) = mpsc::channel();
    if let Some(mut out) = child.stdout.take() {
        thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            let _ = tx.send(s);
        });
    }
    if let Some(mut err) = child.stderr.take() {
        thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            let _ = tx2.send(s);
        });
    }

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_group(pgid);
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break,
        }
    }

    let stdout = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    let stderr = rx2.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    let code = if timed_out {
        124
    } else {
        child
            .try_wait()
            .ok()
            .flatten()
            .and_then(|s| s.code())
            .unwrap_or(-1)
    };
    Output {
        code,
        stdout,
        stderr: if timed_out {
            format!("Zeitüberschreitung nach {}s\n{}", timeout.as_secs(), stderr)
        } else {
            stderr
        },
    }
}

/// Führt ein Kommando aus und schreibt Ausgabe laufend in eine Logdatei.
/// Rückgabe: Exit-Code (124 bei Timeout). `cancel_key` macht den Lauf über
/// [`cancel_running`] abbrechbar.
pub fn run_logged(
    cmd: &str,
    args: &[&str],
    envs: &[(&str, String)],
    timeout: Duration,
    logfile: &Path,
    cancel_key: Option<&str>,
) -> Result<i32, String> {
    if let Some(dir) = logfile.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Logordner {}: {}", dir.display(), e))?;
    }
    if let Some(key) = cancel_key {
        if let Some(pid) = read_pid(key) {
            if pid_alive(pid) {
                return Err(format!("{}: läuft bereits (PID {})", key, pid));
            }
            let _ = fs::remove_file(pid_file(key));
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logfile)
        .map_err(|e| format!("Logdatei {}: {}", logfile.display(), e))?;
    let _ = writeln!(file, "=== {} start: {} {}", now_iso(), cmd, args.join(" "));

    let mut child = base(cmd, args, envs)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {}", cmd, e))?;
    let pgid = child.id() as i32;
    if let Some(key) = cancel_key {
        if !write_pid(key, pgid) {
            kill_group(pgid);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{}: läuft bereits", key));
        }
        register_running(key, pgid);
    }
    let _running = cancel_key.map(|k| RunningGuard(Some(k.to_string())));

    let mut writers = Vec::new();
    if let Some(out) = child.stdout.take() {
        let f = file.try_clone().map_err(|e| format!("Logdatei: {}", e))?;
        writers.push(thread::spawn(move || copy_stream(out, f)));
    }
    if let Some(err) = child.stderr.take() {
        let f = file.try_clone().map_err(|e| format!("Logdatei: {}", e))?;
        writers.push(thread::spawn(move || copy_stream(err, f)));
    }

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_group(pgid);
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(150));
            }
            Err(_) => break,
        }
    }
    for w in writers {
        let _ = w.join();
    }
    let code = if timed_out {
        124
    } else {
        child
            .try_wait()
            .ok()
            .flatten()
            .and_then(|s| s.code())
            .unwrap_or(-1)
    };
    let _ = writeln!(file, "=== {} ende: Code {}", now_iso(), code);
    Ok(code)
}

fn copy_stream<R: Read>(mut r: R, mut file: std::fs::File) {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let _ = file.write_all(&buf[..n]);
                let _ = file.flush();
            }
        }
    }
}

pub fn now_iso() -> String {
    run("date", &["-Is"], &[], Duration::from_secs(5))
        .stdout
        .trim()
        .to_string()
}

/// Formatiert einen ISO-Zeitstempel für die Anzeige. Ohne Netz, nur lokal.
pub fn human(ts: &str) -> String {
    if ts.is_empty() || ts == "n/a" {
        return "–".into();
    }
    let out = run(
        "date",
        &["-d", ts, "+%d.%m.%Y %H:%M"],
        &[],
        Duration::from_secs(5),
    );
    if out.stdout.trim().is_empty() {
        ts.into()
    } else {
        out.stdout.trim().into()
    }
}

/// Hängt eine Zeile an eine Logdatei an (z. B. Ziel-Trenner bei mehreren
/// Tresoren).
pub fn append_log(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "=== {} {}", now_iso(), text);
    }
}

pub fn tail(path: &Path, n: usize) -> String {
    let content = fs::read_to_string(path).unwrap_or_default();
    content
        .lines()
        .rev()
        .take(n)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn fmt_bytes(b: f64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{:.1} {}", v, units[i])
}

pub fn which(candidates: &[&str]) -> Option<String> {
    for c in candidates {
        let out = run(
            "sh",
            &["-c", &format!("command -v {}", c)],
            &[],
            Duration::from_secs(3),
        );
        let p = out.stdout.trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_stops_running_process_group() {
        let dir = std::env::temp_dir().join(format!("backsync-cancel-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("test.log");
        let thread_log = log.clone();
        let handle = thread::spawn(move || {
            run_logged(
                "sh",
                &["-c", "sleep 30"],
                &[],
                Duration::from_secs(60),
                &thread_log,
                Some("test:cancel"),
            )
        });

        let mut registered = false;
        for _ in 0..200 {
            if is_running("test:cancel") {
                registered = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(registered, "Lauf wurde nicht registriert");

        assert!(cancel_running("test:cancel"));
        let code = handle.join().expect("Thread").expect("Lauf");
        assert_ne!(code, 0, "abgebrochener Lauf darf nicht 0 liefern");
        assert!(!is_running("test:cancel"));
        let _ = fs::remove_dir_all(dir);
    }
}
