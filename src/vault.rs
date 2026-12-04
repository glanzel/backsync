//! Ziele (Speicherorte) anlegen, bearbeiten und aus restic/rclone/cron
//! einlesen. Ein Ziel ist nur ein Speicherort – für Backups und Syncs.
//! Das restic-Passwort gehört zum Backup-Auftrag, nicht zum Ziel.
//! rclone-Zugangsdaten liegen in rclone.conf, nicht in der TOML.

use crate::config::{self, Config, ResticJob, Vault};
use crate::exec;
use crate::runner;
use crate::schedule;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct VaultInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub storage: String,
    /// Für freie rclone-Typen (z. B. drive, onedrive, dropbox).
    pub rclone_type: String,
    pub enabled: bool,
    /// Lokaler Pfad oder Ziel innerhalb eines Remotes.
    pub path: String,
    /// Bestehendes rclone-Remote, z. B. "pcloud:".
    pub remote: String,
    pub bucket: String,
    pub endpoint: String,
    pub region: String,
    pub provider: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub host: String,
    pub port: String,
    pub user: String,
    /// Passwort des Speichers (SFTP/WebDAV) – gehört zu rclone.
    pub storage_password: String,
    pub key_file: String,
    pub url: String,
    pub vendor: String,
    pub account: String,
    /// OAuth-Token (z. B. pCloud).
    pub token: String,
    /// Rohoptionen aus rclone.conf: Schlüssel → Wert. Leere Werte bedeuten
    /// „unverändert lassen“, damit verdeckte Passwörter nicht überschrieben
    /// werden.
    pub options: BTreeMap<String, String>,
    /// Optionen, die beim Bearbeiten aus rclone entfernt werden sollen.
    pub unset: Vec<String>,
}

/// Eine Option aus der rclone-Konfiguration. `secret` markiert Passwörter,
/// Tokens und Schlüssel; der Wert ist entschlüsselt, damit er in der
/// Oberfläche gelesen und bearbeitet werden kann.
#[derive(Serialize, Clone, Default, Debug)]
pub struct RcloneOption {
    pub key: String,
    pub value: String,
    pub secret: bool,
    pub has_value: bool,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct RcloneRemoteConfig {
    pub name: String,
    pub kind: String,
    pub options: Vec<RcloneOption>,
}

#[derive(Serialize, Default, Clone)]
pub struct ScanVault {
    pub name: String,
    pub storage: String,
    pub location: String,
    pub repository: String,
    pub detail: String,
}

#[derive(Serialize, Default, Clone)]
pub struct ScanJob {
    pub kind: String,
    pub name: String,
    pub schedule: String,
    pub source: String,
    pub target: String,
    pub repository: String,
    pub password_file: String,
    pub command: String,
}

#[derive(Serialize, Default, Clone)]
pub struct MigrationReport {
    pub converted: usize,
    pub jobs: usize,
    pub targets: usize,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Default)]
pub struct ScanResult {
    pub targets: Vec<ScanVault>,
    pub jobs: Vec<ScanJob>,
    pub cron: Vec<String>,
    pub systemd: Vec<String>,
    pub restic: Vec<String>,
}

fn config_root() -> PathBuf {
    config::config_dir()
}

pub fn secrets_dir() -> PathBuf {
    config_root().join("secrets")
}

pub fn rclone_dir() -> PathBuf {
    config_root().join("rclone")
}

fn secure_write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    fs::write(path, text).map_err(|e| format!("{}: {}", path.display(), e))?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

pub fn job_password_path(job_id: &str) -> PathBuf {
    secrets_dir().join(format!("restic-{}.pass", config::unit_id(job_id)))
}

pub fn write_job_password(job_id: &str, password: &str) -> Result<String, String> {
    let path = job_password_path(job_id);
    secure_write(&path, &format!("{}\n", password))?;
    Ok(path.to_string_lossy().into_owned())
}

pub fn rclone_config_path(id: &str) -> PathBuf {
    rclone_dir().join(format!("{}.conf", config::unit_id(id)))
}

fn unique_id(cfg: &Config, base: &str) -> String {
    let base = {
        let id = config::unit_id(base);
        if id.is_empty() {
            "tresor".to_string()
        } else {
            id
        }
    };
    let mut id = base.clone();
    let mut n = 2;
    while cfg.vaults.iter().any(|v| v.id == id) {
        id = format!("{}-{}", base, n);
        n += 1;
    }
    id
}

fn non_empty(v: &str, label: &str) -> Result<(), String> {
    if v.trim().is_empty() {
        Err(format!("{} fehlt", label))
    } else {
        Ok(())
    }
}

/// Liefert den tatsächlichen rclone-Backend-Typ. Freie Typen stehen in
/// `rclone_type`; `local` ist die Kurzform für ein rclone-`alias`-Remote.
fn input_kind(input: &VaultInput) -> String {
    let storage = input.storage.trim().to_lowercase();
    if storage.is_empty() {
        return "local".into();
    }
    if matches!(storage.as_str(), "other" | "custom" | "rclone") {
        input.rclone_type.trim().to_lowercase()
    } else {
        storage
    }
}

fn insert_opt(opts: &mut BTreeMap<String, String>, k: &str, v: &str, skip_empty: bool) {
    let k = k.trim();
    if k.is_empty() || (skip_empty && v.trim().is_empty()) {
        return;
    }
    opts.insert(k.to_string(), v.to_string());
}

/// Baut die Schlüssel/Wert-Paare für `rclone config create/update`.
/// Beim Anlegen werden leere Felder ausgelassen; beim Bearbeiten werden sie
/// mitgeschickt, damit ein geleertes Feld den Wert auch wirklich entfernt.
fn option_pairs(input: &VaultInput, kind: &str, creating: bool) -> Vec<(String, String)> {
    let mut opts: BTreeMap<String, String> = BTreeMap::new();
    if creating {
        match kind {
            "s3" if input.provider.trim().is_empty() => {
                insert_opt(&mut opts, "provider", "Other", false);
            }
            "sftp" if input.port.trim().is_empty() => {
                insert_opt(&mut opts, "port", "22", false);
            }
            "webdav" if input.vendor.trim().is_empty() => {
                insert_opt(&mut opts, "vendor", "other", false);
            }
            _ => {}
        }
    }
    // Freie Optionen aus dem erweiterten Editor zuerst; fachliche Felder
    // darunter dürfen sie überschreiben. Leere freie Optionen werden nie
    // geschrieben – die Oberfläche entfernt sie stattdessen per `unset`.
    for (k, v) in &input.options {
        insert_opt(&mut opts, k, v, true);
    }
    let skip = creating;
    match kind {
        "s3" => {
            insert_opt(&mut opts, "provider", &input.provider, true);
            insert_opt(&mut opts, "endpoint", &input.endpoint, skip);
            insert_opt(&mut opts, "region", &input.region, skip);
            insert_opt(&mut opts, "access_key_id", &input.access_key_id, skip);
            insert_opt(&mut opts, "secret_access_key", &input.secret_access_key, skip);
        }
        "sftp" => {
            insert_opt(&mut opts, "host", &input.host, skip);
            insert_opt(&mut opts, "user", &input.user, skip);
            insert_opt(&mut opts, "port", &input.port, true);
            insert_opt(&mut opts, "pass", &input.storage_password, skip);
            insert_opt(&mut opts, "key_file", &input.key_file, skip);
        }
        "webdav" => {
            insert_opt(&mut opts, "url", &input.url, skip);
            insert_opt(&mut opts, "vendor", &input.vendor, true);
            insert_opt(&mut opts, "user", &input.user, skip);
            insert_opt(&mut opts, "pass", &input.storage_password, skip);
        }
        "b2" => {
            insert_opt(&mut opts, "account", &input.account, skip);
            insert_opt(&mut opts, "key", &input.secret_access_key, skip);
        }
        "pcloud" => {
            insert_opt(&mut opts, "token", &input.token, skip);
        }
        _ => {}
    }
    opts.into_iter().collect()
}

