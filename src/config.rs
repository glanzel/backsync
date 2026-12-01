use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

fn default_restic_schedule() -> String {
    "12h".into()
}

fn default_restic_delay() -> String {
    "3min".into()
}

fn default_restic_timeout() -> String {
    "12h".into()
}

fn default_sync_schedule() -> String {
    "6h".into()
}

fn default_sync_delay() -> String {
    "2min".into()
}

fn default_sync_timeout() -> String {
    "24h".into()
}

fn default_sync_watch_debounce() -> String {
    "5s".into()
}

fn default_sync_watch_fallback() -> String {
    "cron".into()
}

fn default_true() -> bool {
    true
}

fn default_mode() -> String {
    "sync".into()
}

fn default_scheduler() -> String {
    // Cron ist die gemeinsame, von außen lesbare Zeitplanung. Wer weiter
    // systemd-Timer möchte, stellt das in den Einstellungen um.
    "cron".into()
}

fn default_storage() -> String {
    "local".into()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub state_dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub binary: String,
    pub max_restic_h: u64,
    pub max_sync_h: u64,
    pub watchdog_enabled: bool,
    pub watchdog_schedule: String,
    pub watchdog_startup: String,
    pub disable_legacy: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub alarm_file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub watchdog_unit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub watchdog_timer: String,
    #[serde(default = "default_scheduler")]
    pub scheduler: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            state_dir: String::new(),
            binary: String::new(),
            max_restic_h: 48,
            max_sync_h: 18,
            watchdog_enabled: true,
            watchdog_schedule: "1h".into(),
            watchdog_startup: "10min".into(),
            disable_legacy: true,
            alarm_file: String::new(),
            watchdog_unit: String::new(),
            watchdog_timer: String::new(),
            scheduler: default_scheduler(),
        }
    }
}

/// Ein Tresor ist ein restic-Repository plus der Weg dorthin (lokaler Pfad
/// oder rclone-Remote). Passwörter und rclone-Zugangsdaten liegen bewusst
/// nicht in der TOML, sondern in eigenen Dateien mit Modus 0600.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Vault {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    /// local | rclone | s3 | sftp | webdav | b2
    pub storage: String,
    /// Anzeige-Pfad, z. B. /mnt/backup/restic oder pcloud:backups/restic
    pub location: String,
    /// Was restic als Repository bekommt (nur wenn das Ziel für Backups
    /// verwendet wird). Das Passwort steht immer am Auftrag. Wird aus
    /// `storage`/`location` berechnet und nicht in die TOML geschrieben.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    /// Was rclone als Ziel bekommt, z. B. `pcloud:media`, `vault:pfad`
    /// oder ein lokaler Pfad. Wird aus `repository`/`location` berechnet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sync_target: String,
    /// Nur zur Migration alter Tresore; wird nicht mehr geschrieben.
    #[serde(default, skip_serializing)]
    pub password_file: String,
    /// Name des von uns verwalteten rclone-Remotes (meist "vault").
    /// Wird aus `repository` berechnet und nicht in die TOML geschrieben.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rclone_remote: String,
    /// Eigene rclone.conf dieses Ziels (leer = ~/.config/rclone/rclone.conf).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rclone_config: String,
    // Nicht-geheime Verbindungsdaten, damit der Assistent sie beim Bearbeiten
    // wieder anzeigen kann. Passwörter stehen nur in rclone.conf.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bucket: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    pub created_at: String,
}

impl Default for Vault {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            enabled: true,
            storage: default_storage(),
            location: String::new(),
            repository: String::new(),
            sync_target: String::new(),
            password_file: String::new(),
            rclone_remote: String::new(),
            rclone_config: String::new(),
            path: String::new(),
            bucket: String::new(),
            endpoint: String::new(),
            region: String::new(),
            host: String::new(),
            user: String::new(),
            url: String::new(),
            vendor: String::new(),
            account: String::new(),
            created_at: String::new(),
        }
    }
}

