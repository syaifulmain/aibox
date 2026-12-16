# AIBox

AIBox is a native Qt Quick desktop app for managing isolated Linux environments with Incus on Omarchy/Arch Linux.

![AIBox screenshot](screenshot.png)

## Features

- Create and manage Linux containers and virtual machines with configurable CPU, memory, swap, and disk limits. New containers default to swap **Off**; choose **Host** to follow the Incus default or set a size such as `4GiB`.
- Keep the Create dialog short: name, shared folder, and the **Fresh OS / From Template** switcher stay visible, while **Operating System**, **Resources**, **Default User**, and **Optional Tooling** are collapsed groups whose header shows the current choice (`Desktop & Mobile · ubuntu-24.04`, `35GiB · 6GiB RAM · 4 cores`, the login user, the selected packs). Click a header (or focus it and press Enter/Space) to open that group; **From Template** hides them entirely because the template carries its own resources. Spaces typed into the name become dashes immediately, so the field and the **Shared at** preview match the sanitized name that is written to disk for both Create and Clone.
- Keep environment creation fast: every GUI container gets the `aibox-capture` helper and its `screenshots/` folder, while the heavy display packages come from the **Optional Tooling** section of the Create dialog. Every pack starts unchecked, a pack that needs a desktop is disabled for headless and VM presets, and `aibox capture` installs a missing pack on its first run (or up front with `aibox capture --install <env>`). **From Template** hides the quota pickers and the tooling section because a clone keeps the template's own resources.
- Choose the **Default User** when creating a fresh environment: **Create non-root user** (default, left option) creates (or reuses) a regular user pre-filled from your host username, matches your host UID when free so `/home/workspace` (`shift=true`) and `/run/user/<uid>` keep your ownership, optionally grants passwordless `sudo` (enabled by default), and persists `user.aibox.user`, `user.aibox.uid`, and `user.aibox.gid` in Incus config. **Root only** keeps the existing root session behaviour. GUI Enter, `aibox enter`, `aibox exec`, and copied AI exec commands log in as that user (clones and templates inherit it automatically); root remains reachable via `sudo` or `incus exec <name> -- bash`.
- Configure **Start on Boot** per environment (`boot.autostart`, `boot.autostart.priority`, and `boot.autostart.delay` in seconds) for both containers and VMs, with a `BOOT` badge in the environment list when enabled. `bin/setup-system` configures the `ai-gui` profile so every environment is stopped on host shutdown and stays stopped after the next boot unless **Start on Boot** is enabled (existing hosts: `incus profile set ai-gui boot.autostart=false boot.host_shutdown_action=stop boot.host_shutdown_timeout=60`).
- Forward ports to `127.0.0.1` by default or opt into `0.0.0.0` LAN exposure with an explicit confirmation in **Port Forwarding**, and copy `<env>.aibox.test` or the `incusbr0` `systemd-resolved` setup command for local domain resolution.
- Run GUI programs from any entry path: the **Desktop Integration** card (per-environment `user.aibox.desktop`) exposes the host Wayland session through a safe Incus proxy device (`wayland-0`, mode `0666`), keeping a safe X11 proxy (`mode=0666` so non-root login users can connect) with `xhost +si:localuser:root` as a fallback, so `firefox`, `code`, `gimp`, and similar apps work from GUI Enter, `aibox enter`, and `aibox exec`. Clipboard, drag-and-drop, and HiDPI scaling follow the Wayland session. Turn it **Off** for a pure headless server environment; legacy environments infer their state from an existing `x11`/`wayland` device.
- Make GUI programs look native: while **Desktop Integration** is **On**, host system fonts, icons, and GTK themes are mounted read-only under `/usr/local/share/fonts/aibox-host` and `/usr/local/share/aibox-host/{icons,themes}` (with `XDG_DATA_DIRS` and `XCURSOR_PATH` configured) so `/usr/share/{fonts,icons,themes}` stay writable for guest package managers, while user directories (`~/.local/share/fonts`, `~/.fonts`, `~/.local/share/icons`, `~/.icons`, `~/.themes`, `~/.config/gtk-3.0`, `~/.config/gtk-4.0`) map into `/root`, and `XCURSOR_THEME`, `XCURSOR_SIZE`, and `GTK_THEME` are set from the host environment first, then `~/.config/gtk-3.0/settings.ini`, then safe defaults (`default`, `24`, and no theme name). The preferences are re-applied on every Start, Enter, and `aibox exec`, so a theme or cursor change in Omarchy/Hyprland is picked up on the next session. Off and VM environments never get these mounts. Portal-aware dark/light color-scheme forwarding comes with the D-Bus/portal module.
- Choose per-environment **Audio & Microphone** (`user.aibox.audio`): **Off**, **Output** (a PulseAudio compatibility proxy carrying `PULSE_SERVER`, plus the host `pulse/cookie` mounted read-only when it exists), or **Output + Mic** (also exposes the native PipeWire socket and `PIPEWIRE_REMOTE`). GUI containers start with **Output**; headless presets and VMs stay **Off**. `Output` hides the native PipeWire socket, but the Pulse compatibility socket still carries host source ports, so per-app microphone denial needs a future PipeWire policy. **Test Audio** runs `pactl info` inside the environment; install `pactl` (PulseAudio utilities) or `pipewire-pulse` in the container for the test to succeed, since AIBox never installs packages inside an environment automatically.
- Make GUI programs fully functional with native notifications, portal file pickers, link opening, screen sharing, and tray support: the per-environment **Host Services (D-Bus)** card (`user.aibox.dbus`, serialized as `dbusEnabled`) runs a filtered host session bus through `xdg-dbus-proxy` plus a small AIBox auth proxy that bridges the Incus UID mismatch. Notifications reach Omarchy/mako, file pickers and `OpenURI` go through `xdg-desktop-portal-hyprland`, and screen sharing works from browsers. `org.freedesktop.secrets` is blocked; tray item names are best-effort because the proxy cannot allow dynamic `StatusNotifierItem` names. GUI containers start with the bridge **On**, headless environments and VMs stay **Off**, and **Test Host Services** pings the portal and notification services with `gdbus` inside the environment.
- Opt in per environment to **Extra Devices** (`user.aibox.camera`, `user.aibox.usb`, `user.aibox.printer`; serialized as `cameraEnabled`, `usbEnabled`, and `printerEnabled`): **Camera** passes `/dev/video*`, **USB / Gamepad** passes `/dev/input/event*`, `/dev/input/js*`, and `/dev/input/mouse*`, and **Printer (CUPS)** proxies `/run/cups/cups.sock` and exports `CUPS_SERVER`. Every device uses `mode=0666` and `required=false`, so a host node that disappears cannot block Start. All three are **Off** by default for new and existing environments. **Security note:** camera and input devices grant real host hardware access, and USB/input exposes keyboard, mouse, and gamepad event devices, so applications inside the environment can observe host input; enable these only in trusted environments. The printer toggle exposes the host CUPS socket and therefore the host's printers.
- Use the host GPU for WebGL, 3D, and VA-API video decode: the `ai-gui` profile exposes `/dev/dri` to containers with `mode=0666`, and the **GPU & Video** card (GUI presets only) offers **Test GPU**, which runs `ls -l /dev/dri`, `vainfo`, and `glxinfo -B` in the environment with the same session variables as Enter/exec. Install `mesa`, `intel-media-driver`, `libva-utils`, and `mesa-utils` inside the environment for the full stack; `vainfo`/`glxinfo` report a clear "not installed" hint instead of failing the test. Because the device is `0666`, container root needs no extra group, but non-root container users need render/video GIDs that match the host. `aibox check` reports the host nodes as `gpu_devices`.
- Monitor disk usage, memory usage, and CPU usage in compact task-manager style cards. Click the CPU card to expand or collapse two-column per-core usage bars for the selected environment.
- Group the environment list for display only: **+ Group** beside the **Environments** title creates a collapsible group, every group starts collapsed when AIBox opens, drag an environment row onto a group header, an environment inside that group, or the **Ungrouped** header to move it, and the header's **×** opens a delete confirmation before the group is removed so its environments return to Ungrouped. Group membership lives only in `config.json`; it never changes the environment, Incus, backups, snapshots, or CLI behaviour.
- A single **Tools** menu groups global Secrets, Backups, History, and the Stale & Orphans report, while secondary environment actions (clone, quotas, template, copy AI command, paste image, environment secrets, and the destructive **Wipe OS**) live in **More Actions**, with **Wipe OS** last and in danger styling. The environment inspector keeps only start/stop and enter.
- Share the environment's home with the host: every new environment gets `<system>/workspaces/<name>/home`, mounted as the login user's home (`/home/<user>`, or `/root` for root-only environments), so files, dotfiles, downloads, and app config live in one host-visible folder. New homes are seeded from the image's `/etc/skel`, so login shells keep the distro PATH setup (including `~/.local/bin`) and installers can append their own PATH lines. Each environment folder also keeps an empty `root/` that becomes its `/` while root access is on. The Create dialog can place a new workspace in a custom folder; an empty field keeps the configured default (`<system>/workspaces/<name>`). Environments created before this layout keep their `<system>/workspaces/<name>` mount at `/home/workspace`.
- Read, edit, and illustrate the environment README without leaving AIBox: the document icon beside the environment title opens a GitHub-style viewer for the `README/` bundle (beside `home/` and `root/` in the home layout, or inside the shared workspace for legacy environments), with **Preview** (rendered Markdown), **Code** (plain editor) tabs, **Paste Image**, and **Save**. The preview keeps headings, lists, tables, task lists, links, block quotes, inline code, and images, draws every fenced/indented code block as a card with its language label and a **copy** action, and is read-only while still allowing mouse selection and `Ctrl+C` for copying ordinary text. `Ctrl+V` in the editor stores a clipboard PNG under `README/images/` and inserts the relative Markdown link, so screenshots do not need to be copied into the folder first. Preview loads only regular image files that the backend confirms inside `README/images/`; remote URLs, absolute paths, and `..` links are stripped. A missing `README.md` starts as an empty draft, Save writes it atomically, symlinked bundle entries are refused, and the document is capped at 512 KiB (pasted images at 20 MiB).
- Store downloads in the shared home: every environment gets `download/` inside its shared folder (for example `/home/<user>/download`) with `XDG_DOWNLOAD_DIR` written to `~/.config/user-dirs.dirs`, so browsers and other apps save there. Files appear on the host through **Open Shared Folder**, are included in workspace snapshots/diffs, and `download/` is excluded from diffs by default for new configurations.
- Browse an environment's **entire root filesystem** from the host file manager: **Root Files** (under Shared Workspace) bind-mounts the instance's `/` from the Incus storage pool onto `<environment>/root`, opened with one click and needing no network or URL. Enabling or disabling asks for `sudo` in a terminal, the toggle reflects the real mount table, and the mount is what you see on the host until you turn it off. Environments created before this layout keep the passwordless, `127.0.0.1`-only SFTP listener (`incus file mount`, `sftp://root@127.0.0.1:<port>/`) they were created with.
- Cache OS images, track task progress, and resume background operations.
- Save, restore, and automate paired Btrfs snapshots (OS container + `/home/workspace` subvolume, with **Both / System only / Workspace only** restore and `pre-restore` safety snapshots) and configurable retention before entering or starting environments.
- Inspect `/home/workspace` added/modified/deleted files and unified diffs since any workspace snapshot (`V`), configure exclude patterns, and restore individual files without rolling back the whole environment. Exclude patterns must stay inside the workspace: absolute paths, `..`, and control characters are rejected with an error instead of being saved. The review uses `+` for files added to the workspace, `-` for files missing since the snapshot (restorable), and `~` for modified files; single-file restore refuses snapshot symlinks that resolve outside the workspace. Diff compares file contents (rsync `--checksum`), so an edit that keeps the same size and second-level mtime is still reported as `~`.
- Automate workflows and git hooks from plain terminals with the headless CLI (`enter`, `exec`, `start`, `stop`, `snapshot`, `snapshots`, `restore`, `diff`, `list`, `check`) using `--project <dir>`, task locking, and auto-snapshot/allowlist guardrails.
- Store global API keys on the host in `~/.config/aibox/secrets.json` (`0600`) and inject selected secrets per environment only at `exec` runtime (`A`) with automatic log redaction and zero exposure in `/home/workspace`, snapshots, clones, or backups. Global secrets are managed in **Tools → Secrets**; the checkbox there controls whether a secret appears in environment dialogs. Each environment chooses which visible global secrets it uses with its own checkbox. Hiding a global secret in Tools also clears it from every environment binding, so it cannot stay silently assigned. Each environment can also hold secrets that only it receives, managed from **More Actions → Secrets** and stored in `~/.config/aibox/secrets.d/<env>.json` (`0600`); these are enabled by default, store writes are atomic inside a `0700` directory and serialized through a `<store>.lock` anchor, so the GUI and a headless `aibox` run can never drop each other's update, toggle with their checkbox, and can be deleted, while global secrets cannot be deleted from that view. Wiping the environment also removes its secret file. A loose (`0640`/`0644`) store is parsed first and then repaired to `0600` by the atomic rewrite, so a corrupt loose store is reported as a parse error with its bytes and mode untouched, and when `XDG_RUNTIME_DIR` is unusable the temporary env file is written to a private `0700` `aibox/` directory under the system temp dir instead of beside unrelated temp files. Reading a loose store fails closed with a `chmod 600` hint and never repairs the mode implicitly; the next legitimate write performs the repair.
- Clone environments in seconds with isolated workspaces and mark environments as reusable templates.
- Control per-environment network access (`Online`, IP-based `Allowlist` via Incus Network ACLs, or `Offline` kill switch), record outbound connections via **Egress Log**, and allow destinations with one click. The allowlist accepts comma, semicolon, or whitespace separated domains, IPv4/IPv6 addresses, and CIDRs, treats text after `#` as a comment, and rejects unparsable tokens with `Invalid allowlist entry: <token>` instead of silently dropping them.
- Enforce per-container process caps (`limits.processes`), container swap allowances (`limits.memory.swap`), and root disk I/O bandwidth limits (`limits.read` / `limits.write`), edit CPU/RAM/swap/disk/I/O quotas on existing environments (`E`), monitor storage pool capacity with overcommit warnings in **Create** / **Quotas** and `aibox check` (`pool_capacity`), grow loop-file backed pools from **Settings → Storage Pool** (grow-only, validated and confirmed, hides the control for directory-backed pools), monitor disk/CPU/RAM/swap thresholds with a debounced desktop watchdog + opt-in critical auto-stop, optionally auto-stop idle environments while the GUI is running (`idleStopMinutes`, per-env `user.aibox.idlestop`, active `incus exec` / port-forward guards, 1-min desktop warning, auto-snapshot before stop), and view per-snapshot disk sizes. The environment **Swap Memory** card shows live container swap use against its allowance (`swap_usage` from Incus); VMs stay guest-managed.
- Forward container ports safely to `127.0.0.1` (**Ports**), attach read-only **absolute** extra host folders under `/home/workspace/<name>` with system/sensitive path protection (**Extra Mounts**), and edit CPU/RAM/swap/disk/I/O quotas on existing environments.
- Inspect the last 50 background operations and tail-capped logs in the **Operation History** viewer (`H`), plus opt-in interactive **Session Recording** (`script -q -f`, `user.aibox.record`, automatic S3 secret redaction, 20-per-env / 200 MB retention, ANSI-stripped 200 KB log viewer, and `scriptreplay` terminal replay) under **History (`H`) → Sessions**. The `History (N!)` failure badge clears as soon as the viewer is opened, without deleting any entries.
- Export environments and `/home/workspace` directories to compressed archives with pre-flight free-space checks, import backups into new isolated environments (`B`, workspace tarballs are rejected if any member is absolute or contains `..`, absolute symlink/hardlink targets and `..` hardlink targets are rejected before extraction, and symlinks escaping the workspace are removed), audit unused environments (`staleDays`) alongside orphaned workspaces, snapshots, and unpaired backups with verified **Export & Wipe** (`U`); orphan cleanup falls back to **Delete as admin** (terminal `sudo`) when container-written files are root-owned, the error banner offers a **Copy Fix** button for the exact admin command, backup manifests JSON-escape environment names so quotes, backslashes, newlines and Unicode stay readable, deleting a backup accepts only `.tar.gz`/`.tar.zst` files directly in `<system>/backups` (with an optional companion in the same directory) and is refused while another operation is running, and host setup issues are diagnosed/repaired with `aibox check --fix`.
- Follow the active Omarchy theme (live light/dark palette, window rounding, and adaptive desktop/launcher icon via `~/.config/omarchy/hooks/theme-set.d/50-aibox-icon` and `aibox theme render-icon`; remove or `chmod -x` that hook file to keep the static fallback icon).