/// Legt ein neues rclone-Remote an (lokaler Ordner als `alias`, sonst mit
/// Backend-Typ und den übergebenen Optionen).
fn rclone_create(input: &VaultInput) -> Result<String, String> {
    let kind = input_kind(input);
    if kind.is_empty() {
        return Err("Bitte einen rclone-Speichertyp angeben".into());
    }
    let name = if input.remote.trim().is_empty() {
        let remotes: Vec<String> = rclone_remotes_typed()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        unique_remote(&remotes, &input.name)
    } else {
        input.remote.trim().trim_end_matches(':').to_string()
    };
    non_empty(&name, "rclone-Name")?;
    if kind != "local" && kind != "alias" && provider_has_token(&kind) {
        let has_auth = !input.token.trim().is_empty()
            || input.options.iter().any(|(k, v)| {
                !v.trim().is_empty()
                    && matches!(
                        k.to_ascii_lowercase().as_str(),
                        "token" | "service_account_file" | "service_account_credentials"
                    )
            });
        if !has_auth {
            return Err(format!(
                "Das Backend „{}“ benötigt einen OAuth-Token oder eine Dienstkonto-Datei. \
                 Token im Feld eintragen oder unter „Weitere rclone-Optionen“ setzen.",
                kind
            ));
        }
    }
    if kind == "local" || kind == "alias" {
        let path = absolute_path(&input.path);
        non_empty(&path, "Speicherort")?;
        let out = exec::run(
            "rclone",
            &[
                "config",
                "create",
                name.as_str(),
                "alias",
                "remote",
                path.as_str(),
            ],
            &[],
            std::time::Duration::from_secs(30),
        );
        return if out.ok() {
            Ok(name)
        } else {
            Err(out.stderr.trim().to_string())
        };
    }
    let pairs = option_pairs(input, &kind, true);
    let mut args: Vec<String> = vec!["config".into(), "create".into(), name.clone(), kind.clone()];
    for (k, v) in pairs {
        args.push(k);
        args.push(v);
    }
    // Passwortfelder immer eindeutig verdeckt ablegen (auch wenn der Wert
    // zufällig wie ein bereits verdeckter String aussieht).
    args.push("--obscure".into());
    // Bei OAuth-Backends darf rclone keinen Browser-Login starten (der würde
    // die Oberfläche blockieren). Die Option ist bei allen Backends erlaubt
    // und wird nicht in der rclone.conf gespeichert.
    args.push("config_refresh_token".into());
    args.push("false".into());
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run(
        "rclone",
        &args_ref,
        &[],
        std::time::Duration::from_secs(120),
    );
    if out.ok() {
        Ok(name)
    } else {
        Err(out.stderr.trim().to_string())
    }
}

fn rclone_update(name: &str, kind: &str, input: &VaultInput) -> Result<(), String> {
    let unset: Vec<String> = input
        .unset
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "type")
        .collect();
    if !unset.is_empty() {
        let mut args: Vec<String> = vec!["config".into(), "unset".into(), name.to_string()];
        args.extend(unset);
        let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let out = exec::run(
            "rclone",
            &args_ref,
            &[],
            std::time::Duration::from_secs(30),
        );
        if !out.ok() {
            return Err(out.stderr.trim().to_string());
        }
    }

    let pairs = if kind == "alias" {
        let path = absolute_path(&input.path);
        non_empty(&path, "Speicherort")?;
        vec![("remote".to_string(), path)]
    } else {
        option_pairs(input, kind, false)
    };
    if pairs.is_empty() {
        return Ok(());
    }
    let mut args: Vec<String> = vec!["config".into(), "update".into(), name.to_string()];
    for (k, v) in pairs {
        args.push(k);
        args.push(v);
    }
    // Kein interaktiver OAuth-Refresh beim bloßen Bearbeiten von Optionen.
    // `--obscure` legt Passwortfelder zuverlässig verdeckt ab.
    args.push("--obscure".into());
    args.push("config_refresh_token".into());
    args.push("false".into());
    let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run(
        "rclone",
        &args_ref,
        &[],
        std::time::Duration::from_secs(120),
    );
    if out.ok() {
        Ok(())
    } else {
        Err(out.stderr.trim().to_string())
    }
}

pub fn save(cfg: &Config, input: VaultInput) -> Result<(Config, String), String> {
    let mut cfg = cfg.clone();
    non_empty(&input.name, "Name")?;
    let existing_idx = if input.id.trim().is_empty() {
        None
    } else {
        cfg.vaults.iter().position(|v| v.id == input.id.trim())
    };

    // Vorhandenes Ziel bearbeiten: sämtliche Verbindungsdaten liegen in rclone
    // und werden über die rclone-CLI dort aktualisiert.
    if let Some(i) = existing_idx {
        let old = cfg.vaults[i].clone();
        if !old.rclone_remote.is_empty() {
            let kind = if old.storage == "local" || old.storage == "alias" {
                "alias"
            } else {
                old.storage.as_str()
            };
            let requested = input_kind(&input);
            if !requested.is_empty()
                && requested != kind
                && !(kind == "alias" && requested == "local")
            {
                return Err("Der rclone-Typ eines vorhandenen Ziels lässt sich nicht ändern.".into());
            }
            rclone_update(&old.rclone_remote, kind, &input)?;
            config::save(&cfg)?;
            return Ok((config::load(), old.id));
        }
        let path = if input.path.trim().is_empty() {
            old.location.clone()
        } else {
            config::expand(input.path.trim())
        };
        cfg.vaults[i].name = input.name.trim().to_string();
        cfg.vaults[i].description = input.description.trim().to_string();
        cfg.vaults[i].enabled = input.enabled;
        cfg.vaults[i].location = path.clone();
        cfg.vaults[i].repository = path.clone();
        cfg.vaults[i].sync_target = path.clone();
        cfg.vaults[i].path = path;
        config::save(&cfg)?;
        return Ok((config::load(), old.id));
    }

    // Neues Ziel: rclone-Remote direkt in der rclone-Konfiguration anlegen.
    let name = rclone_create(&input)?;
    config::save(&cfg)?;
    Ok((config::load(), name))
}