impl Vault {
    pub fn setup_defaults(mut self) -> Self {
        if self.storage.is_empty() {
            self.storage = default_storage();
        }
        self
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct ResticJob {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Wird bei gesetztem `targets` aus Ziel + `target_path` berechnet und
    /// dann nicht in die TOML geschrieben (Altformat ohne `targets` bleibt).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    pub password_file: String,
    pub cache_dir: String,
    pub paths: Vec<String>,
    pub exclude_file: String,
    pub exclude: Vec<String>,
    pub keep_last: Option<u32>,
    pub keep_daily: Option<u32>,
    pub keep_weekly: Option<u32>,
    pub keep_monthly: Option<u32>,
    pub keep_yearly: Option<u32>,
    /// Anzeige/Altformat (z. B. "12h"); für cron ist schedule_cron maßgeblich.
    pub schedule: String,
    /// Cron-Ausdruck (5 Felder). Leer = aus schedule ableiten.
    pub schedule_cron: String,
    pub startup: String,
    pub timeout: String,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    pub one_file_system: bool,
    pub exclude_caches: bool,
    pub unit: String,
    pub timer: String,
    /// Ziele, in die dieser Auftrag schreibt. Leer = Altformat mit
    /// repository/password_file direkt am Job.
    #[serde(rename = "targets", alias = "vaults")]
    pub vaults: Vec<String>,
    /// Unterpfad im Ziel, z. B. "backups/restic".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_path: String,
    /// Laufzeit: eigene rclone.conf des aufgelösten Tresors (nicht in TOML).
    #[serde(skip)]
    pub rclone_config: String,
    /// Laufzeit: aufgelöste Kennung des Tresors (nicht in TOML).
    #[serde(skip)]
    pub vault_id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SyncJob {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub source: String,
    /// Ziel-Kennung aus [[target]]; leer = Altformat mit target direkt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_id: String,
    /// Unterpfad im Ziel, z. B. "media".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_path: String,
    /// Wird bei gesetztem `target_id` aus Ziel + `target_path` berechnet und
    /// dann nicht in die TOML geschrieben (Altformat ohne `target_id` bleibt).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// Laufzeit: rclone-Konfiguration des Ziels (nicht in TOML).
    #[serde(skip)]
    pub rclone_config: String,
    pub mode: String,
    /// Änderungen am Quellordner per inotify abgleichen (Standard: an).
    #[serde(default = "default_true")]
    pub watch: bool,
    /// Ruhezeit, bevor nach einer Änderung synchronisiert wird.
    pub watch_debounce: String,
    /// Verhalten, wenn kein inotify-Watch möglich ist: cron, interval, none.
    pub watch_fallback: String,
    pub schedule: String,
    /// Cron-Ausdruck (5 Felder). Leer = aus schedule ableiten.
    pub schedule_cron: String,
    pub startup: String,
    pub timeout: String,
    pub backup_dir: String,
    pub exclude: Vec<String>,
    pub extra_flags: Vec<String>,
    pub transfers: Option<u32>,
    pub checkers: Option<u32>,
    pub unit: String,
    pub timer: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Config {
    pub settings: Settings,
    /// Ziele werden ausschließlich aus rclone gelesen und nicht in die TOML
    /// geschrieben. Nur lokale Ziele ohne rclone-Remote bleiben als Rückfall
    /// erhalten.
    #[serde(
        rename = "target",
        alias = "vault",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub vaults: Vec<Vault>,
    #[serde(rename = "restic")]
    pub restic_jobs: Vec<ResticJob>,
    #[serde(rename = "sync")]
    pub sync_jobs: Vec<SyncJob>,
}

impl ResticJob {
    pub fn setup_defaults(mut self) -> Self {
        if self.schedule.is_empty() {
            self.schedule = default_restic_schedule();
        }
        if self.startup.is_empty() {
            self.startup = default_restic_delay();
        }
        if self.timeout.is_empty() {
            self.timeout = default_restic_timeout();
        }
        if self.host.is_empty() {
            self.host = hostname();
        }
        self
    }
}

impl SyncJob {
    pub fn setup_defaults(mut self) -> Self {
        if self.mode.is_empty() {
            self.mode = default_mode();
        }
        if self.schedule.is_empty() {
            self.schedule = default_sync_schedule();
        }
        if self.startup.is_empty() {
            self.startup = default_sync_delay();
        }
        if self.timeout.is_empty() {
            self.timeout = default_sync_timeout();
        }
        if self.watch_debounce.is_empty() {
            self.watch_debounce = default_sync_watch_debounce();
        }
        if self.watch_fallback.is_empty() {
            self.watch_fallback = default_sync_watch_fallback();
        }
        self
    }
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

pub fn hostname() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".into())
}

pub fn config_dir() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("backsync");
        }
    }
    home().join(".config/backsync")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn expand(p: &str) -> String {
    if p == "~" {
        return home().to_string_lossy().into_owned();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home().join(rest).to_string_lossy().into_owned();
    }
    p.to_string()
}

pub fn state_dir(cfg: &Config) -> PathBuf {
    if cfg.settings.state_dir.is_empty() {
        home().join(".local/state/backsync")
    } else {
        PathBuf::from(expand(&cfg.settings.state_dir))
    }
}

pub fn log_dir(cfg: &Config) -> PathBuf {
    state_dir(cfg).join("logs")
}

pub fn log_path(cfg: &Config, kind: &str, id: &str) -> PathBuf {
    log_dir(cfg).join(format!("{}-{}.log", kind, unit_id(id)))
}

/// Zusätzliche Logdatei der übernommenen Altinstallation, damit Verlauf und
/// Status direkt nach dem Umstieg nicht leer sind.
pub fn legacy_log(kind: &str) -> Option<PathBuf> {
    let h = home();
    let path = match kind {
        "restic" => h.join(".local/state/restic/backup.log"),
        "sync" => h.join(".local/state/media-sync/sync.log"),
        "watchdog" => h.join(".local/state/watchdog/watchdog.log"),
        _ => return None,
    };
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

pub fn alarm_path(cfg: &Config) -> PathBuf {
    if !cfg.settings.alarm_file.is_empty() {
        return PathBuf::from(expand(&cfg.settings.alarm_file));
    }
    let legacy = home().join(".local/state/status");
    if legacy.is_dir() {
        legacy.join("ALARM.txt")
    } else {
        state_dir(cfg).join("ALARM.txt")
    }
}

pub fn systemd_dir() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("systemd/user");
        }
    }
    home().join(".config/systemd/user")
}