## Requirements

- Omarchy or Arch Linux
- Incus and a Btrfs storage pool
- Active host swap (zram, swapfile, or swap partition) if container swap limits should take effect; AIBox only reports its absence
- PipeWire 1.x (or another PulseAudio-compatible server) with `$XDG_RUNTIME_DIR/pulse/native` for host audio. Containers need `pactl` (PulseAudio utilities) or `pipewire-pulse` installed for **Test Audio** to succeed; AIBox does not install packages inside environments
- `xdg-dbus-proxy` on the host for **Host Services (D-Bus)**. Containers need `gdbus` (part of glib2) for **Test Host Services** to succeed; AIBox does not install packages inside environments
- A host camera (`/dev/video*`), input devices (`/dev/input/event*`, `js*`, `mouse*`), and a running CUPS socket (`/run/cups/cups.sock`) for the optional **Extra Devices** toggles; missing categories only produce a warning
- A host GPU with `/dev/dri` render nodes for GPU/WebGL/VA-API (optional; the `ai-gui` profile passes them through). Containers need `mesa`, `intel-media-driver`, `libva-utils`, and `mesa-utils` for the full VA-API/GL stack, and non-root users need render/video GIDs matching the host
- Qt 6 (`qt6-base`, `qt6-declarative`) and Rust toolchain (`cargo`, `rustc`) to build

