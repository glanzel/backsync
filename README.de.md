# Backsync

**Backsync** verwaltet **Backups mit [restic](https://restic.net/)** und
**Syncs mit [rclone](https://rclone.org/)** – über ein Fenster oder rein über
eine TOML-Konfigurationsdatei. Der Ablauf ist an Replicaro angelehnt: zuerst
ein **Ziel** (Speicherort) anlegen, danach einen Backup- oder Sync-Auftrag
darauf. Das Fenster übersetzt das in restic, rclone und cron – und liest
vorhandene restic-/rclone-/cron-Konfigurationen wieder ein.

*English version: [README.md](README.md)*

## Was es kann (kurz)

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
- **Prüfen und Aufräumen**: `restic check` (optional mit Datenprüfung),
  `restic prune` und `restic init` für neue Repositories
- **Zeitpläne als cron** (Standard) oder systemd-Timer; die Crontab wird
  gelesen und der markierte `backsync`-Block verwaltet
- **Import**: rclone-Remotes, fremde restic-/rclone-Cronzeilen und
  systemd-Timer werden erkannt und können als deaktivierte Ziele/Aufträge
  übernommen werden
- **Tray-Symbol** mit Schnellzugriff; die Installation richtet den Autostart ein
- Funktioniert vollständig **ohne Oberfläche** (`backsync run …`)

## Download und Installation

Ein Distributionspaket gibt es noch nicht. Ein fertiges Linux-x86_64-Binary
liegt in [`dist/`](dist/), alternativ wird Backsync aus dem Quellcode gebaut.

### 1. Voraussetzungen

Rust (über [rustup](https://rustup.rs/)) und die GTK-/WebKit-Entwicklungspakete:

```bash
sudo apt install build-essential pkg-config \
  libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
  libayatana-appindicator3-dev
```

Die Werkzeuge, die Backsync zur Laufzeit aufruft:

```bash
sudo apt install restic rclone cron zenity \
  libayatana-appindicator3-1              # Tray-Symbol; zenity nur für die Ordnerauswahl
```

### 2. Bauen und installieren

Der Installer baut Backsync, kopiert es nach `~/.local/bin/backsync` und
richtet Menüeintrag, Tray-Autostart, Symbol und Zeitpläne ein:

```bash
git clone https://github.com/glanzel/backsync.git
cd backsync

./install.sh
```

Oder direkt mit dem hinterlegten Binary:

```bash
./dist/backsync-linux-x86_64 install
```

Nur das Binary kopieren:

```bash
cargo build --release
mkdir -p ~/.local/bin
cp target/release/backsync ~/.local/bin/
```

`~/.local/bin` muss im `PATH` liegen. Erst `backsync install` verdrahtet den
Tray-Autostart; reines Kopieren des Binaries genügt dafür nicht.

### 3. Erster Start

```bash
backsync              # öffnet das Fenster
backsync list         # oder direkt die CLI nutzen
```

Beim ersten Start schreibt Backsync seine Konfiguration nach
`~/.config/backsync/config.toml`. Existiert eine ältere restic-Installation
(`~/.config/restic/sources.txt`, ein `pcloud`-Remote, `~/media`), wird die
Startkonfiguration daraus erzeugt; danach ist die TOML-Datei die einzige
Quelle der Wahrheit.

Damit Backups und Syncs nach Zeitplan laufen, einmalig den Zeitplan anwenden:

```bash
backsync apply        # schreibt den cron-Block (oder systemd-Timer)
```

## Was es kann (ausführlich)

### Ziele (Speicherorte)

Ziele liegen **ausschließlich in rclone**. Die Zielliste wird bei jedem Laden
aus der rclone-Konfiguration gelesen (`rclone config dump`). Die Oberfläche
liest dabei nicht nur die Namen, sondern alle Optionen des Remotes. Neue Ziele
und Änderungen an Verbindungsdaten schreibt sie über `rclone config
create`/`update` direkt nach `~/.config/rclone/rclone.conf` – ein manuelles
`rclone config` ist nicht nötig. Unterstützt werden lokale Ordner (als
rclone-`alias`), S3, SFTP, WebDAV, Backblaze B2, pCloud (Anmeldung im Browser
oder Token) sowie beliebige weitere rclone-Backends über Typ- und
Options-Editor. Passwörter und Tokens werden über `rclone reveal` entschlüsselt
und als Passwortfeld mit Anzeigen-Schaltfläche dargestellt; beim Speichern legt
rclone sie wieder verdeckt ab.

Für restic wird daraus `repository = rclone:<remote>:<pfad>`, für Sync
`target = <remote>:<pfad>`. Dadurch steht dieselbe Zielliste für beide
Auftragsarten zur Verfügung. Für Backup und Sync bitte unterschiedliche Pfade
im Ziel verwenden, damit rclone keine restic-Repository-Dateien abgleicht.

In der TOML stehen nur Aufträge. `repository`, `sync_target`, `rclone_remote`
und `location` werden beim Laden aus rclone berechnet; `repository`/`target`
eines Auftrags ergeben sich aus Ziel + `target_path`. Der Name des
rclone-Remotes ist zugleich der Anzeigename. Löschen in der Oberfläche entfernt
das Ziel aus Backsync und aus rclone; die Daten auf dem Ziel bleiben erhalten.

Bestehende native restic-Repositories (z. B. `s3:…` oder `sftp:…`) bleiben am
Auftrag und funktionieren weiter.

### Sicherungsaufträge mit restic

Jeder `[[restic]]`-Job beschreibt ein Backup: Quellen (mehrere Pfade landen
gemeinsam in einem Snapshot), Ziel und Zielpfad, die restic-Passwortdatei,
Ausschlüsse und die Aufbewahrung (`keep_last` oder
`keep_daily`/`keep_weekly`/`keep_monthly`/`keep_yearly`). Backsync ruft
`restic backup` mit den Pfaden und Flags (`one_file_system`,
`exclude_caches`, Tags, Host) auf und danach `restic forget` mit der
Aufbewahrungsregel. Bei mehreren `targets` wird derselbe Auftrag für jedes Ziel
getrennt ausgeführt und meldet jedes Ergebnis separat.

### Sync mit rclone

Jeder `[[sync]]`-Job kopiert ein Verzeichnis auf einen Zielpfad.
`mode = "sync"` gleicht das Ziel an die Quelle an (Löschungen werden
übernommen), `mode = "copy"` fügt nur hinzu und aktualisiert, löscht aber nie.
Mit gesetztem `backup_dir` wandern Dateien, die `sync` entfernen würde, in
einen Ordner mit Zeitstempel, statt verloren zu gehen. Ausschlüsse, Anzahl der
Transfers/Checker und zusätzliche rclone-Flags lassen sich pro Job setzen.

Mit `watch = true` (Standard) läuft zusätzlich ein inotify-Wächter für den Job.
Er richtet den rekursiven Watch zuerst ein, macht einen vollständigen
Startabgleich und löst danach einen weiteren Sync aus, sobald Änderungen für
`watch_debounce` ruhig waren. Änderungen während eines laufenden Syncs lösen den
nächsten Lauf aus. Kann inotify den Watch nicht anlegen (meist `ENOSPC` wegen
des Watch-Limits), zeigt Backsync eine Desktop-Meldung mit dem aktuellen Wert
von `fs.inotify.max_user_watches` und folgt `watch_fallback`:

- `cron` (Standard): der normale cron-/systemd-Zeitplan bleibt als Rückfall
- `interval`: der Wächterprozess bleibt aktiv und synct im alten `schedule`-Intervall
- `none`: beenden, kein Rückfall

Fanotify wird nicht verwendet, weil es normalerweise root bzw. `CAP_SYS_ADMIN`
benötigt. Ein ganzes Dateisystem lässt sich über `source = "/"` beobachten,
braucht aber in der Regel ein deutlich höheres inotify-Limit; alternativ
`watch = false` setzen und nur den cron-/systemd-Zeitplan nutzen.
Ausgeschlossene Pfade können weiterhin Ereignisse auslösen; rclone filtert sie
normal.

### Wiederherstellen

Job und Snapshot wählen und den Dateibaum durchsuchen – oder innerhalb des
Snapshots nach Dateien suchen. Alles oder nur ausgewählte Pfade
wiederherstellen, in einen beliebigen Zielordner, mit oder ohne Probelauf.
Wiederherstellungen laufen im Hintergrund und melden ihren Fortschritt im Log.

### Dateiverlauf

Die Verlaufsansicht sucht einen Dateinamen oder ein Muster über **alle**
Snapshots eines Jobs. Zu jedem Treffer werden die vorhandenen Versionen
angezeigt, sodass sich die Datei aus dem richtigen Zeitpunkt zurückholen lässt
– einzeln oder mehrere Dateien gesammelt.

### Prüfen, Aufräumen, Anlegen

- `check` prüft die Struktur des Repositories (`--read-data` liest zusätzlich
  alle Daten neu)
- `prune` entfernt nicht mehr referenzierte Daten nach der Aufbewahrung
- `init` legt ein neues Repository mit den Einstellungen des Jobs an

Alle drei sind in der Oberfläche und per CLI verfügbar.

### Migration und Import

rclone-Remotes erscheinen **immer automatisch** als Ziele – dafür ist keine
Migration nötig. `backsync migrate` (oder **Migration** in der Oberfläche)
übernimmt zusätzlich:

- alte Ziel-/Repository-Pfade als `target_path` der Aufträge,
- fremde restic-/rclone-Zeilen aus der Crontab und erkannte systemd-Zeitpläne
  als deaktivierte Aufträge,
- **native restic-Repositories** (`s3:…`, `sftp:…`, `b2:…`, `azure:…`, …) auf
  rclone um: Die Migration **legt dafür ein rclone-Remote an**
  (`restic-<job>`), mit `env_auth` für S3/B2/Azure/GCS/Swift bzw. Host/User
  für SFTP. Danach wird mit `restic snapshots` geprüft, ob das Repository über
  rclone lesbar ist. Wenn Zugangsdaten fehlen, bleibt der Auftrag native, das
  Remote bleibt angelegt und die Migration meldet einen Hinweis. Lokale Pfade
  bleiben lokal.

Die Migration ist idempotent und schreibt nur Standard-Komponenten:
restic-Repositories bleiben normale restic-Repositories, Ziele bleiben normale
rclone-Remotes, Zeitpläne bleiben normale cron-Einträge. Es gibt keinen
Lock-in – wenn Backsync später nicht mehr verwendet wird, funktionieren
restic, rclone und cron unverändert weiter.

### Wächter

Der Wächter vergleicht den letzten erfolgreichen Lauf jedes Jobs mit den
konfigurierten Grenzen (`max_restic_h`, `max_sync_h`). Ist ein Job zu alt,
schreibt er eine Alarmdatei (`ALARM.txt` im State-Verzeichnis) und schickt eine
Desktop-Benachrichtigung über `notify-send`. Er läuft als Teil des Zeitplans
und braucht keinen dauerhaften Prozess.

### Zeitpläne: cron oder systemd

Standard ist **cron**. `backsync apply` schreibt einen markierten Block in die
Benutzer-Crontab; eigene Zeilen bleiben unangetastet:

```cron
# >>> backsync >>>
# backsync:restic:dokumente Dokumente & Code
0 */12 * * * /home/u/.local/bin/backsync run restic dokumente >/dev/null 2>&1
# backsync:sync:medien Musik & Medien
0 */6 * * * /home/u/.local/bin/backsync run sync medien >/dev/null 2>&1
# backsync:watchdog:main Wächter
0 */1 * * * /home/u/.local/bin/backsync run watchdog >/dev/null 2>&1
# <<< backsync <<<
```

Beim Umschalten auf cron werden die eigenen systemd-Timer und die alten
`restic-backup`/`media-sync`/`backup-watchdog`-Timer abgeschaltet, damit nichts
doppelt läuft. Umgekehrt entfernt `apply` mit `scheduler = "systemd"` den
cron-Block und erzeugt wieder:

```
~/.config/systemd/user/backsync-restic-<id>.{service,timer}
~/.config/systemd/user/backsync-sync-<id>.{service,timer}
~/.config/systemd/user/backsync-watchdog.{service,timer}
```

Laufende Prozesse werden über PID-Dateien unter
`~/.local/state/backsync/runs/` erkannt; so sieht die Oberfläche auch Läufe,
die cron gestartet hat.

Bei systemd werden die Cron-Zeitpläne als gültige Intervalle abgebildet
(`1h`, `24h`, `7d` …). Für exakte Uhrzeiten ist cron der genauere Weg.

### Oberfläche

Sechs Bereiche: **Übersicht**, **Jobs**, **Ziele**, **Wiederherstellen**,
**Verlauf**, **Einstellungen** – mit Top-Navigation, Zeitleiste der letzten
Läufe, Kennzahlen in der Kopfzeile und Filter-Reitern. Die **Übersicht** zeigt
eine kompakte, schreibgeschützte Liste aller Jobs. Bearbeitet wird unter
**Jobs**: Die Reiter filtern nach Alle, Backups und Sync; „Neues Backup“ und
„Neuer Sync“ öffnen denselben Aufbau mit gemeinsamen Feldern (Name, Quelle,
Ziel, Pfad, Zeitplan, Ausschlüsse) und nur typspezifischen Ergänzungen. Ziele
werden ausschließlich unter **Ziele** verwaltet. Die Oberfläche fragt den
Status nicht im Takt ab:
Konfiguration, rclone-Konfiguration und Zustandsordner werden per inotify
beobachtet. Läufe werden über ihre PID-Dateien erkannt; nur solange ein Lauf
aktiv ist, wird der Fortschritt alle 10 Sekunden aktualisiert. Dadurch bleibt
der Leerlaufverbrauch praktisch bei null, ohne die Logdateien dauerhaft zu
beobachten.

- **Ziel**: Das sind die rclone-Remotes (z. B. `pcloud`). Die Oberfläche liest
  Name, Typ und alle Optionen aus der rclone-Konfiguration und schreibt
  Änderungen über `rclone config create`/`update` zurück. Neue Ziele für
  lokale Ordner, S3, SFTP, WebDAV, B2, pCloud und beliebige andere Backends
  lassen sich direkt anlegen; OAuth-Backends melden sich auf Wunsch im Browser
  an. Ein manuelles `rclone config` ist nicht nötig. Passwörter und Tokens
  stehen als Passwortfeld mit Anzeigen-Schaltfläche bereit; rclone legt sie
  beim Speichern wieder verdeckt ab. Ziele speichern kein restic-Passwort.
- **Sicherungsauftrag** anlegen: unter **Jobs** über „Neues Backup“ Quellen
  sammeln, Ziel und Pfad im Ziel wählen (die vorhandenen Ordner im Ziel werden
  zum Auswählen angezeigt), restic-Passwort setzen (neu oder vorhandene
  Passwortdatei), Zeitplan (Vorgaben oder eigener Cron-Ausdruck) und
  Aufbewahrung festlegen.
- **Sync-Auftrag**: unter **Jobs** über „Neuer Sync“ Quelle, Ziel und Pfad im
  Ziel aus derselben Zielliste wählen; vorhandene Ordner im Ziel lassen sich
  durchsuchen. Bereits von anderen Aufträgen genutzte Ordner werden markiert.
  Kein restic-Passwort nötig.
- **Migration**: rclone-Ziele, alte Pfade sowie fremde restic-/rclone-
  Cronzeilen werden übernommen; importierte Aufträge sind zunächst deaktiviert.
- Läufe per Hand starten und wieder abbrechen. Abbrechen stoppt bei
  systemd-Timern `systemctl stop`, sonst die Prozessgruppe – auch bei Läufen,
  die cron gestartet hat.
- Wiederherstellen: Snapshot und Ziel wählen, im Snapshot browsen oder nach
  Dateien suchen, Zielordner wählen, optional Probelauf.
- Verlauf: Datei über alle Snapshots suchen, je Treffer eine Version wählen und
  mehrere Dateien gesammelt wiederherstellen.
- Einstellungen: Wächter-Schwellen, cron/systemd wählen, Zeitpläne anwenden,
  Crontab einlesen, alte Units abschalten.

Die Oberfläche liest und schreibt die Konfiguration. Wer die TOML direkt
bearbeitet, bekommt dieselben Ergebnisse.

## Konfiguration

```
~/.config/backsync/config.toml
```

```toml
[settings]
max_restic_h = 48          # Wächter: Alarm, wenn Backup älter
max_sync_h = 18
watchdog_enabled = true
watchdog_schedule = "1h"
watchdog_startup = "10min"
disable_legacy = true      # alte systemd-Units beim Anwenden abschalten
scheduler = "cron"         # cron (Standard) oder systemd

[[restic]]
id = "dokumente"
name = "Dokumente & Code"
enabled = true
targets = ["pcloud"]       # vorhandenes rclone-Remote
target_path = "backups/restic"
password_file = "/home/glanzel/.config/backsync/secrets/restic-dokumente.pass"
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
watch = true               # inotify-Wächter
watch_debounce = "5s"      # Ruhezeit vor einem Sync
watch_fallback = "cron"    # cron | interval | none
schedule = "6h"            # systemd-Rückfall
schedule_cron = "0 */6 * * *"
timeout = "24h"
backup_dir = ".deleted/{timestamp}"
exclude = [".deleted/**"]
transfers = 4
checkers = 8
```

Ein Auftrag kann sein Repository auch direkt über `repository` und
`password_file` benennen, statt ein Ziel zu verwenden. Native Repositories wie
`rclone:pcloud:…`, `s3:…` oder `sftp:…` nutzen diese Form; der Auftrag läuft
dann gegen dieses feste Repository.

Mehrere `[[restic]]`- und `[[sync]]`-Blöcke sind erlaubt – jeder Job bekommt
eigenes Log und eigene Kennung. Ein Restic-Job darf mehrere `paths` haben; sie
landen gemeinsam in einem Snapshot. Wer getrennte Einträge und getrennte
Snapshot-Verläufe möchte, legt dafür zwei Jobs an.

## Kommandozeile

```
backsync                                    # Oberfläche starten
backsync --tray                             # nur das Tray-Symbol starten
backsync install                            # Binary, Menü, Tray-Autostart und Zeitplan einrichten
backsync install --no-autostart --no-start  # ohne Login-Start / sofortiges Tray
backsync uninstall                          # Autostart, Menü, Symbol und Zeitpläne entfernen
backsync version                            # Version anzeigen
backsync list                               # konfigurierte Ziele und Jobs
backsync config                             # vollständige Konfiguration als JSON
backsync add-path dokumente ~/fotos         # Ordner hinzufügen (landet in der TOML)
backsync run restic dokumente               # Backup jetzt
backsync run sync medien                    # Sync jetzt
backsync watch sync medien                  # inotify-Wächter im Vordergrund
backsync run watchdog                       # Wächter einmal prüfen
backsync watchdog                           # dasselbe, kurze Form
backsync apply                              # cron-Block schreiben (oder systemd-Timer)
backsync cron-print                         # geplante cron-Zeilen als JSON
backsync cron-read                          # Crontab als JSON lesen
backsync cron-clear                         # backsync-Block aus der Crontab entfernen
backsync scan                               # Kandidaten aus rclone/cron/systemd
backsync import                             # Kandidaten übernehmen
backsync migrate                            # alles importieren (rclone/cron/systemd)
backsync disable-legacy                     # alte Units abschalten
backsync status [--full]                    # Status als JSON
backsync snapshots dokumente
backsync ls dokumente latest /home/glanzel/dok
backsync search dokumente latest rechnung.pdf
backsync history dokumente 'Rechnung*'       # Verlauf über alle Snapshots
backsync check dokumente [--read-data]      # Repository prüfen
backsync prune dokumente                    # nicht benötigte Daten entfernen
backsync init dokumente                     # Repository anlegen
backsync restore dokumente latest ~/wiederhergestellt --include /home/glanzel/dok/Steuer
```

`run`, `restore`, `check`, `prune` und `init` schreiben nach
`~/.local/state/backsync/logs/`. `status` ist das, was auch die Oberfläche
nutzt; der Verlauf wird aus diesen Logs aufgebaut, bei einer übernommenen
Altinstallation zusätzlich aus `~/.local/state/restic/backup.log` und
`~/.local/state/media-sync/sync.log`.

Mit `BACKSYNC_RESTIC` lässt sich ein restic-Binary angeben, das nicht im `PATH`
liegt (die Einstellung `binary` in der TOML hat Vorrang).

## Tray und Autostart

Beim Start legt Backsync ein Symbol im System-Tray an (AppIndicator /
StatusNotifierItem). Das Menü bietet *Fenster öffnen*, *Backups jetzt starten*,
*Sync jetzt starten*, *Wächter prüfen* und *Beenden*. Das Schließen des Fensters
beendet die App nicht, sondern blendet sie nur aus; beendet wird über das
Tray-Menü. Ein zweiter Aufruf von `backsync` holt das laufende Fenster wieder
nach vorn, statt eine zweite Instanz zu starten.

`backsync install` richtet alles für den aktuellen Benutzer ein:

```
~/.local/bin/backsync
~/.local/share/applications/backsync.desktop
~/.config/autostart/backsync.desktop
~/.local/share/icons/hicolor/128x128/apps/backsync.png
~/.config/systemd/user/backsync-*.{service,timer}   # nur mit scheduler = "systemd"
```

Der Autostart startet `backsync --tray`, also nur das Symbol, ohne Fenster. Das
funktioniert über die XDG-Autostart-Spezifikation in GNOME, KDE, XFCE, Cinnamon,
MATE, LXQt und den meisten anderen Desktops. Unter Ubuntu ist die nötige
AppIndicator-Erweiterung bereits aktiv; bei Fedora/GNOME muss sie ggf. als
`gnome-shell-extension-appindicator` aktiviert werden.

`backsync install --no-autostart` lässt den Login-Start weg, `--no-start`
startet das Tray nach der Installation nicht sofort. `backsync uninstall`
entfernt Autostart, Menüeintrag, Symbol und Zeitpläne; Programm und
Konfiguration bleiben erhalten.

## systemd-Units

`backsync apply` erzeugt mit `scheduler = "systemd"` pro aktivem Job:

```
~/.config/systemd/user/backsync-restic-<id>.{service,timer}
~/.config/systemd/user/backsync-sync-<id>.{service,timer}
~/.config/systemd/user/backsync-sync-<id>-watch.service
~/.config/systemd/user/backsync-watchdog.{service,timer}
```

Der `-watch.service` wird für jeden aktiven Sync-Job mit `watch = true`
angelegt und startet `backsync watch sync <id>`. Er wird in beiden
Zeitplan-Modi verwendet; der cron-Block bzw. Timer bleibt als Rückfall
bestehen. Timer werden aktiviert (`enable --now`), Dienste laufen als `oneshot` mit
`Restart=on-failure`. Der Wächter schreibt den Alarm nach
`~/.local/state/backsync/ALARM.txt` und schickt `notify-send`. Nach einem
erfolgreichen Backup oder Sync stößt Backsync den Wächter einmal an, wenn eine
Alarmdatei existiert; ein alter Alarm verschwindet dadurch sofort statt erst
beim nächsten Zeitplan.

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
| `src/install.rs` | Menüeintrag, Tray-Autostart, Symbol, Benutzerinstallation |
| `src/main.rs` | Tauri-Commands, Tray, IPC und CLI |
| `ui/index.html` | Oberfläche (HTML/CSS/JS, kein Bundler) |
| `install.sh` | bauen und installieren in einem Schritt |
| `dist/` | fertiges Linux-x86_64-Binary samt Prüfsumme |

Das Fenster startet unsichtbar und zeigt sich nach dem ersten Render;
`WEBKIT_DISABLE_DMABUF_RENDERER=1` verhindert weiße Flächen auf NVIDIA/X11.
