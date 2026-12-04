//! Dateisystem-Ereignisse für die Oberfläche: Konfiguration und Lauflogs
//! werden per inotify beobachtet, statt sie in festen Abständen abzufragen.
//! Die Ereignisse werden gebündelt, damit ein laufender Job nicht für jede
//! Logzeile einen Statusabruf auslöst.

use crate::config;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use tauri::Emitter;

pub const CONFIG_EVENT: &str = "backsync-config-changed";
pub const STATUS_EVENT: &str = "backsync-status-changed";

/// Ruhefenster, in dem weitere Dateiereignisse eingesammelt werden. Es werden
/// nur seltene Ereignisse beobachtet (PID-Dateien, Konfiguration, Alarm).
const DEBOUNCE: Duration = Duration::from_millis(300);

pub fn start(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        if let Err(err) = run(app) {
            eprintln!("Dateiüberwachung beendet: {}", err);
        }
    });
}

fn run(app: tauri::AppHandle) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let mut watcher = RecommendedWatcher::new(
        move |result: notify::Result<notify::Event>| {
            if let Ok(event) = result {
                let _ = tx.send(event);
            }
        },
        notify::Config::default(),
    )
    .map_err(|e| format!("inotify: {}", e))?;

    let config_path = config::config_path();
    watch_parent(&mut watcher, &config_path);

    // Ziele werden aus der rclone-Konfiguration abgeleitet. Änderungen dort
    // müssen deshalb ebenfalls eine Aktualisierung auslösen.
    let rclone_dir = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(v).join("rclone"))
        .unwrap_or_else(|| config::home().join(".config/rclone"));
    if rclone_dir.is_dir() {
        let _ = watcher.watch(&rclone_dir, RecursiveMode::NonRecursive);
    }

    let mut state_dir = config::state_dir(&config::load());
    let _ = fs::create_dir_all(&state_dir);
    // Nur die direkt im Zustandsordner liegenden Dateien (z. B. ALARM.txt).
    let _ = watcher.watch(&state_dir, RecursiveMode::NonRecursive);

    // Läufe werden über ihre PID-Dateien erkannt: Anlegen = Start,
    // Entfernen = Ende. Die Logdateien selbst werden bewusst nicht
    // beobachtet, weil sie während eines Laufs fortlaufend geschrieben
    // werden und sonst Ereignisstürme erzeugen.
    let mut runs_dir = state_dir.join("runs");
    let _ = fs::create_dir_all(&runs_dir);
    let _ = watcher.watch(&runs_dir, RecursiveMode::NonRecursive);

    let mut pending_config = false;
    let mut pending_status = false;

    loop {
        let first = match rx.recv() {
            Ok(event) => event,
            Err(_) => break,
        };
        classify(
            &first,
            &config_path,
            &rclone_dir,
            &state_dir,
            &runs_dir,
            &mut pending_config,
            &mut pending_status,
        );

        // Ereignisse kommen normalerweise einzeln; ein kurzes Ruhefenster
        // fasst z. B. Schreib- und Rename-Ereignisse einer Speicherung
        // zusammen.
        let deadline = Instant::now() + DEBOUNCE;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match rx.recv_timeout(deadline - now) {
                Ok(event) => classify(
                    &event,
                    &config_path,
                    &rclone_dir,
                    &state_dir,
                    &runs_dir,
                    &mut pending_config,
                    &mut pending_status,
                ),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        if pending_config {
            pending_config = false;
            let _ = app.emit(CONFIG_EVENT, ());

            // Der Zustandsordner kann in der Konfiguration umgestellt worden
            // sein. Dann den neuen Ordner zusätzlich beobachten.
            let next_state = config::state_dir(&config::load());
            if next_state != state_dir {
                let next_runs = next_state.join("runs");
                let _ = fs::create_dir_all(&next_state);
                let _ = fs::create_dir_all(&next_runs);
                let _ = watcher.watch(&next_state, RecursiveMode::NonRecursive);
                let _ = watcher.watch(&next_runs, RecursiveMode::NonRecursive);
                state_dir = next_state;
                runs_dir = next_runs;
            }
        }
        if pending_status {
            pending_status = false;
            let _ = app.emit(STATUS_EVENT, ());
        }
    }
    Ok(())
}

