# backup-status

Verwaltung für **Backup (restic)** und **Sync (rclone)** – mit Oberfläche oder
rein über die Konfigurationsdatei. Der Ablauf ist an Replicaro angelehnt:
zuerst ein **Ziel** (Speicherort) anlegen, danach einen Backup- oder
Sync-Auftrag darauf. Die Oberfläche übersetzt das in restic, rclone und cron –
und liest vorhandene restic-/rclone-/cron-Konfigurationen wieder ein.

- **Ziele**: lokaler Ordner, vorhandenes rclone-Remote (z. B. pCloud), S3,
  SFTP, WebDAV oder Backblaze B2. Ein Ziel enthält **kein restic-Passwort** und
  kann von Backup- und Sync-Aufträgen verwendet werden.
- **Sicherungsaufträge** mit restic: eine oder mehrere Quellen, ein Ziel, das
  restic-Passwort, Aufbewahrung und Ausschlüsse
- **Sync** mit rclone: `sync` (Ziel angleichen) oder `copy` (nichts löschen),
  optional mit Sicherungsordner für gelöschte Dateien
- **Wiederherstellen**: Snapshot und Ziel wählen, Dateien ansehen, einzeln
  oder komplett zurückholen – inklusive Probelauf
- **Verlauf**: eine Datei über alle Snapshots suchen und je Datei die passende
  Version auswählen
- **Prüfen und Aufräumen**: `restic check` (optional mit Datenprüfung) und
  `restic prune` direkt aus der Oberfläche oder per CLI, `restic init` für neue
  Repositories
- **Zeitpläne als cron** (Standard) oder systemd-Timer; die Crontab wird
  gelesen und der markierte `backup-status`-Block verwaltet
- **Import**: rclone-Remotes, fremde restic-/rclone-Cronzeilen und
  systemd-Timer werden erkannt und können als deaktivierte Ziele/Aufträge
  übernommen werden
- Funktioniert vollständig **ohne Oberfläche** (`backup-status run …`)

## Konfiguration

```
~/.config/backup-status/config.toml
```

Beim ersten Start wird die Datei aus einer vorhandenen Installation erzeugt
(`~/.config/restic/sources.txt`, `pcloud`-Remote, `~/media`). Danach ist sie die
einzige Quelle der Wahrheit.

```toml
[settings]
max_restic_h = 48          # Wächter: Alarm, wenn Backup älter
max_sync_h = 18
watchdog_enabled = true
watchdog_schedule = "1h"
watchdog_startup = "10min"
disable_legacy = true      # alte systemd-Units beim Anwenden abschalten
scheduler = "cron"         # cron (Standard) oder systemd

[[target]]
id = "pcloud"
name = "pCloud"            # Anzeigename
enabled = true
storage = "pcloud"         # Backend-Typ aus rclone
location = "pcloud:"       # rclone-Remote
repository = "rclone:pcloud:"
sync_target = "pcloud:"
rclone_remote = "pcloud"

[[restic]]
id = "dokumente"
name = "Dokumente & Code"
enabled = true
targets = ["pcloud"]       # Ziel = rclone-Remote
target_path = "backups/restic"
password_file = "/home/glanzel/.config/backup-status/secrets/restic-dokumente.pass"
paths = ["/home/glanzel/dok", "/var/code"]
exclude_file = "/home/glanzel/.config/restic/exclude.txt"
exclude = []
keep_last = 10             # oder keep_daily/keep_weekly/keep_monthly/keep_yearly
schedule = "12h"           # systemd-Rückfall
schedule_cron = "0 */12 * * *"
timeout = "12h"
tags = ["scheduled"]
host = "glanzen2"
one_file_system = true
exclude_caches = true

[[sync]]
id = "medien"
name = "Musik & Medien"
enabled = true
source = "/home/glanzel/media"
target_id = "pcloud"       # Ziel-Kennung
target_path = "media"
target = "pcloud:media"    # wird aus Ziel + Pfad berechnet
mode = "sync"              # oder "copy"
schedule = "6h"            # systemd-Rückfall
schedule_cron = "0 */6 * * *"
timeout = "24h"
backup_dir = ".deleted/{timestamp}"
exclude = [".deleted/**"]
transfers = 4
checkers = 8
```

Altbestände mit `repository`/`password_file` direkt am Backup-Job werden beim
Laden automatisch migriert: Aus `pcloud:backups/restic` wird das Ziel `pcloud`
plus `target_path = "backups/restic"`. Das restic-Passwort bleibt am Auftrag.
Alte Sync-Ziele werden genauso zu Ziel + Pfad. Die alten Felder bleiben lesbar.

**Ziele sind rclone-Remotes.** Die Zielliste wird bei jedem Laden aus der
rclone-Konfiguration gelesen (`rclone config dump`); neue S3-/SFTP-/WebDAV-/B2-
Ziele werden über `rclone config create` direkt in die rclone-Konfiguration
geschrieben. pCloud & Co. richtest du einmal mit `rclone config` ein – danach
erscheinen sie automatisch als Ziel. Die Zugangsdaten bleiben in
`~/.config/rclone/rclone.conf`.

