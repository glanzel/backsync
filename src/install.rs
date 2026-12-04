use crate::config::{self, Config};
use crate::exec;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");

fn config_home() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| config::home().join(".config"))
}

fn data_home() -> PathBuf {
    std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| config::home().join(".local/share"))
}

/// Ort, an dem das Programm nach der Installation liegt.
pub fn installed_bin() -> PathBuf {
    config::home().join(".local/bin/backsync")
}

pub fn desktop_file() -> PathBuf {
    data_home().join("applications/backsync.desktop")
}

pub fn autostart_file() -> PathBuf {
    config_home().join("autostart/backsync.desktop")
}

fn icon_files() -> Vec<PathBuf> {
    vec![
        data_home().join("icons/hicolor/128x128/apps/backsync.png"),
        data_home().join("pixmaps/backsync.png"),
    ]
}

fn write_file(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(())
}

/// Pfad für das `Exec=`-Feld nach der Desktop-Entry-Spezifikation quoten.
fn exec_quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    format!("\"{}\"", escaped)
}

fn desktop_entry(exe: &Path, autostart: bool) -> String {
    let mut s = String::new();
    s.push_str("[Desktop Entry]\n");
    s.push_str("Type=Application\n");
    s.push_str("Version=1.0\n");
    s.push_str("Name=Backsync\n");
    s.push_str("GenericName=Backup-Verwaltung\n");
    s.push_str("Comment=Backup- und Sync-Verwaltung für restic und rclone\n");
    if autostart {
        s.push_str(&format!("Exec={} --tray\n", exec_quote(exe)));
    } else {
        s.push_str(&format!("Exec={}\n", exec_quote(exe)));
    }
    s.push_str("Icon=backsync\n");
    s.push_str("Terminal=false\n");
    s.push_str("Categories=Utility;System;FileTools;\n");
    s.push_str("Keywords=backup;restic;rclone;sync;sicherung;\n");
    s.push_str("StartupNotify=true\n");
    if autostart {
        s.push_str("X-GNOME-Autostart-enabled=true\n");
        s.push_str("X-GNOME-Autostart-Delay=5\n");
    }
    s
}

fn copy_self(dest: &Path) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| format!("eigenes Programm: {}", e))?;
    let same = fs::canonicalize(&exe)
        .ok()
        .zip(fs::canonicalize(dest).ok())
        .map(|(a, b)| a == b)
        .unwrap_or(false);
    if exe == dest || same {
        return Ok(false);
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    let tmp = dest.with_extension("new");
    fs::copy(&exe, &tmp).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("{}: {}", tmp.display(), e))?;
    fs::rename(&tmp, dest).map_err(|e| format!("{}: {}", dest.display(), e))?;
    Ok(true)
}

fn has_graphical_session() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
}

/// Richtet die Benutzerinstallation ein: Programm nach `~/.local/bin`,
/// Menü- und Autostart-Eintrag, Symbol sowie die systemd-Units. Gibt die
/// erledigten Schritte für die Ausgabe zurück.
pub fn install(_cfg: &Config, autostart: bool, start: bool) -> Result<Vec<String>, String> {
    let dest = installed_bin();
    let mut done = Vec::new();

    if copy_self(&dest)? {
        done.push(format!("Programm: {}", dest.display()));
    } else {
        done.push(format!("Programm bereits installiert: {}", dest.display()));
    }

    for path in icon_files() {
        write_file(&path, ICON_PNG)?;
        done.push(format!("Symbol: {}", path.display()));
    }

    let desktop = desktop_entry(&dest, false);
    write_file(&desktop_file(), desktop.as_bytes())?;
    done.push(format!("Menüeintrag: {}", desktop_file().display()));

    if autostart {
        let entry = desktop_entry(&dest, true);
        write_file(&autostart_file(), entry.as_bytes())?;
        done.push(format!("Autostart: {}", autostart_file().display()));
    } else if autostart_file().exists() {
        let _ = fs::remove_file(autostart_file());
        done.push("Autostart entfernt".into());
    }

    // Units über das installierte Programm schreiben, damit ExecStart auf
    // ~/.local/bin/backsync zeigt und nicht auf den Build-Ordner.
    let out = exec::run(
        &dest.to_string_lossy(),
        &["apply"],
        &[],
        Duration::from_secs(180),
    );
    if !out.ok() {
        return Err(format!(
            "systemd-Units konnten nicht aktiviert werden: {}",
            out.stderr.trim()
        ));
    }
    let mut wrote_units = false;
    for line in out.stdout.lines() {
        if let Some(rest) = line.strip_prefix("geschrieben: ") {
            if !rest.trim().is_empty() {
                done.push(format!("Units: {}", rest));
                wrote_units = true;
            }
        }
    }
    if !wrote_units {
        done.push("systemd-Units aktualisiert".into());
    }

    if start && has_graphical_session() {
        let _ = Command::new(&dest)
            .arg("--tray")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        done.push("Tray gestartet".into());
    }

    Ok(done)
}

/// Entfernt Autostart, Menüeintrag, Symbol und die erzeugten systemd-Units.
/// Programm und Konfiguration bleiben erhalten.
pub fn uninstall(cfg: &Config) -> Result<Vec<String>, String> {
    let mut done = Vec::new();

    for path in [autostart_file(), desktop_file()] {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
            done.push(format!("entfernt: {}", path.display()));
        }
    }
    for path in icon_files() {
        if path.exists() {
            let _ = fs::remove_file(&path);
            done.push(format!("entfernt: {}", path.display()));
        }
    }

    crate::units::uninstall(cfg)?;
    done.push("systemd-Units entfernt".into());
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_path_is_quoted() {
        assert_eq!(
            exec_quote(Path::new("/home/glanzel/.local/bin/backsync")),
            "\"/home/glanzel/.local/bin/backsync\""
        );
        assert_eq!(
            exec_quote(Path::new("/tmp/mit leer/100%/backsync")),
            "\"/tmp/mit leer/100%%/backsync\""
        );
    }

    #[test]
    fn desktop_entry_contains_autostart_keys() {
        let normal = desktop_entry(Path::new("/opt/backsync"), false);
        assert!(normal.contains("Name=Backsync"));
        assert!(normal.contains("Exec=\"/opt/backsync\""));
        assert!(!normal.contains("X-GNOME-Autostart-enabled"));

        let auto = desktop_entry(Path::new("/opt/backsync"), true);
        assert!(auto.contains("X-GNOME-Autostart-enabled=true"));
        assert!(auto.contains("Exec=\"/opt/backsync\" --tray"));
    }
}