pub fn remove(cfg: &Config, id: &str) -> Result<Config, String> {
    let mut cfg = cfg.clone();
    if !cfg.vaults.iter().any(|v| v.id == id) {
        return Err(format!("Tresor {} nicht gefunden", id));
    }
    let removed = cfg.vaults.iter().find(|v| v.id == id).cloned();
    cfg.vaults.retain(|v| v.id != id);
    for job in &mut cfg.restic_jobs {
        if job.vaults.iter().any(|v| v == id) {
            job.vaults.retain(|v| v != id);
            if job.vaults.is_empty() {
                job.repository.clear();
                job.enabled = false;
            }
        }
    }
    for job in &mut cfg.sync_jobs {
        if job.target_id == id {
            job.target_id.clear();
            job.target.clear();
            job.enabled = false;
        }
    }
    // Ziele sind rclone-Remotes. Das Entfernen in der Oberfläche entfernt
    // deshalb auch das Remote aus der rclone-Konfiguration.
    if let Some(v) = &removed {
        if !v.rclone_remote.is_empty() {
            let out = exec::run(
                "rclone",
                &["config", "delete", v.rclone_remote.as_str()],
                &[],
                std::time::Duration::from_secs(30),
            );
            if !out.ok() && rclone_remotes_typed().iter().any(|(n, _)| n == &v.rclone_remote) {
                return Err(format!(
                    "rclone-Remote {} konnte nicht gelöscht werden: {}",
                    v.rclone_remote,
                    out.stderr.trim()
                ));
            }
        }
    }
    config::save(&cfg)?;
    // Nur Dateien löschen, die zu diesem Ziel gehören.
    let conf = rclone_config_path(id);
    if conf.exists() {
        let _ = fs::remove_file(&conf);
    }
    Ok(config::load())
}

/// Liest die rclone-Remotes (Name, Backend-Typ, ggf. Alias-Pfad) aus der
/// rclone-Konfiguration.
pub fn rclone_remotes_detail() -> Vec<(String, String, String)> {
    let out = exec::run(
        "rclone",
        &["config", "dump"],
        &[],
        std::time::Duration::from_secs(15),
    );
    let v: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap_or_default();
    let mut list = Vec::new();
    if let Some(obj) = v.as_object() {
        for (name, val) in obj {
            let kind = val
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("rclone")
                .to_string();
            let remote = val
                .get("remote")
                .and_then(|r| r.as_str())
                .unwrap_or("")
                .to_string();
            list.push((name.clone(), kind, remote));
        }
    }
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

/// Liest die rclone-Remotes (Name + Backend-Typ) aus der rclone-Konfiguration.
pub fn rclone_remotes_typed() -> Vec<(String, String)> {
    rclone_remotes_detail()
        .into_iter()
        .map(|(name, kind, _)| (name, kind))
        .collect()
}

/// Ein vorhandener Unterordner eines Ziels, für die Pfadauswahl in der
/// Oberfläche.
#[derive(Serialize, Clone, Default, Debug)]
pub struct TargetDir {
    pub name: String,
    /// Unterpfad relativ zur Zielwurzel (z. B. "accounts").
    pub path: String,
}

/// Listet die vorhandenen Unterordner eines Ziels auf. `path` ist der
/// Unterpfad im Ziel, leer steht für die Wurzel. So lässt sich in der
/// Oberfläche auswählen, was im Ziel bereits existiert.
pub fn target_dirs(cfg: &Config, target_id: &str, path: &str) -> Result<Vec<TargetDir>, String> {
    let target = cfg
        .vaults
        .iter()
        .find(|v| v.id == target_id)
        .ok_or_else(|| format!("Ziel {} nicht gefunden", target_id))?;
    let root = config::target_sync_location(target, path);
    let root = root.trim();
    if root.is_empty() {
        return Err("Das Ziel hat keinen Speicherort.".into());
    }
    let envs = if target.rclone_config.is_empty() {
        Vec::new()
    } else {
        vec![("RCLONE_CONFIG", config::expand(&target.rclone_config))]
    };
    let env_ref: Vec<(&str, String)> = envs;
    let out = exec::run(
        "rclone",
        &["lsf", root, "--dirs-only", "--max-depth", "1"],
        &env_ref,
        std::time::Duration::from_secs(30),
    );
    if !out.ok() {
        let detail = out.stderr.trim();
        return Err(if detail.is_empty() {
            format!(
                "Ordner in {} konnten nicht gelesen werden (Code {}).",
                root, out.code
            )
        } else {
            detail.to_string()
        });
    }
    let mut dirs: Vec<TargetDir> = out
        .stdout
        .lines()
        .map(|line| line.trim().trim_end_matches('/'))
        .filter(|name| !name.is_empty())
        .map(|name| TargetDir {
            name: name.to_string(),
            path: config::join_target(path, name),
        })
        .collect();
    dirs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(dirs)
}

/// Von rclone als geheim markierte Optionen je Backend. Wird einmalig aus
/// `rclone config providers` geladen, damit keine Passwörter an die
/// Oberfläche gelangen. Gleichzeitig merken wir uns, ob ein Backend einen
/// OAuth-Token kennt – dann darf ohne Token kein Browser-Login starten.
#[derive(Default)]
struct ProviderInfo {
    passwords: HashSet<String>,
    options: HashSet<String>,
}

fn provider_info() -> &'static HashMap<String, ProviderInfo> {
    static CACHE: OnceLock<HashMap<String, ProviderInfo>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut map: HashMap<String, ProviderInfo> = HashMap::new();
        let out = exec::run(
            "rclone",
            &["config", "providers"],
            &[],
            std::time::Duration::from_secs(30),
        );
        let Ok(v) = serde_json::from_str::<serde_json::Value>(out.stdout.trim()) else {
            return map;
        };
        let Some(providers) = v.as_array() else {
            return map;
        };
        for p in providers {
            let kind = p
                .get("Name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if kind.is_empty() {
                continue;
            }
            let mut info = ProviderInfo::default();
            if let Some(opts) = p.get("Options").and_then(|x| x.as_array()) {
                for o in opts {
                    let key = o.get("Name").and_then(|x| x.as_str()).unwrap_or("");
                    if key.is_empty() {
                        continue;
                    }
                    info.options.insert(key.to_string());
                    if o.get("IsPassword")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false)
                    {
                        info.passwords.insert(key.to_string());
                    }
                }
            }
            map.insert(kind, info);
        }
        map
    })
}

fn provider_has_token(kind: &str) -> bool {
    provider_info()
        .get(&kind.to_ascii_lowercase())
        .map(|p| p.options.contains("token"))
        .unwrap_or(false)
}

/// Namensmuster für Geheimnisse. rclone markiert viele Bezeichner (Host,
/// Benutzer, Konto, Client-ID) ebenfalls als „sensitive“; die dürfen in der
/// Oberfläche sichtbar bleiben.
fn looks_secret(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if matches!(
        k.as_str(),
        "key_file"
            | "access_key_id"
            | "client_id"
            | "host"
            | "user"
            | "username"
            | "account"
            | "tenant"
            | "root_folder_id"
            | "drive_id"
            | "project_number"
            | "endpoint"
            | "url"
            | "port"
            | "region"
            | "provider"
            | "vendor"
            | "team_drive"
            | "impersonate"
            | "impersonate_admin"
    ) {
        return false;
    }
    matches!(
        k.as_str(),
        "pass"
            | "password"
            | "token"
            | "key"
            | "secret"
            | "secret_access_key"
            | "client_secret"
            | "service_account_credentials"
            | "sas_url"
            | "connection_string"
            | "key_pem"
            | "bearer_token"
            | "auth_token"
            | "session_token"
            | "access_token"
            | "client_certificate_password"
    ) || k.ends_with("_pass")
        || k.ends_with("_password")
        || k.ends_with("_secret")
        || k.ends_with("_token")
        || (k.ends_with("_key") && !k.ends_with("_key_id"))
        || k.contains("customer_key")
}

