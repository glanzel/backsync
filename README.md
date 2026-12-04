# Backsync

**Backsync** manages backups with [restic](https://restic.net/) and syncs with
[rclone](https://rclone.org/) – through a desktop window or purely from a TOML
configuration file. The workflow follows Replicaro: create a **target** (a
storage location) first, then a backup or sync job on top of it. The window
translates that into restic, rclone, and cron – and can read existing
restic/rclone/cron setups back in.

*Deutsche Fassung: [README.de.md](README.de.md)*

## What it does (short)

- **Targets**: a local folder, an existing rclone remote (e.g. pCloud), S3,
  SFTP, WebDAV, or Backblaze B2. A target holds no restic password and can be
  used by both backup and sync jobs.
- **Backup jobs with restic**: one or more sources, one target, the restic
  password, retention, and excludes
- **Syncs with rclone**: `sync` (make the target match) or `copy` (never
  delete), optionally with a trash folder for deleted files
- **Restore**: choose snapshot and target, inspect files, restore single files
  or whole trees – including a dry run
- **History**: search for a filename across all snapshots and pick the right
  version for each file
- **Verify and clean up**: `restic check` (optionally with data verification),
  `restic prune`, and `restic init` for new repositories
- **Schedules as cron** (default) or **systemd timers**; the crontab is read
  and the marked `backsync` block is managed
- **Import**: rclone remotes, foreign restic/rclone cron lines, and systemd
  timers are detected and can be adopted as disabled targets/jobs
- **Tray icon** with quick actions; the installer sets up login autostart
- Works completely **without the UI** (`backsync run …`)

## Download & install

There is no distro package yet. A prebuilt Linux x86_64 binary lives in
[`dist/`](dist/), and Backsync can also be built from source.

### 1. Prerequisites

Rust (via [rustup](https://rustup.rs/)) and the GTK/WebKit development headers:

```bash
sudo apt install build-essential pkg-config \
  libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
  libayatana-appindicator3-dev
```

The tools Backsync drives at runtime:

```bash
sudo apt install restic rclone cron zenity \
  libayatana-appindicator3-1              # tray icon; zenity only for the folder picker
```

### 2. Build and install

The installer builds Backsync, copies it to `~/.local/bin/backsync`, and sets up
the menu entry, tray autostart, icon, and schedules:

```bash
git clone https://github.com/glanzel/backsync.git
cd backsync

./install.sh
```

Or use the prebuilt binary directly:

```bash
./dist/backsync-linux-x86_64 install
```

If you only want the binary:

```bash
cargo build --release
mkdir -p ~/.local/bin
cp target/release/backsync ~/.local/bin/
```

Make sure `~/.local/bin` is on your `PATH`. `backsync install` is the step that
wires up the tray autostart; copying the binary alone does not.

### 3. First start

```bash
backsync              # opens the window
backsync list         # or use the CLI
```

On first start Backsync writes its configuration to
`~/.config/backsync/config.toml`. If an older restic setup is present
(`~/.config/restic/sources.txt`, a `pcloud` remote, `~/media`), the initial
configuration is seeded from it; after that the TOML file is the single source
of truth.

To run backups and syncs on a schedule, apply the schedule once:

```bash
backsync apply        # writes the cron block (or systemd timers)
```

## What it does (in detail)

### Targets (storage locations)

Targets live **exclusively in rclone**. Backsync reads the target list from the
rclone configuration on every load (`rclone config dump`). The UI reads not only
the names but every option of each remote. New targets and changes to
connection data are written back to `~/.config/rclone/rclone.conf` via
`rclone config create`/`update` – no manual `rclone config` needed. Local
folders (as rclone `alias`), S3, SFTP, WebDAV, Backblaze B2, pCloud (browser
login or token), and any other rclone backend can be configured through the
type and options editor. Passwords and tokens are decrypted via
`rclone reveal` and shown as password fields with a show button; rclone stores
them obscured again on save.

For restic this becomes `repository = rclone:<remote>:<path>`, for sync
`target = <remote>:<path>`. The same target list is available to both job types
– use different paths within a target for backups and syncs so that rclone does
not mirror restic repository files.

The TOML holds jobs only. `repository`, `sync_target`, `rclone_remote`, and
`location` are computed from rclone on load; a job's `repository`/`target`
follow from target + `target_path`. The rclone remote name is also the display
name. Deleting in the UI removes the target from Backsync and from rclone; the
data on the target is left untouched.

Existing native restic repositories (e.g. `s3:…` or `sftp:…`) stay on the job
and keep working.

### Backup jobs with restic

Each `[[restic]]` job describes one backup: sources (several paths can go into
one snapshot), a target and target path, the restic password file, excludes,
and a retention policy (`keep_last` or `keep_daily`/`keep_weekly`/
`keep_monthly`/`keep_yearly`). Backsync calls `restic backup` with the job's
paths and flags (`one_file_system`, `exclude_caches`, tags, host) and then
`restic forget` with the retention rule. With multiple `targets`, the same job
runs once per target and reports each result separately.

### Syncs with rclone

Each `[[sync]]` job copies one directory to a target path. `mode = "sync"`
mirrors the source (deletions on the target are propagated), `mode = "copy"`
only adds and updates files and never deletes anything. With `backup_dir` set,
files removed by `sync` are moved to a timestamped trash folder instead of
being lost. Excludes, transfer/checker counts, and extra rclone flags can be set
per job.

With `watch = true` (the default) Backsync also runs an inotify watcher for the
job. It installs the recursive watch first, runs one full reconciliation, and
then triggers another sync after changes have been quiet for `watch_debounce`.
Changes that arrive during a running sync trigger the next run. If inotify
cannot add the watch (usually `ENOSPC` because of the watch limit), Backsync
shows a desktop notification with the current
`fs.inotify.max_user_watches` value and follows `watch_fallback`:

- `cron` (default): keep the normal cron/systemd schedule as fallback
- `interval`: stay in the watcher process and sync with the old `schedule` interval
- `none`: exit without a fallback

Fanotify is not used because it normally requires root or `CAP_SYS_ADMIN`.
Watching a whole filesystem is possible by using `/` as `source`, but it will
usually require a much higher inotify watch limit; alternatively set
`watch = false` and rely on the cron/systemd schedule only. Excluded paths can
still produce events; rclone filters them normally.

### Restore

Pick a job and a snapshot, browse its file tree – or search inside the
snapshot. Restore everything or only selected paths, to any target directory,
with or without a dry run. Restores run in the background and report their
progress in the log.

### File history

The history view searches a filename or pattern across **all** snapshots of a
job. For every match it shows the available versions, so you can restore the
version from the right point in time – for one file or several files at once.

### Verify, prune, initialize

- `check` verifies the repository structure (`--read-data` also re-reads all
  data)
- `prune` removes unreferenced data after retention
- `init` creates a new repository with the job's settings

All three are available from the UI and the CLI.

### Migration and import

rclone remotes always show up as targets automatically – no migration needed.
`backsync migrate` (or **Migration** in the UI) additionally adopts:

- old target/repository paths as the jobs' `target_path`,
- foreign restic/rclone lines from the crontab and detected systemd schedules
  as disabled jobs,
- **native restic repositories** (`s3:…`, `sftp:…`, `b2:…`, `azure:…`, …) onto
  rclone: the migration **creates an rclone remote** for them
  (`restic-<job>`), with `env_auth` for S3/B2/Azure/GCS/Swift or host/user for
  SFTP. It then checks with `restic snapshots` whether the repository is
  readable through rclone. If credentials are missing, the job stays native,
  the remote stays created, and the migration reports a note. Local paths stay
  local.

Migration is idempotent and writes only standard components: restic
repositories stay normal restic repositories, targets stay normal rclone
remotes, schedules stay normal cron entries. There is no lock-in – if Backsync
disappears, restic, rclone, and cron keep working unchanged.

### Watchdog

The watchdog compares the last successful run of every job with the configured
limits (`max_restic_h`, `max_sync_h`). If a job is overdue it writes an alarm
file (`ALARM.txt` in the state directory) and sends a desktop notification via
`notify-send`. It runs as part of the schedule, so it does not need a resident
process.

### Schedules: cron or systemd

The default is **cron**. `backsync apply` writes a marked block into the user
crontab; your own lines stay untouched:

```cron
# >>> backsync >>>
# backsync:restic:documents Documents & Code
0 */12 * * * /home/u/.local/bin/backsync run restic documents >/dev/null 2>&1
# backsync:sync:media Music & Media
0 */6 * * * /home/u/.local/bin/backsync run sync media >/dev/null 2>&1
# backsync:watchdog:main Watchdog
0 */1 * * * /home/u/.local/bin/backsync run watchdog >/dev/null 2>&1
# <<< backsync <<<
```

When switching to cron, Backsync's own systemd timers and the old
`restic-backup`/`media-sync`/`backup-watchdog` timers are disabled so nothing
runs twice. Conversely, with `scheduler = "systemd"`, `apply` removes the cron
block and creates:

```
~/.config/systemd/user/backsync-restic-<id>.{service,timer}
~/.config/systemd/user/backsync-sync-<id>.{service,timer}
~/.config/systemd/user/backsync-watchdog.{service,timer}
```

Running processes are tracked via PID files under
`~/.local/state/backsync/runs/`, so the window also sees runs started by cron.

With systemd, cron schedules are mapped to valid intervals (`1h`, `24h`,
`7d`, …). For exact clock times, cron is the more precise option.

### Desktop UI

Six areas: **Overview**, **Jobs**, **Targets**, **Restore**, **History**,
**Settings** – with top navigation, a timeline of recent runs, headline
figures, and filter tabs. **Overview** shows a compact, read-only list of all
jobs. Work happens under **Jobs**: the tabs filter All, Backups, and Sync;
“New Backup” and “New Sync” open the same layout with shared fields (name,
source, target, path, schedule, excludes) plus only the type-specific extras.
Targets are managed exclusively under **Targets**. The UI does not poll on a
fixed interval:
the configuration, rclone configuration, and state directories are watched
via inotify. Runs are detected through their PID files; only while a run is
active is progress refreshed every 10 seconds. Idle load is therefore
practically zero, without continuously watching log files.

- **Target**: these are the rclone remotes (e.g. `pcloud`). The UI reads name,
  type, and every option from the rclone configuration and writes changes back
  via `rclone config create`/`update`. New targets for local folders, S3, SFTP,
  WebDAV, B2, pCloud, and arbitrary other backends can be created right there;
  OAuth backends can sign in through the browser. No manual `rclone config` is
  required. Passwords and tokens use password fields with a show button; rclone
  stores them obscured again on save. Targets store no restic password.
- **Create a backup job**: under **Jobs**, use “New Backup” to collect sources,
  choose target and path within the target (existing folders in the target are
  shown for selection), set the restic password (new or an existing password
  file), choose a schedule (presets or a custom cron expression) and retention.
- **Sync job**: under **Jobs**, use “New Sync” to choose source, target, and
  path within the target from the same list; existing folders in the target can
  be browsed. Folders already used by other jobs are marked. No restic password
  needed.
- **Migration**: rclone targets, old paths, and foreign restic/rclone cron
  lines are adopted; imported jobs start out disabled.
- Start runs by hand and cancel them again. Cancelling stops `systemctl stop`
  for systemd timers, otherwise the process group – including runs started by
  cron.
- Restore: choose snapshot and target, browse or search inside the snapshot,
  choose a target folder, optionally as a dry run.
- History: search across snapshots, pick a version per hit, restore several
  files at once.
- Settings: watchdog thresholds, cron/systemd selection, apply schedules, read
  the crontab, disable old units.

The UI reads and writes the configuration. Editing the TOML by hand gives the
same results.

## Configuration

```
~/.config/backsync/config.toml
```

```toml
[settings]
max_restic_h = 48          # watchdog: alarm when backup is older
max_sync_h = 18
watchdog_enabled = true
watchdog_schedule = "1h"
watchdog_startup = "10min"
disable_legacy = true      # disable old systemd units on apply
scheduler = "cron"         # cron (default) or systemd

[[restic]]
id = "documents"
name = "Documents & Code"
enabled = true
targets = ["pcloud"]       # existing rclone remote
target_path = "backups/restic"
password_file = "/home/glanzel/.config/backsync/secrets/restic-documents.pass"
paths = ["/home/glanzel/dok", "/var/code"]
exclude_file = "/home/glanzel/.config/restic/exclude.txt"
exclude = []
keep_last = 10             # or keep_daily/keep_weekly/keep_monthly/keep_yearly
schedule = "12h"           # systemd fallback
schedule_cron = "0 */12 * * *"
timeout = "12h"
tags = ["scheduled"]
host = "glanzen2"
one_file_system = true
exclude_caches = true

[[sync]]
id = "media"
name = "Music & Media"
enabled = true
source = "/home/glanzel/media"
target_id = "pcloud"       # target ID
target_path = "media"
target = "pcloud:media"    # computed from target + path
mode = "sync"              # or "copy"
watch = true               # inotify watcher
watch_debounce = "5s"      # quiet period before a sync
watch_fallback = "cron"    # cron | interval | none
schedule = "6h"            # systemd fallback
schedule_cron = "0 */6 * * *"
timeout = "24h"
backup_dir = ".deleted/{timestamp}"
exclude = [".deleted/**"]
transfers = 4
checkers = 8
```

A job can also name its repository directly with `repository` and
`password_file` instead of using a target. Native repositories such as
`rclone:pcloud:…`, `s3:…`, or `sftp:…` use this form; the job then runs against
that fixed repository.

Multiple `[[restic]]` and `[[sync]]` blocks are allowed – every job gets its own
log and ID. A restic job may contain several `paths`; they end up in one
snapshot together. If you want separate entries and separate snapshot histories,
create two jobs.

## Command line

```
backsync                                    # start the UI
backsync --tray                             # start only the tray icon
backsync install                            # set up binary, menu, tray autostart, schedule
backsync install --no-autostart --no-start  # set up without login start / immediate tray
backsync uninstall                          # remove autostart, menu entry, icon, schedules
backsync version                            # print the version
backsync list                               # configured targets and jobs
backsync config                             # full configuration as JSON
backsync add-path documents ~/photos        # add a folder (written to the TOML)
backsync run restic documents               # back up now
backsync run sync media                     # sync now
backsync watch sync media                   # run the inotify watcher in the foreground
backsync run watchdog                       # check the watchdog once
backsync watchdog                           # same, short form
backsync apply                              # write cron block (or systemd timers)
backsync cron-print                         # show planned cron lines as JSON
backsync cron-read                          # read the crontab as JSON
backsync cron-clear                         # remove the backsync block from the crontab
backsync scan                               # candidates from rclone/cron/systemd
backsync import                             # adopt candidates
backsync migrate                            # import everything (rclone/cron/systemd)
backsync disable-legacy                     # disable old units
backsync status [--full]                    # status as JSON
backsync snapshots documents
backsync ls documents latest /home/glanzel/dok
backsync search documents latest invoice.pdf
backsync history documents 'Invoice*'       # history across all snapshots
backsync check documents [--read-data]      # verify the repository
backsync prune documents                    # remove unneeded data
backsync init documents                     # create the repository
backsync restore documents latest ~/restored --include /home/glanzel/dok/tax
```

`run`, `restore`, `check`, `prune`, and `init` write to
`~/.local/state/backsync/logs/`. `status` is the same data the UI uses; the
history is built from these logs, and after adopting an older installation
additionally from `~/.local/state/restic/backup.log` and
`~/.local/state/media-sync/sync.log`.

Set `BACKSYNC_RESTIC` to point at a restic binary that is not on `PATH` (the
`binary` setting in the TOML takes precedence).

## Tray and autostart

Backsync starts a system tray icon (AppIndicator / StatusNotifierItem). Its menu
offers *Open window*, *Start backups now*, *Start sync now*, *Run watchdog*, and
*Quit*. Closing the window hides it instead of stopping the app; use the tray
menu to quit. Starting `backsync` again brings the running window to the front
instead of opening a second instance.

`backsync install` sets up everything for the current user:

```
~/.local/bin/backsync
~/.local/share/applications/backsync.desktop
~/.config/autostart/backsync.desktop
~/.local/share/icons/hicolor/128x128/apps/backsync.png
~/.config/systemd/user/backsync-*.{service,timer}   # only with scheduler = "systemd"
```

The autostart entry launches `backsync --tray`, so login shows only the icon,
not the window. It uses the XDG autostart specification and works on GNOME,
KDE, XFCE, Cinnamon, MATE, LXQt, and most other desktops. Ubuntu enables the
required AppIndicator extension by default; on Fedora/GNOME install and enable
`gnome-shell-extension-appindicator`.

`backsync install --no-autostart` skips the login start, and `--no-start`
keeps the tray from starting immediately after installation.
`backsync uninstall` removes autostart, menu entry, icon, and schedules while
leaving the binary and configuration in place.

## systemd units

`backsync apply` with `scheduler = "systemd"` creates, for every active job:

```
~/.config/systemd/user/backsync-restic-<id>.{service,timer}
~/.config/systemd/user/backsync-sync-<id>.{service,timer}
~/.config/systemd/user/backsync-sync-<id>-watch.service
~/.config/systemd/user/backsync-watchdog.{service,timer}
```

The `-watch.service` is installed for every enabled sync job with `watch = true`
and runs `backsync watch sync <id>`. It is used with both scheduling modes; the
cron block or timer remains as the fallback. Timers are enabled with
`enable --now`; services run as `oneshot` with
`Restart=on-failure`. The watchdog writes its alarm to
`~/.local/state/backsync/ALARM.txt` and calls `notify-send`. After a successful
backup or sync, Backsync triggers the watchdog once if an alarm file exists, so
a stale alarm disappears immediately instead of at the next schedule.

## Project layout

| File | Purpose |
|---|---|
| `src/config.rs` | load/save TOML, targets, defaults, validation |
| `src/vault.rs` | create targets, rclone files, import |
| `src/schedule.rs` | cron expressions, presets, and labels |
| `src/cron.rs` | write and read the crontab block |
| `src/exec.rs` | commands with timeout and process group, logs, PID files |
| `src/runner.rs` | call restic/rclone, watchdog, restore |
| `src/status.rs` | status for UI and CLI (cached) |
| `src/units.rs` | generate systemd units from the configuration |
| `src/install.rs` | menu entry, tray autostart, icon, user install |
| `src/main.rs` | Tauri commands, tray, IPC, and CLI |
| `ui/index.html` | user interface (HTML/CSS/JS, no bundler) |
| `install.sh` | build and install in one step |
| `dist/` | prebuilt Linux x86_64 binary and checksum |

The window starts hidden and shows itself after the first render;
`WEBKIT_DISABLE_DMABUF_RENDERER=1` prevents white areas on NVIDIA/X11.