## Setup and install

On a new machine, configure Incus and required host settings:

```bash
./bin/setup-system
```

Build and install the application into `~/.local/` (no `sudo` required):

```bash
./bin/install
```

Run the full test suite (on demand):

```bash
./bin/test
```

## Usage

Launch **AIBox** from the app launcher (`Super` + `Space`). On first launch, choose the system storage location (defaulting to `~/aibox/`, containing `workspaces/`, `os-images/`, `state/`, and `config.json`) before clicking **Continue**; this choice is remembered in `~/.config/aibox/location.json`. The top **Tools** button opens global Secrets, Backups, History, and Stale & Orphans. Use **More Actions → Secrets** on an environment to view global secrets read-only and add secrets that only that environment receives. The configuration menu is split by responsibility: **Locations** (system root, workspace folder, OS image storage), **Storage Pool** (live pool usage and in-place growth), **OS Catalog**, **Create Options**, and **Safety**. **Settings → OS Catalog** can **Hide** an entry from the creation picker without deleting it: hidden entries keep their cached image and stay usable from **OS Images → Use This OS**, and the **Configure** button on the OS Images page opens that settings section directly. Creating with an OS id that is no longer in the catalog fails with `Unknown OS catalog entry: <id>` instead of silently falling back to the first entry. **Settings → Storage Pool** shows live pool usage and can grow a loop-file backed pool in place (for example `30GiB` → `60GiB`); directory-backed pools follow the host filesystem and hide the growth controls. **Settings → Create Options** stores the disk quota, RAM, swap, and CPU choices as chips: type a number and press `Enter` to add one (units such as `GiB` are appended automatically), with up to 4 choices per list and `×` to remove a chip; a single value is capped at 64 TiB and CPU choices at 1–1024 cores. Swap choices accept `Off`, `Host`, or a size such as `4GiB`; invalid or duplicate values are rejected. `Off` and `Host` are mandatory and cannot be removed. **More Actions → Quotas & Limits** pre-fills the current instance values; enter only the number and pick the unit chip beside RAM, disk, or I/O instead of typing `GiB` or `MB` yourself. Container **Swap Limit** offers `Off`, `Host` (Incus default), and size chips such as `4GiB`, and applies live without a restart. AIBox warns when the host has no active swap; it never creates host swap automatically. VM swap remains guest-managed and must be configured inside the virtual machine.