pub fn unit_id(id: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in id.to_lowercase().chars() {
        let ok = c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if ok {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "job".into()
    } else {
        trimmed
    }
}

pub fn restic_unit(job: &ResticJob) -> String {
    if !job.unit.is_empty() {
        job.unit.clone()
    } else {
        format!("backsync-restic-{}.service", unit_id(&job.id))
    }
}

pub fn restic_timer(job: &ResticJob) -> String {
    if !job.timer.is_empty() {
        job.timer.clone()
    } else if !job.unit.is_empty() {
        job.unit.replace(".service", ".timer")
    } else {
        format!("backsync-restic-{}.timer", unit_id(&job.id))
    }
}

pub fn sync_unit(job: &SyncJob) -> String {
    if !job.unit.is_empty() {
        job.unit.clone()
    } else {
        format!("backsync-sync-{}.service", unit_id(&job.id))
    }
}

pub fn sync_timer(job: &SyncJob) -> String {
    if !job.timer.is_empty() {
        job.timer.clone()
    } else if !job.unit.is_empty() {
        job.unit.replace(".service", ".timer")
    } else {
        format!("backsync-sync-{}.timer", unit_id(&job.id))
    }
}

/// Langlaufender Dienst, der den Quellordner per inotify überwacht.
pub fn sync_watch_unit(job: &SyncJob) -> String {
    format!("backsync-sync-{}-watch.service", unit_id(&job.id))
}

pub fn watchdog_unit(cfg: &Config) -> String {
    if cfg.settings.watchdog_unit.is_empty() {
        "backsync-watchdog.service".into()
    } else {
        cfg.settings.watchdog_unit.clone()
    }
}

pub fn watchdog_timer(cfg: &Config) -> String {
    if cfg.settings.watchdog_timer.is_empty() {
        "backsync-watchdog.timer".into()
    } else {
        cfg.settings.watchdog_timer.clone()
    }
}

pub fn load() -> Config {
    let path = config_path();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(cfg) = toml::from_str::<Config>(&text) {
            return prepare(cfg);
        }
        eprintln!("Konfiguration unlesbar, nutze Vorgaben: {}", path.display());
    }
    let cfg = seed();
    let _ = save(&cfg);
    prepare(cfg)
}

/// Ziele kommen ausschließlich aus rclone. Alte lokale Ziele werden vorher
/// einmalig zu rclone-Alias-Remotes, danach werden Jobs gegen die Ziele
/// aufgelöst.
fn prepare(mut cfg: Config) -> Config {
    crate::vault::prepare_targets(&mut cfg);
    normalize(cfg)
}

/// Konfiguration so aufbereiten, wie sie in der TOML landen soll: Ziele und
/// abgeleitete Felder werden entfernt, weil sie beim Laden neu berechnet
/// werden.
fn persisted(mut cfg: Config) -> Config {
    // Ziele gehören zu rclone. Nur lokale Ziele, die noch nicht als Remote
    // existieren, bleiben als Rückfall in der Datei.
    cfg.vaults.retain(|v| {
        v.rclone_remote.is_empty()
            && v.storage == "local"
            && !v.location.trim().is_empty()
    });
    for v in &mut cfg.vaults {
        v.repository.clear();
        v.sync_target.clear();
        v.rclone_remote.clear();
    }
    for j in &mut cfg.restic_jobs {
        if !j.vaults.is_empty() {
            j.repository.clear();
        }
    }
    for j in &mut cfg.sync_jobs {
        if !j.target_id.is_empty() {
            j.target.clear();
        }
    }
    cfg
}