Für restic wird daraus `repository = rclone:<remote>:<pfad>`, für Sync
`target = <remote>:<pfad>`. Lokale Ziele bleiben normale Pfade. Dadurch kann
dieselbe Zielliste für beide Auftragsarten verwendet werden. Für Backup und
Sync bitte unterschiedliche Pfade im Ziel verwenden, damit rclone keine
restic-Repository-Dateien abgleicht.

Bestehende native restic-Repositories (z. B. `s3:…` oder `sftp:…`) bleiben
unverändert und funktionieren weiter.

Mehrere `[[target]]`, `[[restic]]`- und `[[sync]]`-Blöcke sind erlaubt – jeder
Job bekommt eigenes Log und eigene Kennung. Ein Restic-Job darf mehrere
`paths` haben; sie landen gemeinsam in einem Snapshot (wie in der
übernommenen Altinstallation mit `/home/glanzel/dok` und `/var/code`). Bei
mehreren `targets` wird derselbe Auftrag für jedes Ziel getrennt ausgeführt
und meldet jedes Ergebnis separat. Wer getrennte Einträge und getrennte
Snapshot-Verläufe möchte, legt dafür zwei Jobs an.

## Ohne Oberfläche

```bash
backup-status list                          # konfigurierte Ziele und Jobs
backup-status config                        # vollständige Konfiguration als JSON
backup-status add-path dokumente ~/fotos    # Ordner hinzufügen (landet in der TOML)
backup-status run restic dokumente          # Backup jetzt
backup-status run sync medien               # Sync jetzt
backup-status watchdog                      # Wächter einmal prüfen
backup-status apply                         # cron-Block schreiben (oder systemd-Timer)
backup-status cron-print                    # geplante cron-Zeilen anzeigen
backup-status cron-read                     # Crontab lesen (JSON)
backup-status cron-clear                    # backup-status-Block aus der Crontab entfernen
backup-status disable-legacy                # restic-backup/media-sync/backup-watchdog abschalten
backup-status status [--full]               # Status als JSON
backup-status snapshots dokumente
backup-status ls dokumente latest /home/glanzel/dok
backup-status search dokumente latest rechnung.pdf
backup-status history dokumente 'Rechnung*'      # Verlauf über alle Snapshots
backup-status check dokumente [--read-data]      # Repository prüfen
backup-status prune dokumente                    # nicht benötigte Daten entfernen
backup-status init dokumente                     # Repository anlegen
backup-status restore dokumente latest ~/wiederhergestellt --include /home/glanzel/dok/Steuer
```

`run`, `restore`, `check`, `prune` und `init` schreiben nach
`~/.local/state/backup-status/logs/`. `status` ist das, was auch die Oberfläche
nutzt; der Verlauf wird aus diesen Logs aufgebaut, bei einer übernommenen
Altinstallation zusätzlich aus `~/.local/state/restic/backup.log` und
`~/.local/state/media-sync/sync.log`.

## Migration

rclone-Remotes erscheinen **immer automatisch** als Ziele – dafür ist keine
Migration nötig. `backup-status migrate` (oder **Migration** in der
Oberfläche) übernimmt zusätzlich:

- alte Ziel-/Repository-Pfade als `target_path` der Aufträge,
- fremde restic-/rclone-Zeilen aus der Crontab und erkannte systemd-Zeitpläne
  als deaktivierte Aufträge,
- **native restic-Repositories** (`s3:…`, `sftp:…`, `b2:…`, `azure:…`, …)
  auf rclone um: Die Migration **legt dafür ein rclone-Remote an**
  (`restic-<job>`), mit `env_auth` für S3/B2/Azure/GCS/Swift bzw. Host/User
  für SFTP. Danach wird mit `restic snapshots` geprüft, ob das Repository über
  rclone lesbar ist. Wenn Zugangsdaten fehlen, bleibt der Auftrag native, das
  Remote bleibt angelegt und die Migration meldet einen Hinweis. Lokale Pfade
  bleiben lokal.

Die Migration ist idempotent und schreibt nur Standard-Komponenten:

- restic-Repositories bleiben normale restic-Repositories,
- Ziele bleiben normale rclone-Remotes,
- Zeitpläne bleiben normale cron-Einträge.

**Kein Lock-in:** Wenn backup-status später nicht mehr verwendet wird,
funktionieren restic, rclone und cron unverändert weiter. Es gibt keine
proprietäre Datenbank und kein Backsync.

## Oberfläche

Sechs Bereiche: **Übersicht**, **Schützen**, **Sync**, **Wiederherstellen**,
**Verlauf**, **Einstellungen**. Aufbau wie bei Replicaro: Top-Navigation,
linke Zeitleiste mit den letzten Läufen, Hero-Zeile mit Kennzahlen und
Filter-Reitern, darunter flache Listen. Der Bereich **Schützen** trennt
Sicherungsaufträge und Ziele; die Sync-Seite verwendet dieselbe Zielliste.