To browse an environment's root filesystem in your file manager, use the **Root Files** card under **Shared Workspace**. For a new environment, **Enabled** opens a terminal with the `sudo` prompt that bind-mounts the instance's `/` onto `~/aibox/workspaces/<name>/root`; AIBox shows the mount state from the kernel, and turning it off unmounts the folder again. The storage pool is root-only and containers use UID shifting, so browse and edit that folder with root privileges (for example `sudo folio ~/aibox/workspaces/<name>/root`). **Open** hands the folder to the default file manager. Environments created before this layout still show their copyable `sftp://root@127.0.0.1:<port>/` URL and the localhost-only listener that stops with the environment.

AIBox creates `download/` inside each environment's shared folder (the login user's home) and points `XDG_DOWNLOAD_DIR` at it on Create, Start, Enter, and `aibox exec`, so browsers and other apps use the shared folder instead of an isolated home directory; the **Shared Workspace** card shows the host ↔ guest mapping. Because the download folder lives inside the shared home, downloads can be opened with **Open Shared Folder**, are covered by workspace snapshots and diffs, and are excluded from diffs by default (`download/`) for new configurations. Existing configurations keep their saved exclude list.

For headless scripting and terminal workflows, use `aibox [--project <dir>] <command>`:

- `aibox enter <env>` / `aibox exec [--timeout <dur>] [--summary] <env> -- <cmd...>` — run pre-steps (auto-snapshot, allowlist refresh, auto-start), apply the environment's **Desktop Integration**, **Audio**, **Appearance**, **Host Services (D-Bus)**, and opt-in **Extra Devices** state (native Wayland plus the X11/`DISPLAY` fallback and read-only host fonts/icons/themes when on, headless when off; `PULSE_SERVER`/`PIPEWIRE_REMOTE` when audio is on; `XCURSOR_THEME`/`XCURSOR_SIZE`/`GTK_THEME` when desktop is on; `DBUS_SESSION_BUS_ADDRESS` when the filtered bus is on; camera/input/CUPS devices and `CUPS_SERVER` when the matching Extra Devices toggle is on) and the shared download folder (`XDG_DOWNLOAD_DIR=/home/workspace/download`), and attach or run a command in `/home/workspace` (with an optional `--timeout` such as `30m` or `1h30m`, max `24h`, and `--summary` to print package/service/port diffs plus a rollback hint)
- `aibox capture [--out <path>] [--window] [--wayland] [--wait <secs>] [--install] <env> -- <app...>` — screenshot a GUI app inside the container on a private display (Xvfb + openbox for X11 apps, headless sway + grim for Wayland-only apps), so the image never includes host windows. Output defaults to `/home/workspace/screenshots/screenshot.png` (its own folder, kept out of `download/` and excluded from diffs as `screenshots/`) and the host path is printed, so no `incus file pull` is needed. GUI containers always get the helper and the screenshots folder at create time; the display packages come from the `Screenshot & GUI capture` tool pack, which is off by default in the create dialog and installed on the first capture (or up front with `--install`), and `--window` crops to the app window
- `aibox start <env>` / `aibox stop <env>` — start (with auto-snapshot & allowlist refresh) or stop an environment
- `aibox snapshot <env> [name]` / `aibox snapshots <env> [--json]` — create or list paired OS + `/home/workspace` snapshots
- `aibox restore <env> <snap> [--system-only|--workspace-only] [--yes]` — restore snapshot with safety backup
- `aibox diff <env> [snap] [--json]` — review `/home/workspace` changes since a snapshot
- `aibox ssh-config [env]` — print SSH client config stanzas (`Host aibox-<env>`) via `ProxyCommand incus exec` for VS Code / Zed Remote-SSH
- `aibox svc <env> <list|logs|start|stop|restart|enable|disable> [unit] [--lines <n>] [--json]` — inspect and control systemd or OpenRC services inside a running environment
- `aibox run --ephemeral --from <template> [--keep-on-fail] -- <cmd...>` — run a command inside a disposable clone and delete it afterward (unless `--keep-on-fail` is set on error)
- `aibox export-config <env> [--output <path>]` / `aibox up [--dry-run] [path]` — export an environment to `aibox.toml` or provision/reconcile an environment from `aibox.toml`; `--dry-run` prints the create/reconcile script without touching Incus or the workspace
- `aibox healthcheck <env> [--url <url|port> | --set <url|port> | --off] [--auto-restart] [--json]` — probe an HTTP(S) URL or TCP port for `<env>`, send a desktop notification on failure, and optionally restart it
- `aibox backup-schedule <env> <daily|weekly|off> [--keep <n>]` — install or remove a daily/weekly systemd user timer for scheduled snapshots with retention (default `7`)
- `aibox list [--json]` / `aibox check [--fix] [--json]` / `aibox help [command]` — list environments, run diagnostics, or view usage
- `aibox completions <bash|zsh|fish>` — generate shell completion scripts for `bash`, `zsh`, or `fish`

### Exit Codes

| Code | Name | Meaning |
| :--- | :--- | :--- |
| `0` | `Ok` | Command succeeded (or forwarded `<cmd>` exit code for `exec`) |
| `1` | `Failed` | Operation failed |
| `2` | `Usage` | Invalid CLI arguments or unknown command/option |
| `3` | `Busy` | Another AIBox background task is currently running |
| `4` | `NotFound` | Environment not found or is a template |

## Keyboard Shortcuts