pub fn save(cfg: &Config) -> Result<(), String> {
    let cfg = normalize(cfg.clone());
    validate(&cfg)?;
    let cfg = persisted(cfg);
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Ordner {}: {}", dir.display(), e))?;
    let path = config_path();
    if path.exists() {
        let _ = fs::copy(&path, path.with_extension("toml.bak"));
    }
    let text = toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text).map_err(|e| format!("Schreiben {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("Ersetzen {}: {}", path.display(), e))?;
    Ok(())
}

fn normalize(mut cfg: Config) -> Config {
    cfg.vaults = cfg.vaults.into_iter().map(|v| v.setup_defaults()).collect();
    cfg.restic_jobs = cfg
        .restic_jobs
        .into_iter()
        .map(|j| j.setup_defaults())
        .collect();
    cfg.sync_jobs = cfg
        .sync_jobs
        .into_iter()
        .map(|j| j.setup_defaults())
        .collect();
    for v in &mut cfg.vaults {
        v.id = unit_id(&v.id);
        if v.name.trim().is_empty() {
            v.name = v.id.clone();
        }
        if v.repository.is_empty() && !v.location.is_empty() {
            v.repository = repository_for(&v.storage, &v.location);
        }
        if v.location.is_empty() && !v.repository.is_empty() {
            v.location = location_from_repository(&v.repository);
        }
        if v.sync_target.is_empty() {
            v.sync_target = v
                .repository
                .strip_prefix("rclone:")
                .unwrap_or(&v.location)
                .to_string();
            if v.sync_target.is_empty() {
                v.sync_target = v.location.clone();
            }
        }
        if v.rclone_remote.is_empty() {
            v.rclone_remote = rclone_remote_name(&v.repository);
        }
    }
    for j in &mut cfg.restic_jobs {
        j.id = j.id.trim().to_string();
        if j.name.trim().is_empty() {
            j.name = j.id.clone();
        }
    }
    for j in &mut cfg.sync_jobs {
        j.id = j.id.trim().to_string();
        if j.name.trim().is_empty() {
            j.name = j.id.clone();
        }
    }

    // Altformat (repository/password_file direkt am Job) in einen echten
    // Tresor überführen. So bekommen auch bestehende Installationen sofort
    // die neue Tresor-Ansicht.
    for j in &mut cfg.restic_jobs {
        if !j.vaults.is_empty() {
            continue;
        }
        let repo = j.repository.trim().to_string();
        if repo.is_empty() {
            continue;
        }
        // Nur Repositories, die über ein vorhandenes rclone-Remote laufen,
        // werden zu einem Ziel. Native Repositories (s3:…, sftp:…, lokale
        // Pfade) bleiben am Auftrag und werden weiterhin gespeichert.
        let remote = repo
            .strip_prefix("rclone:")
            .unwrap_or(&repo)
            .split(':')
            .next()
            .unwrap_or("");
        if remote.is_empty()
            || repo.starts_with('/')
            || !cfg.vaults.iter().any(|v| v.id == remote)
        {
            continue;
        }
        let existing = cfg
            .vaults
            .iter()
            .find(|v| {
                v.repository == repo
                    && (v.password_file == j.password_file || v.password_file.is_empty())
            })
            .map(|v| v.id.clone());
        let id = match existing {
            Some(id) => id,
            None => {
                let id = unique_vault_id(&cfg.vaults, &j.id);
                cfg.vaults.push(Vault {
                    id: id.clone(),
                    name: if j.name.trim().is_empty() {
                        j.id.clone()
                    } else {
                        j.name.clone()
                    },
                    description: String::new(),
                    enabled: true,
                    storage: detect_storage(&repo),
                    location: location_from_repository(&repo),
                    repository: repo.clone(),
                    sync_target: String::new(),
                    password_file: String::new(),
                    rclone_remote: rclone_remote_name(&repo),
                    rclone_config: String::new(),
                    path: location_from_repository(&repo),
                    bucket: String::new(),
                    endpoint: String::new(),
                    region: String::new(),
                    host: String::new(),
                    user: String::new(),
                    url: String::new(),
                    vendor: String::new(),
                    account: String::new(),
                    created_at: String::new(),
                });
                id
            }
        };
        j.vaults = vec![id];
    }

    // Passwort aus einem alten Tresor an den Auftrag übernehmen. Neue
    // Ziele speichern grundsätzlich kein restic-Passwort mehr.
    for j in &mut cfg.restic_jobs {
        let Some(tid) = j.vaults.first().cloned() else {
            continue;
        };
        if let Some(t) = cfg.vaults.iter_mut().find(|t| t.id == tid) {
            if j.password_file.is_empty() && !t.password_file.is_empty() {
                j.password_file = t.password_file.clone();
                t.password_file.clear();
            }
            if j.repository.is_empty() {
                j.repository = t.repository.clone();
            }
        }
    }
    // Sync-Ziele aus dem Altformat in die gemeinsame Zielliste übernehmen.
    for j in &mut cfg.sync_jobs {
        if j.target_id.is_empty() && !j.target.trim().is_empty() {
            let target = j.target.trim().to_string();
            let existing = cfg
                .vaults
                .iter()
                .find(|t| t.location == target)
                .map(|t| t.id.clone());
            let id = match existing {
                Some(id) => id,
                None => {
                    let id = unique_vault_id(&cfg.vaults, &j.id);
                    let remote = target.contains(':') && !target.starts_with('/');
                    cfg.vaults.push(Vault {
                        id: id.clone(),
                        name: if j.name.trim().is_empty() {
                            j.id.clone()
                        } else {
                            j.name.clone()
                        },
                        description: String::new(),
                        enabled: true,
                        storage: if remote {
                            "rclone".into()
                        } else {
                            "local".into()
                        },
                        location: target.clone(),
                        repository: if remote {
                            format!("rclone:{}", target)
                        } else {
                            target.clone()
                        },
                        sync_target: target.clone(),
                        password_file: String::new(),
                        rclone_remote: if remote {
                            target.split(':').next().unwrap_or("").to_string()
                        } else {
                            String::new()
                        },
                        rclone_config: String::new(),
                        path: target.clone(),
                        bucket: String::new(),
                        endpoint: String::new(),
                        region: String::new(),
                        host: String::new(),
                        user: String::new(),
                        url: String::new(),
                        vendor: String::new(),
                        account: String::new(),
                        created_at: String::new(),
                    });
                    id
                }
            };
            j.target_id = id;
        }
        if !j.target_id.is_empty() {
            if let Some((target, conf)) = cfg.vaults.iter().find(|t| t.id == j.target_id).map(|t| {
                (
                    target_sync_location(t, &j.target_path),
                    t.rclone_config.clone(),
                )
            }) {
                j.target = target;
                j.rclone_config = conf;
            }
        }
    }

    migrate_target_ids(&mut cfg);

    // Ziele, die eben erst aus einem Sync-Job entstanden sind, nachziehen.
    for v in &mut cfg.vaults {
        if v.sync_target.is_empty() {
            v.sync_target = v
                .repository
                .strip_prefix("rclone:")
                .unwrap_or(&v.location)
                .to_string();
        }
    }
    let repos: HashMap<String, String> = cfg
        .vaults
        .iter()
        .map(|t| (t.id.clone(), t.repository.clone()))
        .collect();
    for j in &mut cfg.restic_jobs {
        if let Some(tid) = j.vaults.first() {
            if let Some(base) = repos.get(tid) {
                if !base.is_empty() {
                    j.repository = join_target(base, &j.target_path);
                }
            }
        }
    }

    if cfg.settings.watchdog_schedule.is_empty() {
        cfg.settings.watchdog_schedule = "1h".into();
    }
    if cfg.settings.watchdog_startup.is_empty() {
        cfg.settings.watchdog_startup = "10min".into();
    }
    if cfg.settings.scheduler.is_empty() {
        cfg.settings.scheduler = default_scheduler();
    }
    cfg
}

fn validate(cfg: &Config) -> Result<(), String> {
    let mut ids = HashSet::new();
    for v in &cfg.vaults {
        if v.id.is_empty() {
            return Err("Tresor ohne Kennung".into());
        }
        if !ids.insert(format!("vault:{}", v.id)) {
            return Err(format!("Doppelte Tresor-Kennung: {}", v.id));
        }
        if v.enabled && v.location.trim().is_empty() && v.repository.trim().is_empty() {
            return Err(format!("Ziel {}: Speicherort fehlt", v.name));
        }
    }
    for j in &cfg.restic_jobs {
        if j.id.is_empty() {
            return Err("Restic-Job ohne Kennung".into());
        }
        if !ids.insert(format!("restic:{}", unit_id(&j.id))) {
            return Err(format!("Doppelte Kennung: {}", j.id));
        }
        if j.enabled {
            if j.vaults.is_empty() {
                if j.repository.trim().is_empty() {
                    return Err(format!("{}: Repository fehlt", j.name));
                }
            } else {
                for id in &j.vaults {
                    if find_vault(cfg, id).is_none() {
                        return Err(format!("{}: Ziel {} nicht gefunden", j.name, id));
                    }
                }
            }
            if j.password_file.trim().is_empty() {
                return Err(format!("{}: restic-Passwortdatei fehlt", j.name));
            }
            if j.paths.iter().all(|p| p.trim().is_empty()) {
                return Err(format!("{}: keine Quellordner", j.name));
            }
        }
    }
    for j in &cfg.sync_jobs {
        if j.id.is_empty() {
            return Err("Sync-Job ohne Kennung".into());
        }
        if !ids.insert(format!("sync:{}", unit_id(&j.id))) {
            return Err(format!("Doppelte Kennung: {}", j.id));
        }
        if j.enabled {
            if j.source.trim().is_empty() {
                return Err(format!("{}: Quelle fehlt", j.name));
            }
            if !j.target_id.is_empty() && find_vault(cfg, &j.target_id).is_none() {
                return Err(format!("{}: Ziel {} nicht gefunden", j.name, j.target_id));
            }
            if j.target_id.is_empty() && j.target.trim().is_empty() {
                return Err(format!("{}: Ziel fehlt", j.name));
            }
            if j.mode != "sync" && j.mode != "copy" {
                return Err(format!("{}: Modus muss sync oder copy sein", j.name));
            }
            if !matches!(j.watch_fallback.as_str(), "cron" | "interval" | "none") {
                return Err(format!(
                    "{}: Wächter-Fallback muss cron, interval oder none sein",
                    j.name
                ));
            }
        }
    }
    Ok(())
}

fn seed() -> Config {
    let mut cfg = Config::default();
    let h = home();
    let sys = systemd_dir();

    // Bestehende Installation übernehmen: gleiche Unit-Namen behalten, damit
    // der Tray und andere Helfer unverändert weiterfunktionieren.
    let legacy_restic = sys.join("restic-backup.service").exists();
    let legacy_sync = sys.join("media-sync.service").exists();
    let legacy_watchdog = sys.join("backup-watchdog.service").exists();

    let legacy_alarm = h.join(".local/state/status");
    if legacy_alarm.is_dir() {
        cfg.settings.alarm_file = legacy_alarm
            .join("ALARM.txt")
            .to_string_lossy()
            .into_owned();
    }
    if legacy_watchdog {
        cfg.settings.watchdog_unit = "backup-watchdog.service".into();
        cfg.settings.watchdog_timer = "backup-watchdog.timer".into();
    }

    let restic_conf = h.join(".config/restic");
    let sources = restic_conf.join("sources.txt");
    let mut paths = Vec::new();
    if let Ok(text) = fs::read_to_string(&sources) {
        for line in text.lines() {
            let l = line.trim();
            if !l.is_empty() && !l.starts_with('#') {
                paths.push(l.to_string());
            }
        }
    }
    if paths.is_empty() && h.join("dok").is_dir() {
        paths.push(h.join("dok").to_string_lossy().into_owned());
    }

    let pass = restic_conf.join("pcloud-repo.pass");
    if pass.exists() && !paths.is_empty() {
        let exclude = restic_conf.join("exclude.txt");
        cfg.restic_jobs.push(
            ResticJob {
                id: "dokumente".into(),
                name: "Dokumente & Code".into(),
                enabled: true,
                repository: "rclone:pcloud:backups/restic".into(),
                password_file: pass.to_string_lossy().into_owned(),
                cache_dir: h.join(".cache/restic").to_string_lossy().into_owned(),
                paths,
                exclude_file: if exclude.exists() {
                    exclude.to_string_lossy().into_owned()
                } else {
                    String::new()
                },
                keep_daily: Some(7),
                keep_weekly: Some(4),
                keep_monthly: Some(12),
                keep_yearly: Some(2),
                tags: vec!["scheduled".into()],
                one_file_system: true,
                exclude_caches: true,
                unit: if legacy_restic {
                    "restic-backup.service".into()
                } else {
                    String::new()
                },
                timer: if legacy_restic {
                    "restic-backup.timer".into()
                } else {
                    String::new()
                },
                ..Default::default()
            }
            .setup_defaults(),
        );
    }

    let media = h.join("media");
    if media.is_dir() {
        cfg.sync_jobs.push(
            SyncJob {
                id: "medien".into(),
                name: "Musik & Medien".into(),
                enabled: true,
                source: media.to_string_lossy().into_owned(),
                target: "pcloud:media".into(),
                watch: true,
                backup_dir: ".deleted/{timestamp}".into(),
                exclude: vec![".deleted/**".into()],
                transfers: Some(4),
                checkers: Some(8),
                unit: if legacy_sync {
                    "media-sync.service".into()
                } else {
                    String::new()
                },
                timer: if legacy_sync {
                    "media-sync.timer".into()
                } else {
                    String::new()
                },
                ..Default::default()
            }
            .setup_defaults(),
        );
    }

    cfg
}

pub fn add_path(job_id: &str, paths: &[String]) -> Result<Config, String> {
    let mut cfg = load();
    let job = cfg
        .restic_jobs
        .iter_mut()
        .find(|j| j.id == job_id)
        .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
    for p in paths {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if !job.paths.iter().any(|x| x == p) {
            job.paths.push(p.to_string());
        }
    }
    save(&cfg)?;
    Ok(cfg)
}

pub fn remove_path(job_id: &str, path: &str) -> Result<Config, String> {
    let mut cfg = load();
    let job = cfg
        .restic_jobs
        .iter_mut()
        .find(|j| j.id == job_id)
        .ok_or_else(|| format!("Restic-Job {} nicht gefunden", job_id))?;
    job.paths.retain(|p| p != path);
    save(&cfg)?;
    Ok(cfg)
}

pub fn find_restic<'a>(cfg: &'a Config, id: &str) -> Option<&'a ResticJob> {
    cfg.restic_jobs.iter().find(|j| j.id == id)
}