- **Ziel**: Das sind die rclone-Remotes (z. B. `pcloud`). Sie werden aus der
  rclone-Konfiguration gelesen. Neue S3/SFTP/WebDAV/B2-Remotes werden über
  `rclone config create` dorthin geschrieben; pCloud & Co. einmal mit
  `rclone config` einrichten. Lokale Ordner sind ebenfalls möglich. Ziele
  speichern kein restic-Passwort.
- **Sicherungsauftrag** anlegen: Quellen sammeln, Ziel und Pfad im Ziel wählen,
  restic-Passwort setzen (neu oder vorhandene Passwortdatei), Zeitplan
  (Vorgaben oder eigener Cron-Ausdruck) und Aufbewahrung festlegen.
- **Sync-Auftrag**: Quelle, Ziel und Pfad im Ziel aus derselben Zielliste
  wählen; kein restic-Passwort nötig.
- **Migration**: rclone-Ziele, alte Pfade sowie fremde restic-/rclone-
  Cronzeilen werden übernommen; importierte Aufträge sind zunächst deaktiviert.
- Läufe per Hand starten und wieder abbrechen. Abbrechen stoppt bei
  systemd-Timern `systemctl stop`, sonst die Prozessgruppe – auch bei Läufen,
  die cron gestartet hat.
- Wiederherstellen: Snapshot und Ziel wählen, im Snapshot browsen oder nach
  Dateien suchen, Zielordner wählen, optional Probelauf
- Verlauf: Datei über alle Snapshots suchen, je Treffer eine Version wählen und
  mehrere Dateien gesammelt wiederherstellen
- Einstellungen: Wächter-Schwellen, cron/systemd wählen, Zeitpläne anwenden,
  Crontab einlesen, alte Units abschalten

Die Oberfläche liest und schreibt die Konfiguration. Wer die TOML direkt
bearbeitet, bekommt dieselben Ergebnisse.

## Zeitpläne: cron oder systemd

Standard ist **cron**. `backup-status apply` schreibt einen markierten Block in
die Benutzer-Crontab; eigene Zeilen bleiben unangetastet:

```cron
# >>> backup-status >>>
# backup-status:restic:dokumente Dokumente & Code
0 */12 * * * /home/u/.local/bin/backup-status run restic dokumente >/dev/null 2>&1
# backup-status:sync:medien Musik & Medien
0 */6 * * * /home/u/.local/bin/backup-status run sync medien >/dev/null 2>&1
# backup-status:watchdog:main Wächter
0 */1 * * * /home/u/.local/bin/backup-status run watchdog >/dev/null 2>&1
# <<< backup-status <<<
```

Beim Umschalten auf cron werden die eigenen systemd-Timer und die alten
`restic-backup`/`media-sync`/`backup-watchdog`-Timer abgeschaltet, damit nichts
doppelt läuft. Umgekehrt entfernt `apply` mit `scheduler = "systemd"` den
cron-Block und erzeugt wieder:

```
~/.config/systemd/user/backup-status-restic-<id>.{service,timer}
~/.config/systemd/user/backup-status-sync-<id>.{service,timer}
~/.config/systemd/user/backup-status-watchdog.{service,timer}
```

Der Wächter schreibt Alarm nach `~/.local/state/backup-status/ALARM.txt` und
schickt `notify-send`. Laufende Prozesse werden über PID-Dateien unter
`~/.local/state/backup-status/runs/` erkannt; so sieht die Oberfläche auch
Läufe, die cron gestartet hat.

Bei systemd werden die Cron-Zeitpläne als gültige Intervalle abgebildet
(`1h`, `24h`, `7d` …). Für exakte Uhrzeiten ist cron der genauere Weg.

## Bauen

```bash
cargo build --release
cp target/release/backup-status ~/.local/bin/
```

Benötigt `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libsoup-3.0-dev` zum Bauen,
`restic`, `rclone`, `crontab` (bzw. `systemctl` bei systemd-Timern) und
`zenity` (Ordnerauswahl) im Betrieb.

## Aufbau

| Datei | Zweck |
|---|---|
| `src/config.rs` | TOML laden/speichern, Ziele, Vorgaben, Validierung |
| `src/vault.rs` | Ziele anlegen, rclone-Dateien, Import |
| `src/schedule.rs` | Cron-Ausdrücke, Vorgaben und Beschriftungen |
| `src/cron.rs` | Crontab-Block schreiben und wieder lesen |
| `src/exec.rs` | Kommandos mit Timeout und Prozessgruppe, Logs, PID-Dateien |
| `src/runner.rs` | restic/rclone aufrufen, Wächter, Restore |
| `src/status.rs` | Status für Oberfläche und CLI (mit Cache) |
| `src/units.rs` | systemd-Units aus der Konfiguration erzeugen |
| `src/main.rs` | Tauri-Commands und CLI |
| `ui/index.html` | Oberfläche (HTML/CSS/JS, kein Bundler) |

Fenster startet unsichtbar und zeigt sich nach dem ersten Render;
`WEBKIT_DISABLE_DMABUF_RENDERER=1` verhindert weiße Flächen auf NVIDIA/X11.