| Key | Action |
| :--- | :--- |
| `Space` / `Enter` | Enter selected OS terminal in `/home/workspace` |
| `↑` / `↓` | Select previous or next environment |
| `N` | Create a new isolated OS environment |
| `F` | Open shared workspace folder on Host |
| `S` | Start or stop selected environment (stop asks for confirmation) |
| `P` | Create instant 1-second Btrfs snapshot |
| `V` | Review `/home/workspace` changes since a snapshot |
| `D` | Clone selected environment |
| `E` | Edit quotas and limits of selected environment |
| `T` | Mark or unmark environment as template |
| `K` | Kill or restore environment network |
| `C` | Copy AI agent execution command |
| `I` | Save clipboard image to workspace and copy its path |
| `A` | Manage global secrets and per-environment secret bindings |
| `H` | View operation history and full task logs |
| `B` | Export and import environment backups |
| `U` | Inspect stale environments and orphaned disk artifacts |
| `Delete` | Wipe / destroy selected environment |
| `1` / `2` | Switch between Environments and OS Catalog |
| `3` | Open the configuration menu |
| `R` | Refresh status and disk usage |
| `?` | Toggle keyboard shortcuts overlay |
| `Ctrl+Shift+T` | Toggle theme token debug overlay |
| `Esc` | Close inline editor, active dialog, or clear error |
| `Q` | Quit AIBox |

## Development

```bash
./bin/build       # compile into rust/target/release/aibox (fast loop)
./bin/check -p aibox-core --test backup_integrity
./bin/test        # run fmt, clippy, and the Rust/Qt/QML test suite (--fast / --nextest)
./bin/coverage    # measure aibox-core line coverage (summary, --lcov, --check, --gaps)
./bin/fuzz        # run the nightly fuzz targets (--seconds=N, --build, target names)
./bin/integration # opt-in real-host Incus suite (requires AIBOX_REAL_HOST=1)
./bin/install     # install into ~/.local/ (latest release on master, build elsewhere; --system for makepkg)
```

On the `master` branch, `bin/install` does not build: it downloads the latest
GitHub release binary (`aibox-linux-<arch>`) and its `.sha256` from
`syaifulmain/aibox`, verifies the checksum, then installs it. Run
`AIBOX_INSTALL_FROM_SOURCE=1 ./bin/install` to force a local build, or pin a
release with `AIBOX_RELEASE_TAG=vX.Y.Z`. Every other branch always builds from
source. Publishing a release means pushing a `v<workspace version>` tag; the
release workflow rejects a mismatched tag and uploads the binary plus checksum.

For sandboxed verification, `bin/install` and `bin/uninstall` accept
`DESTDIR` plus `XDG_BIN_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, and
`XDG_CACHE_HOME` paths relative to that root. With `AIBOX_INSTALL_SKIP_BUILD=1`
(or `AIBOX_TEST_MODE=1` for uninstall) they skip the release build, dependency
installation, and the pacman check; `bin/install` then takes its binary from
`AIBOX_INSTALL_BINARY` instead of `rust/target/release/aibox`. This is how
`tests/packaging.rs` exercises a full install/uninstall round-trip in a
temporary home. Both modes take precedence over the master-branch release
download, so sandbox tests never touch the network.

Verification is targeted by default. A feature or fix must add or update the
tests that cover it and run only those tests (format, the touched crate's
clippy, and the relevant test file or filter). Use `bin/check` to select
integration binaries (`--test NAME`, repeatable so several targets share one
build) or the library unit tests (`--lib`, with an optional name filter); it
uses nextest when available and otherwise falls back to `cargo test`. Add
`--no-lint` only for intermediate edit/test iterations, then run the same
target without it before committing. The full suite
(`./bin/install`, `./bin/test`, coverage, visual matrix) runs only when you
explicitly ask for it.

Targeted commands and coverage planning:

```bash
./bin/check -p aibox-core --test backup_integrity
./bin/check -p aibox-core --lib config::manifest --no-lint
./bin/check -p aibox-app --test qml_interactions

./bin/coverage --gaps --limit 20
./bin/coverage --gaps --lines --limit 5
./bin/coverage --gaps -p aibox-app lcov-app.info
```

For coverage batches, `--gaps` ranks remaining files from an existing LCOV
report without rebuilding. Reports are snapshots: regenerate one after
production code changes instead of treating a stale report as current. Direct
Cargo commands are also supported when a different target selection is needed:

```bash
cargo fmt --all --check
cargo clippy -p aibox-core --all-targets -- -D warnings
cargo test -p aibox-core --release --locked --test backup_integrity
cargo test -p aibox-core --release --locked --test packaging
```

See `AGENTS.md` for the targeted-verification checklist and the on-demand full
verification commands.

### Real-host integration suite (opt-in)

The `real_host` test binary talks to the actual Incus daemon, Btrfs, and the
host's KVM/DRI nodes to catch problems a fake cannot. It is **not** part of
`./bin/test` or CI: every test is `#[ignore]`d and does nothing unless
`AIBOX_REAL_HOST=1` is set. Run it only on a machine you control:

```bash
AIBOX_REAL_HOST=1 ./bin/integration
```

Warnings and guarantees:

- It creates, starts, stops, restores, exports, imports, and deletes real
  Incus containers. It uses only a **cached local image** (no download, no
  public network) and only names prefixed `aibox-it-<pid>-<nanos>-<counter>-*`.
- It never deletes an environment, pool, snapshot, workspace, or ACL it did
  not create, and writes only inside a dedicated scratch directory. Set
  `AIBOX_INTEGRATION_DIR` to pick that directory; the runner otherwise prefers
  a writable Btrfs directory so workspace snapshots can run.
- Cleanup is registered before any object is created and runs on success,
  failure, or skip; the runner also sweeps leftover prefixes from its marker
  files via an `EXIT`/`INT`/`TERM` trap, even if a test aborts.
- A missing daemon, cached image, Btrfs scratch, KVM, `/dev/dri`, D-Bus, or
  systemd user session produces a printed `SKIP` with a reason, not a failure.
  Running `./bin/integration` without `AIBOX_REAL_HOST=1` always skips cleanly.

To run the test binary directly without the runner's leftover sweep, use
`AIBOX_REAL_HOST=1` with `cargo test -p aibox-core --release --locked --test
real_host -- --ignored --nocapture --test-threads=1`.