pub fn find_sync<'a>(cfg: &'a Config, id: &str) -> Option<&'a SyncJob> {
    cfg.sync_jobs.iter().find(|j| j.id == id)
}

pub fn find_vault<'a>(cfg: &'a Config, id: &str) -> Option<&'a Vault> {
    cfg.vaults.iter().find(|v| v.id == id)
}

pub fn detect_storage(repository: &str) -> String {
    let r = repository.trim();
    if r.starts_with("rclone:") {
        let inner = r.trim_start_matches("rclone:");
        let remote = inner.split(':').next().unwrap_or("");
        return if remote == "vault" && !inner.contains(':') {
            "local".into()
        } else {
            "rclone".into()
        };
    }
    if r.starts_with("s3:") {
        return "s3".into();
    }
    if r.starts_with("sftp:") {
        return "sftp".into();
    }
    if r.starts_with("b2:") {
        return "b2".into();
    }
    if r.starts_with("http://") || r.starts_with("https://") || r.starts_with("webdav:") {
        return "webdav".into();
    }
    "local".into()
}

pub fn location_from_repository(repository: &str) -> String {
    repository
        .trim()
        .strip_prefix("rclone:")
        .unwrap_or(repository.trim())
        .to_string()
}

pub fn rclone_remote_name(repository: &str) -> String {
    let r = repository.trim().trim_start_matches("rclone:");
    let name = r.split(':').next().unwrap_or("");
    if r.contains(':') {
        name.to_string()
    } else {
        String::new()
    }
}