fn watch_parent(watcher: &mut RecommendedWatcher, path: &Path) {
    if let Some(parent) = path.parent() {
        // config.toml wird beim Speichern per rename ersetzt; deshalb den
        // Ordner und nicht die Datei selbst beobachten.
        let _ = watcher.watch(parent, RecursiveMode::NonRecursive);
    }
}

fn classify(
    event: &notify::Event,
    config_path: &Path,
    rclone_dir: &Path,
    state_dir: &Path,
    runs_dir: &Path,
    pending_config: &mut bool,
    pending_status: &mut bool,
) {
    for path in &event.paths {
        // Beim Speichern schreibt Backsync erst eine .tmp-Datei und ersetzt
        // dann config.toml. Deshalb zählt jede Änderung im Konfigurations-
        // ordner, nicht nur die Zieldatei selbst.
        if path.parent() == config_path.parent() || path.parent() == Some(rclone_dir) {
            *pending_config = true;
            *pending_status = true;
            continue;
        }
        // Nur direkte Dateien im Zustandsordner (Alarm) und PID-Dateien in
        // runs/ sind relevant. Logdateien in logs/ werden nicht beobachtet.
        if path.parent() == Some(state_dir) || path.parent() == Some(runs_dir) {
            *pending_status = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(path: &str) -> notify::Event {
        notify::Event::new(notify::EventKind::Any).add_path(PathBuf::from(path))
    }

    #[test]
    fn config_and_rclone_changes_reload_config_and_status() {
        let config = Path::new("/home/u/.config/backsync/config.toml");
        let rclone = Path::new("/home/u/.config/rclone");
        let state = Path::new("/home/u/.local/state/backsync");
        let runs = Path::new("/home/u/.local/state/backsync/runs");

        for path in [
            "/home/u/.config/backsync/config.toml.tmp",
            "/home/u/.config/rclone/rclone.conf",
        ] {
            let mut cfg = false;
            let mut status = false;
            classify(
                &event(path),
                config,
                rclone,
                state,
                runs,
                &mut cfg,
                &mut status,
            );
            assert!(cfg, "{} muss als Konfigurationsänderung gelten", path);
            assert!(status, "{} muss den Status aktualisieren", path);
        }
    }

    #[test]
    fn pid_and_alarm_changes_refresh_status() {
        let config = Path::new("/home/u/.config/backsync/config.toml");
        let rclone = Path::new("/home/u/.config/rclone");
        let state = Path::new("/home/u/.local/state/backsync");
        let runs = Path::new("/home/u/.local/state/backsync/runs");

        for path in [
            "/home/u/.local/state/backsync/runs/sync-media.pid",
            "/home/u/.local/state/backsync/ALARM.txt",
        ] {
            let mut cfg = false;
            let mut status = false;
            classify(
                &event(path),
                config,
                rclone,
                state,
                runs,
                &mut cfg,
                &mut status,
            );
            assert!(!cfg, "{} ist keine Konfigurationsänderung", path);
            assert!(status, "{} muss den Status aktualisieren", path);
        }
    }

    #[test]
    fn continuously_written_logs_do_not_trigger_events() {
        let config = Path::new("/home/u/.config/backsync/config.toml");
        let rclone = Path::new("/home/u/.config/rclone");
        let state = Path::new("/home/u/.local/state/backsync");
        let runs = Path::new("/home/u/.local/state/backsync/runs");
        let mut cfg = false;
        let mut status = false;

        classify(
            &event("/home/u/.local/state/backsync/logs/sync-media.log"),
            config,
            rclone,
            state,
            runs,
            &mut cfg,
            &mut status,
        );

        assert!(!cfg);
        assert!(!status);
    }
}