`rust/fuzz` is a standalone Cargo workspace with seven `cargo-fuzz` targets for
external input: `incus_list_parse` (`incus list` JSON), `cli_parse_args`
(NUL-separated argv), `backup_manifest` (backup manifest sidecar),
`backup_archive` (gzip/zstd magic, tar headers, and a manifest inside the
archive), `manifest_toml` (`aibox.toml` import manifests), `theme_toml`
(`colors.toml`), and `i18n_catalog` (translation JSON). It never becomes a
member of the main workspace, so `./bin/test` stays on stable and never needs
nightly:

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
./bin/fuzz --seconds=60                       # all targets, fixed libFuzzer seed
./bin/fuzz --build --seconds=60 incus_list_parse
./bin/fuzz --seconds=60 backup_archive manifest_toml theme_toml
cd rust && cargo +nightly fuzz run incus_list_parse -- -max_total_time=60
```

Committed seeds live in `rust/fuzz/seeds/<target>/` (about 150 KB total), while
`rust/fuzz/corpus/`, `artifacts/`, and `target/` stay out of git. `bin/fuzz`
rebuilds the corpus from the seeds, reports the seed count, and passes
`-seed=20261128`, so each run is bounded by `-max_total_time` and reproducible.
A weekly `Fuzz` workflow (`.github/workflows/fuzz.yml`) lints the
`aibox-core` `fuzzing` feature with stable clippy, runs every target for 60
seconds, and uploads `rust/fuzz/artifacts/` on failure; fuzzing is never a
pull-request gate.

`./bin/test` runs fmt and clippy, then either `cargo test` (default) or
`cargo nextest run` plus `cargo test --doc` (`--nextest`). nextest is optional:
when `cargo-nextest` is missing the script falls back to `cargo test`. It runs
every test in its own process, which isolates the tests that mutate `HOME`,
`XDG_CONFIG_HOME`, and `AIBOX_LOCATION_FILE`, and `rust/.config/nextest.toml`
disables fail-fast, sets `retries = 0` (a retry would hide a flaky test), and
adds a 240-second hard timeout (`slow-timeout` 120s, `terminate-after = 2`).
`--nextest` selects the `slow` profile, which marks tests over 10 seconds and
prints them in the final summary (`--final-status-level slow`) without failing
the run, so the slowest tests are visible when investigating a flake:

```bash
cargo install cargo-nextest --locked
./bin/test --nextest
```

Coverage uses `cargo-llvm-cov`, which needs `llvm-cov` and `llvm-profdata` from
the `llvm` package on `PATH`. `./bin/coverage` measures `aibox-core` by default;
`-p aibox-app` measures only the Rust side of the app crate because QML is not
instrumented. `--lcov` writes `lcov.info` (or `lcov-app.info` for the app,
gitignored), and `--check` compares line coverage with the package baseline
(`rust/coverage-baseline.txt` for the core, `rust/coverage-app-baseline.txt` for
the app), failing when it drops more than 0.5 points below the stored value:

```bash
cargo install cargo-llvm-cov --locked
./bin/coverage                     # summary
./bin/coverage -p aibox-app        # Rust-only app coverage
./bin/coverage --lcov              # write ./lcov.info
./bin/coverage --check             # measure, then compare with the baseline
./bin/coverage --gaps               # rank uncovered files in an existing report
./bin/coverage --check lcov.info   # compare an existing report (CI)
./bin/coverage -p aibox-app --check lcov-app.info
```

Raise a baseline file manually only after reviewing an intentional improvement.
CI (`.github/workflows/ci.yml`) installs both tools, produces `lcov.info` and
`lcov-app.info` with `cargo llvm-cov nextest`, uploads them as the
`coverage-lcov` / `coverage-app-lcov` artifacts, and runs both ratchet checks;
the default `./bin/test` never needs either tool.

`rust/crates/aibox-app/tests/backend_contract.rs` keeps the QObject surface and
the golden fixtures in sync without Qt: it parses every `#[qinvokable]` in
`src/qt_backend*.rs` (using `#[cxx_name]` when present), every top-level golden
dispatcher arm, and every `.jsonl` row. It fails when an invokable has no golden
dispatcher, no reference from an integration test, C++ shim, or the invokable
harness, and no allowlist entry with a reason; when a dispatcher has no row; when
a row has no dispatcher; or when an allowlist entry is stale or points at a
missing dispatcher. References must be call-shaped (`.<name>(` / `-><name>(`),
so an unrelated string literal cannot mask an untested method. The allowlist is
now empty: every invokable has a harness trace, and the test fails if an entry
is added back. The report lists every uncovered name instead of stopping at the
first one:

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-app --release --locked --test backend_contract -- --nocapture
```

`rust/crates/aibox-app/tests/backend_invokables.rs` drives the actual invokable
bodies. It configures a real `Backend` against a temporary project plus a
stateful fake `incus` in `PATH`, then calls methods through the generic
`aibox_test_backend_invoke` C++ shim with JSON arguments and asserts the
resulting properties, JSON, or error message. It covers invalid input, unknown
environments, duplicate names (including demo mode), history, recordings,
backups, sealed OS images, clipboard helpers, and detached task effects.
`backend_domains.rs` runs the same harness for the backup, workspace/network,
secrets, sessions, snapshot/health, config, and provisioning domains, including
their demo and error paths. Both binaries share
`tests/support/backend_harness.rs`, which stubs the desktop helpers
(`xdg-open`, `xdg-terminal-exec`, `journalctl`, `sudo`) and points
`AIBOX_SECRETS_PATH` at the temporary project, so no test touches the
developer's store or session:

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-app --release --locked --test backend_invokables -- --nocapture
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-app --release --locked --test backend_domains -- --nocapture
```

Mutation testing is an opt-in check that proves the tests react to logic
changes. `rust/.cargo/mutants.toml` limits it to `util/shell.rs`,
`util/names.rs`, `util/size.rs`, `provision/`, `backup/`, `secrets/`,
`workspace/diff/`, and `snapshot/`, running `aibox-core` with `--release
--locked` so a "killed" mutant matches the suite `./bin/test` runs. Mutation
builds pass `--config profile.release.lto=false` and 16 codegen units so each
mutant rebuild fits the 120-second timeout, and run the tests single-threaded to
avoid unrelated timing/port races; the release profile in `rust/Cargo.toml`
(including `panic = "abort"`) is untouched. It is never part of `./bin/test`:

```bash
cargo install cargo-mutants --locked
cd rust
cargo mutants -p aibox-core --in-place --timeout 120 --list
# Bounded local run: util/shell.rs + util/names.rs only (10 mutants, ~10 min).
# `--file` is unioned with `examine_globs`, so narrow by excluding the rest.
cargo mutants -p aibox-core --in-place --timeout 120 \
  -e 'crates/aibox-core/src/provision/*.rs' \
  -e 'crates/aibox-core/src/backup/*.rs' \
  -e 'crates/aibox-core/src/secrets/*.rs' \
  -e 'crates/aibox-core/src/workspace/diff/*.rs' \
  -e 'crates/aibox-core/src/snapshot/*.rs' \
  -e 'crates/aibox-core/src/util/size.rs'
cargo mutants -p aibox-core --in-place --timeout 120 --shard 1/8
```

Results land in `rust/mutants.out/` (gitignored): `caught.txt` are mutants the
tests killed, `missed.txt` are survivors that need a test or a documented
`#[mutants::skip]`, and `timeout.txt` means a test hangs. The weekly
`.github/workflows/mutants.yml` workflow runs the same scope in eight shards
with a 120-second test timeout; it is scheduled/manual only and never a pull
request gate.