pub fn repository_for(storage: &str, location: &str) -> String {
    let loc = location.trim();
    if loc.is_empty() {
        return String::new();
    }
    if storage == "local" {
        return loc.to_string();
    }
    if loc.starts_with("rclone:") {
        return loc.to_string();
    }
    if storage == "rclone" {
        return format!("rclone:{}", loc);
    }
    if loc.contains(':') && !loc.starts_with('/') {
        return format!("rclone:{}", loc);
    }
    format!("rclone:vault:{}", loc.trim_start_matches('/'))
}

/// Alte Ziele (ein Ziel = kompletter Repository-Pfad) auf das neue Modell
/// bringen: Ziel = rclone-Remote bzw. lokaler Ordner, Unterpfad = Auftrag.
fn migrate_target_ids(cfg: &mut Config) {
    let old = cfg.vaults.clone();
    let mut targets: Vec<Vault> = Vec::new();
    let mut map: HashMap<String, (String, String)> = HashMap::new();
    for t in &old {
        let remote = if !t.rclone_remote.is_empty() {
            t.rclone_remote.clone()
        } else if t.location.contains(':') && !t.location.starts_with('/') {
            t.location.split(':').next().unwrap_or("").to_string()
        } else {
            String::new()
        };
        // Ziele mit eigener rclone.conf (Altbestand) bleiben unverändert.
        if remote.is_empty() || !t.rclone_config.is_empty() {
            targets.push(t.clone());
            map.insert(t.id.clone(), (t.id.clone(), String::new()));
            continue;
        }
        let prefix = format!("{}:", remote);
        let sub = if let Some(rest) = t.location.strip_prefix(&prefix) {
            rest.trim_start_matches('/').to_string()
        } else {
            t.path.trim_start_matches('/').to_string()
        };
        map.insert(t.id.clone(), (remote.clone(), sub));
        if targets.iter().any(|x| x.id == remote) {
            continue;
        }
        targets.push(Vault {
            id: remote.clone(),
            name: remote.clone(),
            description: t.description.clone(),
            enabled: true,
            storage: t.storage.clone(),
            location: prefix.clone(),
            repository: format!("rclone:{}", prefix),
            sync_target: prefix.clone(),
            password_file: String::new(),
            rclone_remote: remote.clone(),
            rclone_config: String::new(),
            path: String::new(),
            bucket: String::new(),
            endpoint: String::new(),
            region: String::new(),
            host: String::new(),
            user: String::new(),
            url: String::new(),
            vendor: String::new(),
            account: String::new(),
            created_at: t.created_at.clone(),
        });
    }
    cfg.vaults = targets;
    for j in &mut cfg.restic_jobs {
        let mut ids = Vec::new();
        let mut sub = String::new();
        for old_id in &j.vaults {
            if let Some((id, path)) = map.get(old_id) {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
                if sub.is_empty() {
                    sub = path.clone();
                }
            }
        }
        if !ids.is_empty() {
            j.vaults = ids;
            if j.target_path.is_empty() {
                j.target_path = sub;
            }
        }
    }
    for j in &mut cfg.sync_jobs {
        if let Some((id, path)) = map.get(&j.target_id).cloned() {
            j.target_id = id;
            if j.target_path.is_empty() {
                j.target_path = path;
            }
        }
    }
}