fn is_secret_option(kind: &str, key: &str) -> bool {
    if let Some(info) = provider_info().get(&kind.to_ascii_lowercase()) {
        if info.passwords.contains(key) {
            return true;
        }
    }
    looks_secret(key)
}

fn is_password_option(kind: &str, key: &str) -> bool {
    provider_info()
        .get(&kind.to_ascii_lowercase())
        .map(|info| info.passwords.contains(key))
        .unwrap_or(false)
}

/// Entschlüsselt ein von rclone verdeckt gespeichertes Passwort. Schlägt das
/// fehl (z. B. weil der Wert in der Datei bereits im Klartext steht), wird der
/// Rohwert unverändert zurückgegeben.
fn reveal_password(obscured: &str) -> Option<String> {
    let out = exec::run(
        "rclone",
        &["reveal", obscured],
        &[],
        std::time::Duration::from_secs(10),
    );
    if !out.ok() {
        return None;
    }
    Some(out.stdout.trim_end_matches(['\r', '\n']).to_string())
}

/// Vollständige rclone-Konfiguration für die Oberfläche. Passwortfelder werden
/// über `rclone reveal` entschlüsselt, damit sie wie alle anderen Werte
/// gelesen und bearbeitet werden können.
pub fn rclone_configs() -> Vec<RcloneRemoteConfig> {
    let out = exec::run(
        "rclone",
        &["config", "dump"],
        &[],
        std::time::Duration::from_secs(15),
    );
    let v: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap_or_default();
    let mut revealed: HashMap<String, String> = HashMap::new();
    let mut list = Vec::new();
    if let Some(obj) = v.as_object() {
        for (name, val) in obj {
            let kind = val
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("rclone")
                .to_string();
            let mut options = Vec::new();
            if let Some(map) = val.as_object() {
                for (key, value) in map {
                    if key == "type" {
                        continue;
                    }
                    let raw = match value {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    let has_value = !raw.is_empty();
                    let secret = is_secret_option(&kind, key);
                    let value = if has_value && is_password_option(&kind, key) {
                        if let Some(plain) = revealed.get(&raw) {
                            plain.clone()
                        } else {
                            let plain = reveal_password(&raw).unwrap_or_else(|| raw.clone());
                            revealed.insert(raw.clone(), plain.clone());
                            plain
                        }
                    } else {
                        raw
                    };
                    options.push(RcloneOption {
                        key: key.clone(),
                        value,
                        secret,
                        has_value,
                    });
                }
            }
            options.sort_by(|a, b| a.key.cmp(&b.key));
            list.push(RcloneRemoteConfig {
                name: name.clone(),
                kind,
                options,
            });
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

fn extract_authorize_token(text: &str) -> Option<String> {
    if let Some(start) = text.find("--->") {
        let rest = &text[start + 4..];
        let end = rest.find("<---").unwrap_or(rest.len());
        let token = rest[..end].trim();
        if token.starts_with('{') {
            return Some(token.to_string());
        }
    }
    for line in text.lines().rev() {
        let l = line.trim();
        if l.starts_with('{') && l.ends_with('}') && serde_json::from_str::<serde_json::Value>(l).is_ok()
        {
            return Some(l.to_string());
        }
    }
    None
}

/// Startet die OAuth-Anmeldung eines Backends über `rclone authorize` und
/// liefert den Token zurück. Der Browser wird von rclone geöffnet; die
/// Oberfläche wartet währenddessen auf die Rückmeldung.
pub fn rclone_authorize(provider: &str) -> Result<String, String> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Err("Bitte einen rclone-Typ für die Anmeldung angeben".into());
    }
    let out = exec::run(
        "rclone",
        &["authorize", provider],
        &[],
        std::time::Duration::from_secs(300),
    );
    if !out.ok() {
        let msg = if out.code == 124 {
            "Zeitüberschreitung – die Anmeldung im Browser wurde nicht abgeschlossen.".to_string()
        } else {
            let err = out.stderr.trim();
            if err.is_empty() {
                "rclone-Anmeldung fehlgeschlagen".to_string()
            } else {
                err.to_string()
            }
        };
        return Err(msg);
    }
    extract_authorize_token(&out.stdout)
        .or_else(|| extract_authorize_token(&out.stderr))
        .ok_or_else(|| "rclone hat keinen Token geliefert.".to_string())
}

fn absolute_path(p: &str) -> String {
    let p = config::expand(p.trim());
    if p.starts_with('/') || p.is_empty() {
        p
    } else {
        config::home().join(p).to_string_lossy().into_owned()
    }
}

fn unique_remote(existing: &[String], base: &str) -> String {
    let base = {
        let id = config::unit_id(base);
        if id.is_empty() {
            "lokal".to_string()
        } else {
            id
        }
    };
    let mut name = base.clone();
    let mut n = 2;
    while existing.iter().any(|e| e == &name) {
        name = format!("{}-{}", base, n);
        n += 1;
    }
    name
}

/// Alte lokale Ziele (reine Ordnerpfade) einmalig in rclone-Alias-Remotes
/// überführen. Damit liegen auch lokale Ziele ausschließlich in rclone.
fn migrate_local_targets(cfg: &mut Config) {
    let pending = cfg.vaults.iter().any(|v| {
        v.rclone_remote.is_empty()
            && !v.location.trim().is_empty()
            && matches!(v.storage.as_str(), "" | "local" | "alias")
    });
    if !pending {
        return;
    }
    let mut remotes = rclone_remotes_detail();
    let mut map: Vec<(String, String)> = Vec::new();
    for v in &cfg.vaults {
        if !v.rclone_remote.is_empty() || v.location.trim().is_empty() {
            continue;
        }
        if !matches!(v.storage.as_str(), "" | "local" | "alias") {
            continue;
        }
        let path = absolute_path(&v.location);
        // Bereits migriert? Dann vorhandenes Alias-Remote wiederverwenden,
        // damit wiederholtes Laden keine Duplikate anlegt.
        let existing = remotes.iter().find(|(_, kind, remote)| {
            kind == "alias" && !remote.is_empty() && absolute_path(remote) == path
        });
        let name = match existing {
            Some((name, _, _)) => name.clone(),
            None => {
                let names: Vec<String> = remotes.iter().map(|(n, _, _)| n.clone()).collect();
                let base = if v.id.trim().is_empty() {
                    v.name.clone()
                } else {
                    v.id.clone()
                };
                let name = unique_remote(&names, &base);
                let out = exec::run(
                    "rclone",
                    &[
                        "config",
                        "create",
                        name.as_str(),
                        "alias",
                        "remote",
                        path.as_str(),
                    ],
                    &[],
                    std::time::Duration::from_secs(30),
                );
                if !out.ok() {
                    continue;
                }
                remotes.push((name.clone(), "alias".into(), path.clone()));
                name
            }
        };
        map.push((v.id.clone(), name));
    }
    if map.is_empty() {
        return;
    }
    for j in &mut cfg.restic_jobs {
        for t in &mut j.vaults {
            if let Some((_, new)) = map.iter().find(|(old, _)| old == t) {
                *t = new.clone();
            }
        }
    }
    for j in &mut cfg.sync_jobs {
        if let Some((_, new)) = map.iter().find(|(old, _)| old == &j.target_id) {
            j.target_id = new.clone();
        }
    }
    cfg.vaults
        .retain(|v| !map.iter().any(|(old, _)| old == &v.id));
}

/// Ziele kommen ausschließlich aus rclone. Lokale Altziele werden vorher zu
/// Alias-Remotes; fehlende Remotes bleiben als deaktivierte Platzhalter
/// sichtbar, damit Aufträge nicht ins Leere zeigen.
pub fn prepare_targets(cfg: &mut Config) {
    migrate_local_targets(cfg);
    sync_targets_in_place(cfg);
    add_missing_placeholders(cfg);
}

fn add_missing_placeholders(cfg: &mut Config) {
    let mut wanted: Vec<String> = Vec::new();
    for j in &cfg.restic_jobs {
        wanted.extend(j.vaults.iter().cloned());
    }
    for j in &cfg.sync_jobs {
        if !j.target_id.trim().is_empty() {
            wanted.push(j.target_id.clone());
        }
    }
    for id in wanted {
        if cfg.vaults.iter().any(|v| v.id == id) {
            continue;
        }
        let location = format!("{}:", id);
        cfg.vaults.push(Vault {
            id: id.clone(),
            name: id.clone(),
            enabled: false,
            storage: "rclone".into(),
            location: location.clone(),
            repository: format!("rclone:{}", location),
            sync_target: location,
            rclone_remote: id,
            ..Default::default()
        });
    }
}

/// Ziele sind rclone-Remotes. Diese Funktion gleicht die Zielliste mit der
/// rclone-Konfiguration ab: vorhandene Remotes werden übernommen, der
/// Backend-Typ (pcloud, s3, sftp …) wird aktualisiert.
pub fn sync_targets_in_place(cfg: &mut Config) {
    let remotes = rclone_remotes_detail();
    let names: Vec<String> = remotes.iter().map(|(n, _, _)| n.clone()).collect();
    for (name, kind, remote) in remotes {
        let location = format!("{}:", name);
        let storage = if kind == "alias" {
            "local".to_string()
        } else {
            kind
        };
        if let Some(t) = cfg
            .vaults
            .iter_mut()
            .find(|t| t.rclone_remote == name || t.id == name)
        {
            t.id = name.clone();
            if t.name.is_empty() {
                t.name = name.clone();
            }
            t.rclone_remote = name.clone();
            t.storage = storage;
            t.location = location.clone();
            t.repository = format!("rclone:{}", location);
            t.sync_target = location.clone();
            if t.storage == "local" {
                t.path = remote.clone();
            }
        } else {
            cfg.vaults.push(Vault {
                id: name.clone(),
                name: name.clone(),
                description: String::new(),
                enabled: true,
                storage,
                location: location.clone(),
                repository: format!("rclone:{}", location),
                sync_target: location.clone(),
                password_file: String::new(),
                rclone_remote: name.clone(),
                rclone_config: String::new(),
                path: remote,
                bucket: String::new(),
                endpoint: String::new(),
                region: String::new(),
                host: String::new(),
                user: String::new(),
                url: String::new(),
                vendor: String::new(),
                account: String::new(),
                created_at: exec::now_iso(),
            });
        }
    }
    // Ziele, deren Remote nicht mehr existiert, bleiben sichtbar, aber aus.
    for t in &mut cfg.vaults {
        if !t.rclone_remote.is_empty() && !names.contains(&t.rclone_remote) {
            t.enabled = false;
        }
    }
}

#[derive(Clone, Debug, Default)]
struct NativeRepo {
    kind: String,
    subpath: String,
    endpoint: String,
    host: String,
    user: String,
}

fn parse_native_repo(repo: &str) -> Option<NativeRepo> {
    let r = repo.trim();
    if let Some(rest) = r.strip_prefix("s3:") {
        let (endpoint, path) = if let Some(after) = rest
            .strip_prefix("https://")
            .or_else(|| rest.strip_prefix("http://"))
        {
            match after.split_once('/') {
                Some((host, path)) => (host.to_string(), path.to_string()),
                None => (after.to_string(), String::new()),
            }
        } else {
            (String::new(), rest.to_string())
        };
        return Some(NativeRepo {
            kind: "s3".into(),
            subpath: path,
            endpoint,
            ..Default::default()
        });
    }
    if let Some(rest) = r.strip_prefix("sftp:") {
        let (host_user, path) = rest.split_once(':').unwrap_or((rest, ""));
        let (user, host) = host_user.split_once('@').unwrap_or(("", host_user));
        return Some(NativeRepo {
            kind: "sftp".into(),
            subpath: path.trim_start_matches('/').to_string(),
            host: host.to_string(),
            user: user.to_string(),
            ..Default::default()
        });
    }
    if let Some(rest) = r.strip_prefix("b2:") {
        let (bucket, path) = rest
            .split_once(':')
            .or_else(|| rest.split_once('/'))
            .unwrap_or((rest, ""));
        return Some(NativeRepo {
            kind: "b2".into(),
            subpath: format!("{}/{}", bucket, path.trim_start_matches('/'))
                .trim_end_matches('/')
                .to_string(),
            ..Default::default()
        });
    }
    for (prefix, kind) in [
        ("azure:", "azureblob"),
        ("gs:", "google cloud storage"),
        ("swift:", "swift"),
    ] {
        if let Some(rest) = r.strip_prefix(prefix) {
            let (container, path) = rest
                .split_once(':')
                .or_else(|| rest.split_once('/'))
                .unwrap_or((rest, ""));
            return Some(NativeRepo {
                kind: kind.into(),
                subpath: format!("{}/{}", container, path.trim_start_matches('/'))
                    .trim_end_matches('/')
                    .to_string(),
                ..Default::default()
            });
        }
    }
    None
}

pub fn rclone_remotes() -> Vec<String> {
    let out = exec::run(
        "rclone",
        &["listremotes"],
        &[],
        std::time::Duration::from_secs(15),
    );
    out.stdout
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn parse_rclone_conf(text: &str) -> Vec<ScanVault> {
    let mut out = Vec::new();
    let mut current: Option<(String, String)> = None;
    let mut location = String::new();
    let flush = |current: &mut Option<(String, String)>,
                 location: &mut String,
                 out: &mut Vec<ScanVault>| {
        if let Some((name, kind)) = current.take() {
            out.push(ScanVault {
                name: name.trim_end_matches(':').to_string(),
                storage: "rclone".into(),
                location: format!("{}:", name.trim_end_matches(':')),
                repository: format!("rclone:{}:", name.trim_end_matches(':')),
                detail: if kind.is_empty() {
                    location.clone()
                } else {
                    format!("{} · {}", kind, location)
                },
            });
        }
        location.clear();
    };
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            flush(&mut current, &mut location, &mut out);
            current = Some((t[1..t.len() - 1].to_string(), String::new()));
            continue;
        }
        if let Some((_, kind)) = current.as_mut() {
            if let Some((k, v)) = t.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if k == "type" {
                    *kind = v.to_string();
                } else if k == "root_folder_id" || k == "bucket" || k == "endpoint" {
                    if location.is_empty() {
                        location = v.to_string();
                    }
                }
            }
        }
    }
    flush(&mut current, &mut location, &mut out);
    out
}