The full scope needs hours of wall time, so a local triage run targets one file
or shard at a time. `bin/mutants` does that safely: it refuses a dirty tree,
rejects globs outside the committed `examine_globs`, writes a scratch config and
`mutants.out` outside the repository, and restores any source still carrying the
cargo-mutants marker after a normal exit or an interrupt. Runs are in-place only
(`--jobs` conflicts with `--in-place`, and cargo-mutants' copy mode omits
`pkgbuild/aibox.svg.tpl`, which `aibox-core` includes from outside the Cargo
workspace). The committed `examine_globs` must not be narrowed to make a run
shorter.

```bash
bin/mutants -f 'crates/aibox-core/src/backup/mod.rs' --list
bin/mutants -f 'crates/aibox-core/src/backup/space.rs' --shard 1/4
```

Survivors are closed with a test, with `#[mutants::skip]` plus a reason, or —
when the mutation is behaviourally equivalent — by documenting it in
`CATALOG.md` instead of weakening the code.

`rust/crates/aibox-core/tests/properties.rs` covers pure parsers and normalizers with seeded xorshift generators (including backup manifest round-trips and `entries_from_values`), so every property test is reproducible from its printed seed and runs under the normal `--release` profile. To debug a failure with unwinding panics, use the `test-release` profile (it inherits release speed but keeps `panic = "unwind"`; the release profile stays `panic = "abort"`):

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-core --profile test-release --locked --test properties -- --nocapture
```

When a deliberate output change makes a golden fixture fail, run the suite once with `AIBOX_UPDATE_GOLDEN=1` to rewrite only the changed rows, then re-run without it to verify.

State-machine invariants are covered by inline tests next to the code they protect: auto-snapshot pruning (seeded xorshift property tests), interval and staleness thresholds, history deduplication/truncation/redaction, atomic config saves, and `Engine` refresh failures replayed with a sequential fake `CommandRunner`. They need no Incus daemon, btrfs, network, or desktop session.

Palette and settings compatibility run fully offline in two binaries: `--test theme_palette_invariants` pins the 49 palette tokens, deterministic derivation, alpha/dump round-trips, `validate_palette_contrast` across all 23 fixtures in every mode and high contrast, cache hit/miss plus the 64-entry eviction bound, and theme-parser hardening (invalid hex, comments, CRLF, BOM, duplicate keys); `--test settings_migration` pins legacy v1 JSON defaults, unknown-key preservation, wrong-type handling, numeric clamping, and byte-identical failed atomic saves. Neither needs a GPU, display server, or Incus.

Resilience and upgrade compatibility are covered by `--test resilience` with command/writer stubs rather than a full disk or a real daemon: `ENOSPC` failures from stubbed `incus`, `tar`, and `btrfs` must stop export/import/snapshot/restore before a manifest or workspace is published, a writer stub returning `ENOSPC` must leave the previous file byte-identical with no `*.tmp.*` residue, a killed detached task must reattach or clear its lock so the next task starts, and 200 environments, 10 000 history entries and a 5 000-entry diff are measured with best-of-N thread CPU time instead of a wall-clock deadline. Committed fixtures under `tests/fixtures/legacy/` exercise old config, history, secrets, task and theme files. Run it with:

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-core --release --locked --test resilience -- --nocapture
```

**State migration policy:** on-disk keys are a public contract. A missing field uses its documented default, an unknown field is preserved in `Config.extra` (or ignored only where the format explicitly allows it), and no legacy file is deleted by a load. Migration is read-time and additive: a save writes the current schema, and older builds can detect a newer `schemaVersion`. `task.flock`, the secrets `.lock` anchor and `*.manifest.json` sidecars are intentionally kept because other processes may still hold their inodes. A failed atomic write always keeps the previous file byte-identical and removes its temp file. Legacy archives without a manifest are verified by compression magic only; export with a manifest is the integrity path.

Workspace and session security run against real `TempDir` trees and in-memory `UnixStream::pair()` sockets: `--test workspace_security` covers root-file state/PID/port handling, paste-folder symlinks, extra-mount quoting through a fake `incus`, and diff symlink escapes; `--test session_security` covers ANSI chunk splits, UTF-8-safe 200 KB session views, canary redaction, and retention pruning that stays inside the sessions directory. Neither opens a real D-Bus socket, Incus daemon, or network connection.

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-core --release --locked engine:: -- --nocapture
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-core --release --locked snapshot:: -- --nocapture
```

Lifecycle end-to-end tests run the real create, clone, start/stop, snapshot, export/import, and wipe scripts against a stateful fake `incus` on a temporary `PATH`, with `btrfs`, `script`, `sleep`, `setfacl`, and `xhost` stubbed out. Any subcommand the fake does not implement exits `99` and prints `unhandled: ...`, so a harness gap fails instead of passing silently. The fake keeps its state and `HOME`/`TMPDIR` in a `/dev/shm` scratch tree, so no real Incus daemon, btrfs filesystem, network, or desktop session is touched:

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-core --release --locked --test e2e_lifecycle -- --nocapture --test-threads=1
```

The cross-process task lock has its own harness-less binary,
`rust/crates/aibox-core/tests/task_lock_concurrency.rs`. It re-executes itself
with `AIBOX_LOCK_CHILD_DIR` so eight real processes race on one `task.flock`,
then checks stale and reused PIDs, crash recovery, live-PID reattach, and the
release contract. Helpers park on a readiness/`go` barrier and are polled with
10 ms deadlines, so the run is deterministic, finishes in under a second, and
needs no Incus daemon, btrfs, network, or desktop session:

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-core --release --locked --test task_lock_concurrency -- --nocapture
```

Source layout:

- `rust/crates/aibox-core/` holds the pure Rust core (config, secrets,
  snapshots, workspace, network, backup, health, provisioning, Incus parsing,
  task runtime, `Engine`, and headless CLI) plus golden replay tests.
- `rust/crates/aibox-app/` holds the `cxx-qt` QObject bindings (`Backend`,
  `Theme`, `TranslatorState`), `main.rs`, tiny Qt C++ shims (`cpp/`), and
  offscreen QObject/QML smoke tests (`tests/`).
- `src/qml/` holds the interface: `Main.qml` is the window shell, with reusable
  controls in `components/`, modal overlays in `dialogs/`, and layout sections
  in `panels/` (configuration sections live in `panels/settings/`).
- `src/qml/components/Style.qml` is the design-token singleton: surfaces,
  spacing, type scale, radii, control sizes and modal metrics. `ModalDialog` is
  the shared modal shell, so dialogs only declare their own content. Live
  Omarchy colours and rounding come from the Rust `Theme` QObject.
- `src/i18n/en.json` is the English catalog; `src/resources.qrc` bundles it
  with the QML files.

Read [AGENTS.md](AGENTS.md) before changing the code. For a quick visual smoke
test without a display:

```bash
QT_QPA_PLATFORM=offscreen AIBOX_GRAB_PATH=/tmp/aibox.png ./rust/target/release/aibox
QT_QPA_PLATFORM=offscreen AIBOX_GRAB_PATH=/tmp/aibox-create.png AIBOX_PREVIEW_CREATE=1 ./rust/target/release/aibox
QT_QPA_PLATFORM=offscreen cargo test --release --locked --manifest-path rust/Cargo.toml -p aibox-app --test theme_matrix -- --ignored
```

Theme visual regressions are covered by an ignored offscreen test that renders
`main`, `settings`, `create`, `wipe`, and `gallery` for all 23 fixtures and
compares a grayscale dHash plus a weighted colour-palette snapshot per screen
against
`rust/crates/aibox-app/tests/visual-baselines/theme-hashes.json`:

```bash
QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
  -p aibox-app --release --locked --test theme_visual_diff -- --ignored --nocapture