fn unique_vault_id(vaults: &[Vault], base: &str) -> String {
    let base = {
        let id = unit_id(base);
        if id.is_empty() {
            "tresor".to_string()
        } else {
            id
        }
    };
    let mut id = base.clone();
    let mut n = 2;
    while vaults.iter().any(|v| v.id == id) {
        id = format!("{}-{}", base, n);
        n += 1;
    }
    id
}

/// Löst einen Job gegen seine Tresore auf. Bei mehreren Tresoren wird der
/// Auftrag mehrfach ausgeführt, jeweils mit Repository und Passwort des
/// jeweiligen Tresors.
pub fn resolved_restic_jobs(cfg: &Config, job: &ResticJob) -> Vec<ResticJob> {
    if job.vaults.is_empty() {
        let mut j = job.clone();
        j.vault_id = String::new();
        j.rclone_config = String::new();
        return vec![j];
    }
    job.vaults
        .iter()
        .map(|id| resolved_restic_job(cfg, job, Some(id)))
        .collect()
}

pub fn resolved_restic_job(cfg: &Config, job: &ResticJob, vault_id: Option<&str>) -> ResticJob {
    let id = vault_id
        .map(|s| s.to_string())
        .or_else(|| job.vaults.first().cloned())
        .unwrap_or_default();
    let mut j = job.clone();
    j.vault_id = id.clone();
    if let Some(v) = find_vault(cfg, &id) {
        if !v.repository.is_empty() {
            j.repository = join_target(&v.repository, &j.target_path);
        }
        j.rclone_config = v.rclone_config.clone();
    }
    j
}