fn shell_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match (c, quote) {
            (_, Some(q)) if c == q => quote = None,
            (_, Some(_)) => cur.push(c),
            ('\'', None) | ('"', None) => quote = Some(c),
            (c, None) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (c, None) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn flag_value(words: &[String], names: &[&str]) -> String {
    for (i, w) in words.iter().enumerate() {
        if names.contains(&w.as_str()) {
            if let Some(v) = words.get(i + 1) {
                return v.clone();
            }
        }
        for n in names {
            if let Some(v) = w.strip_prefix(&format!("{}=", n)) {
                return v.to_string();
            }
        }
    }
    String::new()
}

fn env_value(words: &[String], key: &str) -> String {
    for w in words {
        if let Some(v) = w.strip_prefix(&format!("{}=", key)) {
            return v.trim_matches('"').trim_matches('\'').to_string();
        }
    }
    String::new()
}

fn base_name(p: &str) -> String {
    p.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

fn slug(s: &str) -> String {
    config::unit_id(if s.is_empty() { "job" } else { s })
}

fn parse_foreign_line(line: &str) -> Option<ScanJob> {
    let fields: Vec<&str> = line.splitn(6, char::is_whitespace).collect();
    if fields.len() < 6 {
        return None;
    }
    let schedule = fields[..5].join(" ");
    let command = fields[5];
    let words = shell_words(command);
    let restic_pos = words.iter().position(|w| base_name(w) == "restic");
    let rclone_pos = words.iter().position(|w| base_name(w) == "rclone");

    if let Some(restic_pos) =
        restic_pos.filter(|p| rclone_pos.is_none() || *p < rclone_pos.unwrap_or(usize::MAX))
    {
        let backup_pos = words
            .iter()
            .position(|w| w == "backup")
            .filter(|i| *i > restic_pos)?;
        let mut repository = env_value(&words, "RESTIC_REPOSITORY");
        if repository.is_empty() {
            repository = flag_value(&words, &["-r", "--repo", "--repository"]);
        }
        let mut password_file = env_value(&words, "RESTIC_PASSWORD_FILE");
        if password_file.is_empty() {
            password_file = flag_value(&words, &["--password-file"]);
        }
        let value_flags = [
            "-r",
            "--repo",
            "--repository",
            "--password-file",
            "--exclude",
            "--iexclude",
            "--exclude-file",
            "--include",
            "--include-file",
            "--tag",
            "--host",
            "--keep-last",
            "--keep-daily",
            "--keep-weekly",
            "--keep-monthly",
            "--keep-yearly",
            "--cache-dir",
            "--files-from",
        ];
        let mut paths = Vec::new();
        let mut i = backup_pos + 1;
        while i < words.len() {
            let w = &words[i];
            if w.starts_with('-') {
                if value_flags.contains(&w.as_str()) {
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            paths.push(w.clone());
            i += 1;
        }
        if paths.is_empty() {
            return None;
        }
        let tag = flag_value(&words, &["--tag"]);
        let name = if !tag.is_empty() {
            tag
        } else {
            base_name(&paths[0])
        };
        return Some(ScanJob {
            kind: "restic".into(),
            name: if name.is_empty() {
                "restic".into()
            } else {
                name
            },
            schedule,
            source: paths.join(", "),
            target: repository.clone(),
            repository,
            password_file,
            command: command.to_string(),
        });
    }

    let pos = rclone_pos?;
    let sub_pos = words
        .iter()
        .enumerate()
        .find(|(i, w)| *i > pos && (*w == "sync" || *w == "copy"))
        .map(|(i, _)| i)?;
    let mut args = Vec::new();
    let mut i = sub_pos + 1;
    while i < words.len() {
        let w = &words[i];
        if w.starts_with('-') {
            if [
                "--exclude",
                "--include",
                "--filter",
                "--transfers",
                "--checkers",
            ]
            .contains(&w.as_str())
            {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        args.push(w.clone());
        i += 1;
    }
    if args.len() < 2 {
        return None;
    }
    let source = args[0].clone();
    let target = args[1].clone();
    Some(ScanJob {
        kind: "sync".into(),
        name: base_name(&source),
        schedule,
        source,
        target,
        repository: String::new(),
        password_file: String::new(),
        command: command.to_string(),
    })
}

/// Sammelt Kandidaten aus rclone.conf, Crontab und systemd-Units, ohne
/// etwas zu verändern.
pub fn scan(cfg: &Config) -> ScanResult {
    let mut result = ScanResult::default();
    let known: HashSet<String> = cfg.vaults.iter().map(|v| v.repository.clone()).collect();

    let conf_path = config::home().join(".config/rclone/rclone.conf");
    if let Ok(text) = fs::read_to_string(conf_path) {
        for c in parse_rclone_conf(&text) {
            if !known.contains(&c.repository)
                && !cfg.vaults.iter().any(|v| v.location == c.location)
            {
                result.targets.push(c);
            }
        }
    }
    for remote in rclone_remotes() {
        let repo = format!("rclone:{}", remote);
        if !known.contains(&repo)
            && !result.targets.iter().any(|v| v.location == remote)
            && !cfg.vaults.iter().any(|v| v.location == remote)
        {
            result.targets.push(ScanVault {
                name: remote.trim_end_matches(':').to_string(),
                storage: "rclone".into(),
                location: remote.clone(),
                repository: repo,
                detail: "rclone-Remote".into(),
            });
        }
    }

    if let Ok(read) = crate::cron::read() {
        result.cron = read.foreign.clone();
        for line in &read.foreign {
            if let Some(job) = parse_foreign_line(line) {
                result.jobs.push(job);
            }
        }
        for e in read.entries.iter().filter(|e| e.managed) {
            result.systemd.push(format!(
                "cron {}: {} ({})",
                e.kind,
                e.schedule,
                if e.id.is_empty() {
                    e.name.as_str()
                } else {
                    e.id.as_str()
                }
            ));
        }
    }

    let dir = config::systemd_dir();
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".timer") && (name.contains("restic") || name.contains("sync")) {
                if let Ok(text) = fs::read_to_string(e.path()) {
                    for line in text.lines() {
                        let l = line.trim();
                        if let Some(v) = l.strip_prefix("OnCalendar=") {
                            result.systemd.push(format!("systemd {}: {}", name, v));
                        } else if let Some(v) = l.strip_prefix("OnUnitActiveSec=") {
                            if let Some(c) = schedule::from_duration(v) {
                                result.systemd.push(format!(
                                    "systemd {}: {} (≈ {})",
                                    name,
                                    v,
                                    schedule::describe(&c)
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    result
}

/// Übernimmt erkannte rclone-Remotes als deaktivierte Tresore. Passwörter
/// müssen danach im Assistenten ergänzt werden.
fn unique_job_id(cfg: &Config, kind: &str, base: &str) -> String {
    let base = slug(base);
    let mut id = base.clone();
    let mut n = 2;
    loop {
        let taken = if kind == "restic" {
            cfg.restic_jobs.iter().any(|j| j.id == id)
        } else {
            cfg.sync_jobs.iter().any(|j| j.id == id)
        };
        if !taken {
            return id;
        }
        id = format!("{}-{}", base, n);
        n += 1;
    }
}

fn ensure_vault(cfg: &mut Config, c: &ScanVault) -> String {
    if let Some(v) = cfg.vaults.iter().find(|v| v.repository == c.repository) {
        return v.id.clone();
    }
    let id = unique_id(cfg, &c.name);
    cfg.vaults.push(Vault {
        id: id.clone(),
        name: c.name.clone(),
        description: "Aus System übernommen".into(),
        enabled: true,
        storage: c.storage.clone(),
        location: c.location.clone(),
        repository: c.repository.clone(),
        sync_target: c
            .repository
            .strip_prefix("rclone:")
            .unwrap_or(&c.location)
            .to_string(),
        password_file: String::new(),
        rclone_remote: if c.location.contains(':') {
            c.location.split(':').next().unwrap_or("").to_string()
        } else {
            String::new()
        },
        rclone_config: String::new(),
        path: c.location.clone(),
        bucket: String::new(),
        endpoint: String::new(),
        region: String::new(),
        host: String::new(),
        user: String::new(),
        url: String::new(),
        vendor: String::new(),
        account: String::new(),
        created_at: exec::now_iso(),
    });
    id
}

/// Übernimmt erkannte rclone-Remotes und fremde restic-/rclone-Cronzeilen.
/// Importierte Aufträge sind deaktiviert, bis der Benutzer sie freigibt.
pub fn import_scan(cfg: &Config) -> Result<(Config, usize), String> {
    let scan = scan(cfg);
    let mut cfg = cfg.clone();
    let mut count = 0;

    for c in &scan.targets {
        if cfg.vaults.iter().any(|v| v.repository == c.repository) {
            continue;
        }
        ensure_vault(&mut cfg, c);
        count += 1;
    }

    for j in &scan.jobs {
        if j.kind == "restic" {
            if j.repository.is_empty() {
                continue;
            }
            let c = ScanVault {
                name: j.name.clone(),
                storage: config::detect_storage(&j.repository),
                location: config::location_from_repository(&j.repository),
                repository: j.repository.clone(),
                detail: "Cron".into(),
            };
            let vid = ensure_vault(&mut cfg, &c);
            let id = unique_job_id(&cfg, "restic", &j.name);
            let paths: Vec<String> = j
                .source
                .split(", ")
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            let expr = schedule::normalize_cron(&j.schedule).unwrap_or_default();
            cfg.restic_jobs.push(ResticJob {
                id,
                name: j.name.clone(),
                enabled: false,
                paths,
                vaults: vec![vid],
                password_file: j.password_file.clone(),
                schedule_cron: expr.clone(),
                schedule: schedule::systemd_duration(&expr).unwrap_or_else(|| "24h".into()),
                keep_last: Some(10),
                one_file_system: true,
                exclude_caches: true,
                host: config::hostname(),
                tags: Vec::new(),
                ..Default::default()
            });
            count += 1;
        } else if j.kind == "sync" {
            let id = unique_job_id(&cfg, "sync", &j.name);
            let expr = schedule::normalize_cron(&j.schedule).unwrap_or_default();
            let mode = if j.command.to_lowercase().contains(" copy ") {
                "copy"
            } else {
                "sync"
            };
            let c = ScanVault {
                name: j.name.clone(),
                storage: if j.target.contains(':') && !j.target.starts_with('/') {
                    "rclone".into()
                } else {
                    "local".into()
                },
                location: j.target.clone(),
                repository: if j.target.contains(':') && !j.target.starts_with('/') {
                    format!("rclone:{}", j.target)
                } else {
                    j.target.clone()
                },
                detail: "Cron".into(),
            };
            let tid = ensure_vault(&mut cfg, &c);
            cfg.sync_jobs.push(config::SyncJob {
                id,
                name: j.name.clone(),
                enabled: false,
                source: j.source.clone(),
                target_id: tid,
                target: j.target.clone(),
                mode: mode.into(),
                watch: true,
                schedule_cron: expr.clone(),
                schedule: schedule::systemd_duration(&expr).unwrap_or_else(|| "24h".into()),
                transfers: Some(4),
                checkers: Some(8),
                ..Default::default()
            });
            count += 1;
        }
    }

    if count > 0 {
        config::save(&cfg)?;
        cfg = config::load();
    }
    Ok((cfg, count))
}

/// Migration: rclone-Ziele übernehmen und vorhandene restic-/rclone-Jobs aus
/// cron/systemd als deaktivierte Aufträge anlegen. Es wird nichts umgewandelt
/// oder gelöscht – restic, rclone und cron bleiben eigenständig nutzbar.
fn create_native_remote(old: &Vault, native: &NativeRepo) -> Result<String, String> {
    let remotes = rclone_remotes();
    let base = format!("restic-{}", config::unit_id(&old.id));
    // Beim erneuten Lauf das zuvor angelegte Remote wiederverwenden.
    if remotes.iter().any(|r| r.trim_end_matches(':') == base) {
        return Ok(base);
    }
    let mut name = base.clone();
    let mut n = 2;
    while remotes.iter().any(|r| r.trim_end_matches(':') == name) {
        name = format!("{}-{}", base, n);
        n += 1;
        if n > 100 {
            return Err("kein freier rclone-Name gefunden".into());
        }
    }
    let mut args: Vec<String> = vec!["config".into(), "create".into(), name.clone()];
    match native.kind.as_str() {
        "s3" => {
            args.push("s3".into());
            args.push("provider".into());
            args.push(if native.endpoint.is_empty() {
                "AWS".into()
            } else {
                "Other".into()
            });
            if !native.endpoint.is_empty() {
                args.push("endpoint".into());
                args.push(native.endpoint.clone());
            }
            args.push("env_auth".into());
            args.push("true".into());
        }
        "sftp" => {
            args.push("sftp".into());
            args.push("host".into());
            args.push(native.host.clone());
            args.push("user".into());
            args.push(native.user.clone());
            args.push("port".into());
            args.push("22".into());
        }
        "b2" => {
            args.push("b2".into());
            args.push("env_auth".into());
            args.push("true".into());
        }
        "azureblob" => {
            args.push("azureblob".into());
            args.push("env_auth".into());
            args.push("true".into());
        }
        "google cloud storage" => {
            args.push("google cloud storage".into());
            args.push("env_auth".into());
            args.push("true".into());
        }
        "swift" => {
            args.push("swift".into());
            args.push("env_auth".into());
            args.push("true".into());
        }
        other => {
            return Err(format!(
                "Backend {} wird nicht automatisch unterstützt",
                other
            ))
        }
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = exec::run("rclone", &refs, &[], std::time::Duration::from_secs(120));
    if out.ok() {
        Ok(name)
    } else {
        Err(out.stderr.trim().to_string())
    }
}

fn convert_native_targets(cfg: &mut Config, warnings: &mut Vec<String>) -> usize {
    let mut converted = 0;
    let old_targets = cfg.vaults.clone();
    for old in old_targets {
        if !old.rclone_remote.is_empty() || old.storage == "local" {
            continue;
        }
        let Some(native) = parse_native_repo(&old.repository) else {
            warnings.push(format!(
                "{}: natives Repository {} wird nicht unterstützt – bitte manuell auf rclone umstellen.",
                old.name, old.repository
            ));
            continue;
        };
        if !cfg.restic_jobs.iter().any(|j| j.vaults.contains(&old.id)) {
            continue;
        }
        let remote = match create_native_remote(&old, &native) {
            Ok(name) => name,
            Err(e) => {
                warnings.push(format!(
                    "{}: rclone-Remote für {} konnte nicht angelegt werden: {}",
                    old.name, old.repository, e
                ));
                continue;
            }
        };
        sync_targets_in_place(cfg);
        let sub = native.subpath.trim_matches('/').to_string();
        let backup = cfg.clone();
        for j in &mut cfg.restic_jobs {
            if j.vaults.contains(&old.id) {
                j.vaults = vec![remote.clone()];
                j.target_path = sub.clone();
            }
        }
        for j in &mut cfg.sync_jobs {
            if j.target_id == old.id {
                j.target_id = remote.clone();
                j.target_path = sub.clone();
            }
        }
        // Vor dem Übernehmen prüfen, ob restic das Repository über rclone sieht.
        let ok = cfg
            .restic_jobs
            .iter()
            .find(|j| j.vaults.contains(&remote))
            .map(|j| {
                let job = config::resolved_restic_job(cfg, j, Some(&remote));
                runner::restic_snapshots(cfg, &job, Some(1)).is_ok()
            })
            .unwrap_or(true);
        if ok {
            if !cfg.restic_jobs.iter().any(|j| j.vaults.contains(&old.id))
                && !cfg.sync_jobs.iter().any(|j| j.target_id == old.id)
            {
                cfg.vaults.retain(|t| t.id != old.id);
            }
            converted += 1;
        } else {
            *cfg = backup;
            warnings.push(format!(
                "rclone-Remote „{}“ wurde angelegt. restic konnte {} darüber noch nicht lesen – \
                 bitte Zugangsdaten (z. B. AWS_*, B2_*, Azure-Env) prüfen und Migration erneut starten.",
                remote, old.repository
            ));
        }
    }
    converted
}

pub fn migrate(cfg: &Config) -> Result<(Config, MigrationReport), String> {
    let mut work = cfg.clone();
    sync_targets_in_place(&mut work);
    let before_targets = work.vaults.len();
    let before_jobs = work.restic_jobs.len() + work.sync_jobs.len();
    let (mut cfg, _) = import_scan(&work)?;
    let mut report = MigrationReport::default();
    report.converted = convert_native_targets(&mut cfg, &mut report.warnings);
    config::save(&cfg)?;
    let cfg = config::load();
    report.targets = cfg.vaults.len().saturating_sub(before_targets);
    report.jobs = (cfg.restic_jobs.len() + cfg.sync_jobs.len()).saturating_sub(before_jobs);
    Ok((cfg, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_cron_restic_line() {
        let line =
            "15 2 * * * /usr/bin/restic -r /srv/repo backup /home/u --password-file /home/u/p.pass";
        let j = parse_foreign_line(line).expect("erkannt");
        assert_eq!(j.kind, "restic");
        assert_eq!(j.repository, "/srv/repo");
        assert_eq!(j.source, "/home/u");
        assert_eq!(j.password_file, "/home/u/p.pass");
        assert_eq!(j.schedule, "15 2 * * *");
        assert_eq!(j.name, "u");
    }

    #[test]
    fn foreign_cron_rclone_line() {
        let line = "0 * * * * rclone sync /home/u/photos pcloud:photos --exclude .cache/**";
        let j = parse_foreign_line(line).expect("erkannt");
        assert_eq!(j.kind, "sync");
        assert_eq!(j.source, "/home/u/photos");
        assert_eq!(j.target, "pcloud:photos");
    }

    #[test]
    fn rclone_conf_sections() {
        let text = "[pcloud]\ntype = pcloud\n[pcloud2]\ntype = s3\nendpoint = x\n";
        let v = parse_rclone_conf(text);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "pcloud");
        assert_eq!(v[1].repository, "rclone:pcloud2:");
    }

    #[test]
    fn option_pairs_skips_empty_secrets_and_keeps_free_options() {
        let input = VaultInput {
            storage: "sftp".into(),
            host: "example.com".into(),
            storage_password: String::new(),
            options: BTreeMap::from([
                ("key_file".to_string(), "/tmp/key".to_string()),
                ("pass".to_string(), String::new()),
            ]),
            ..Default::default()
        };
        let pairs: BTreeMap<String, String> = option_pairs(&input, "sftp", true)
            .into_iter()
            .collect();
        assert_eq!(pairs.get("host").map(String::as_str), Some("example.com"));
        assert_eq!(pairs.get("port").map(String::as_str), Some("22"));
        assert_eq!(pairs.get("key_file").map(String::as_str), Some("/tmp/key"));
        assert!(!pairs.contains_key("pass"));
    }

    #[test]
    fn option_pairs_keeps_empty_fields_when_updating() {
        let input = VaultInput {
            storage: "sftp".into(),
            host: "example.com".into(),
            storage_password: String::new(),
            ..Default::default()
        };
        let pairs: BTreeMap<String, String> =
            option_pairs(&input, "sftp", false).into_iter().collect();
        assert_eq!(pairs.get("pass").map(String::as_str), Some(""));
    }

    #[test]
    fn custom_rclone_type_is_used() {
        let input = VaultInput {
            storage: "other".into(),
            rclone_type: "drive".into(),
            ..Default::default()
        };
        assert_eq!(input_kind(&input), "drive");
    }

    #[test]
    fn authorize_token_is_extracted() {
        let out = "NOTICE: waiting\nPaste the following into your remote machine --->\n{\"access_token\":\"abc\",\"token_type\":\"bearer\"}\n<---End paste\n";
        assert_eq!(
            extract_authorize_token(out).as_deref(),
            Some("{\"access_token\":\"abc\",\"token_type\":\"bearer\"}")
        );
        assert_eq!(extract_authorize_token("kein token"), None);
    }

    #[test]
    fn secret_detection_keeps_identifiers_visible() {
        for key in ["host", "user", "account", "access_key_id", "client_id", "key_file"] {
            assert!(!looks_secret(key), "{} sollte sichtbar sein", key);
        }
        for key in [
            "pass",
            "password",
            "secret_access_key",
            "key",
            "token",
            "client_secret",
            "bearer_token",
            "sse_customer_key",
        ] {
            assert!(looks_secret(key), "{} sollte verdeckt sein", key);
        }
    }
}