```

After an intentional visual change, refresh the baseline and then rerun without
the variable to confirm the new hashes match:

```bash
UPDATE_VISUAL_BASELINES=1 QT_QPA_PLATFORM=offscreen cargo test \
  --manifest-path rust/Cargo.toml -p aibox-app --release --locked \
  --test theme_visual_diff -- --ignored --nocapture
```

The test renders every theme twice per run, so a non-deterministic screenshot
fails before a baseline is trusted. It is skipped by `./bin/test` to keep the
default suite fast. The weekly `.github/workflows/visual.yml` job reruns it in
an Arch Linux Archive snapshot pinned to Qt 6.12.1 and the two Adwaita/JetBrains
font packages, so a Qt or font update cannot silently move the baseline; pull
requests never run it. The test harness also fixes the platform theme,
scale factor, DPI, and default font, so a developer's desktop cannot move it.

`rust/crates/aibox-app/tests/qml_lint.rs` runs `qmllint` over `src/qml/` and
compares the warning count per category with
`rust/crates/aibox-app/tests/qml-lint-baseline.json`. It fails on a new
`qmllint` error or any per-category increase, while a shrinking count is
reported as an improvement. The baseline records 2488 warnings across 4
categories on Qt 6.12.1; `unqualified` dominates because `backend`, `theme`,
and `translator` are still context properties. The test reads `QML_LINT_BIN`,
then `/usr/lib/qt6/bin/qmllint`, then `PATH`; the scheduled visual job sets
`AIBOX_REQUIRE_QML_LINT=1` so a missing tool fails there. Refresh the baseline
only after reviewing the new warnings:

```bash
UPDATE_QML_LINT_BASELINE=1 QT_QPA_PLATFORM=offscreen cargo test \
  --manifest-path rust/Cargo.toml -p aibox-app --release --locked \
  --test qml_lint -- --nocapture
```

Generated shell scripts are still checked with `bash -n` by
`rust/crates/aibox-core/tests/script_syntax.rs`; `shellcheck` is not a
dependency. If it is installed, run it manually on the `bin/` scripts as an
extra review, but a run without `shellcheck` must stay green.

## Design

- **Tokens (`Style.qml` & `theme`)**: All QML metrics come from `Style.qml` — typography (`fontCaption` 10, `fontSmall` 11, `fontBody` 12, `fontTitle` 14, `fontHeading` 16, `fontDisplay` 18), spacing (`gapXs` 2, `gapSm` 4, `gapMd` 8, `gap` 10, `padCard` 12, `padSection` 16, `padModal` 24), control heights (`controlHeight` 34, `controlHeightCompact` 28), and corner radii (`radiusSm` 3, `radiusMd` 4, `radiusLg` 8, always capped by `Math.min(..., theme.radius)`). All colours come from the live Omarchy `theme` QObject. Enforced by `qml_token_lint` and `qml_color_lint`.
- **Modals (`ModalDialog` & `ModalHeader`)**: Modals with an active `ModalHeader` Close button omit redundant `Cancel` buttons; `Close`, `Esc`, and clicking the scrim all dismiss the dialog. Each `DialogFooter` has at most one `primary` action button, placed on the right.
- **Keyboard & accessibility**: custom controls (`ActionButton`, `FlatInput`, `ChipInput`, `ToggleChip`, `CheckRow`, `SelectChip`, `SelectCard`, `MenuRow`, `SegmentedTabs`, list delegates) are in the Tab order and expose `Accessible.name`/role to screen readers; Enter activates buttons, rows and tabs, Space also toggles chips and rows, and Escape closes a modal. The `qml_accessibility_lint` test pins this contract and ten keyboard-only dialogue flows run in `qml_interactions`.
- **`qmllint` debt**: `qml_lint` ratchets warning counts per category against `tests/qml-lint-baseline.json` (now 2324: 2020 `unqualified`, 304 `missing-property`). The remaining `unqualified` warnings come from `backend`, `theme` and `translator` being QML context properties. Migrating them to module singletons needs generated `.qmltypes` and a folder-by-folder change across almost every QML file, so it is deliberately deferred rather than mixed with feature work; the long-term target is to ratchet that category to zero after each migration step. `missing-property` warnings are a `qmllint` limitation for `QtObject app` and Loader-typed sections, not misspelled properties.

## Localization

AIBox reads the active language code from `~/.config/omarchy/language` (falling back to English). To add a new language (for example Indonesian, `id`):

1. Copy `src/i18n/en.json` to `src/i18n/id.json` and translate the values. Preserve all `%n` and positional (`%1`, `%2`, ...) placeholders, and use CLDR plural form objects (such as `{"other": "..."}` or `{"one": "...", "other": "..."}`) for `%n` keys.
2. Register `<file alias="i18n/id.json">i18n/id.json</file>` in `src/resources.qrc`.
3. Run `./bin/install` and `./bin/test` to rebuild the Qt resource bundle and run the test suite (`i18n_catalog_lint` verifies that `en.json` has no orphan keys and placeholder parity is intact).
4. Write the language code (e.g. `id` or `pt-BR`) to `~/.config/omarchy/language`; `TranslatorState` reloads live.

## Uninstall

Remove the application while keeping Incus and environments:

```bash
./bin/uninstall
```

To also remove Incus and all environments:

```bash
./bin/uninstall --full
```

## License

See [LICENSE](LICENSE).

> **Note:** Setup and uninstall scripts modify host system configuration. Review them before running.

For architecture and change history, see [CATALOG.md](CATALOG.md). Repository-specific development guidance is in [AGENTS.md](AGENTS.md).