pub fn join_target(base: &str, sub: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let sub = sub.trim().trim_start_matches('/');
    if sub.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return sub.to_string();
    }
    if base.ends_with(':') {
        format!("{}{}", base, sub)
    } else {
        format!("{}/{}", base, sub)
    }
}

pub fn target_sync_location(target: &Vault, sub: &str) -> String {
    join_target(&target.sync_target, sub)
}

pub fn vault_names(cfg: &Config, job: &ResticJob) -> Vec<String> {
    if job.vaults.is_empty() {
        return vec![job.repository.clone()];
    }
    job.vaults
        .iter()
        .map(|id| {
            find_vault(cfg, id)
                .map(|v| v.name.clone())
                .unwrap_or_else(|| id.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_omits_targets_and_derived_fields() {
        let mut cfg = Config::default();
        cfg.vaults.push(Vault {
            id: "pcloud".into(),
            name: "pCloud".into(),
            enabled: true,
            storage: "pcloud".into(),
            location: "pcloud:".into(),
            ..Default::default()
        });
        cfg.restic_jobs.push(ResticJob {
            id: "documents".into(),
            vaults: vec!["pcloud".into()],
            target_path: "backups/restic".into(),
            enabled: false,
            ..Default::default()
        });
        cfg.sync_jobs.push(SyncJob {
            id: "media".into(),
            target_id: "pcloud".into(),
            target_path: "media".into(),
            enabled: false,
            ..Default::default()
        });

        let text = toml::to_string_pretty(&persisted(normalize(cfg))).unwrap();
        assert!(!text.contains("[[target]]"), "{}", text);
        assert!(!text.contains("repository"), "{}", text);
        assert!(!text.contains("sync_target"), "{}", text);
        assert!(!text.contains("rclone_remote"), "{}", text);
        assert!(!text.contains("location"), "{}", text);
    }

    #[test]
    fn toml_keeps_unmigrated_local_target() {
        let mut cfg = Config::default();
        cfg.vaults.push(Vault {
            id: "lokal".into(),
            name: "lokal".into(),
            enabled: true,
            storage: "local".into(),
            location: "/mnt/backup".into(),
            ..Default::default()
        });

        let text = toml::to_string_pretty(&persisted(normalize(cfg))).unwrap();
        assert!(text.contains("[[target]]"), "{}", text);
        assert!(text.contains("location = \"/mnt/backup\""), "{}", text);
    }

    #[test]
    fn native_repository_stays_on_job() {
        let cfg: Config = toml::from_str(
            r#"
[[restic]]
id = "archive"
repository = "s3:bucket/restic"
password_file = "/tmp/pass"
paths = ["/tmp/data"]
"#,
        )
        .unwrap();

        let cfg = normalize(cfg);
        assert!(cfg.vaults.is_empty());
        assert!(cfg.restic_jobs[0].vaults.is_empty());
        assert_eq!(cfg.restic_jobs[0].repository, "s3:bucket/restic");
    }

    #[test]
    fn sync_watch_is_enabled_by_default() {
        let cfg: Config = toml::from_str(
            r#"
[[sync]]
id = "media"
source = "/tmp/source"
target = "/tmp/target"
"#,
        )
        .unwrap();

        let cfg = normalize(cfg);
        let job = &cfg.sync_jobs[0];
        assert!(job.watch);
        assert_eq!(job.watch_debounce, "5s");
        assert_eq!(job.watch_fallback, "cron");
    }

    #[test]
    fn load_recomputes_derived_target_fields() {
        let cfg: Config = toml::from_str(
            r#"
[[target]]
id = "pcloud"
name = "pCloud"
enabled = true
storage = "pcloud"
location = "pcloud:"

[[restic]]
id = "documents"
targets = ["pcloud"]
target_path = "backups/restic"

[[sync]]
id = "media"
target_id = "pcloud"
target_path = "media"
"#,
        )
        .unwrap();

        let cfg = normalize(cfg);
        let v = &cfg.vaults[0];
        assert_eq!(v.repository, "rclone:pcloud:");
        assert_eq!(v.sync_target, "pcloud:");
        assert_eq!(v.rclone_remote, "pcloud");
        assert_eq!(cfg.restic_jobs[0].repository, "rclone:pcloud:backups/restic");
        assert_eq!(cfg.sync_jobs[0].target, "pcloud:media");
    }
}
