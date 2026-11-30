# CATALOG.md — System Architecture, File Inventory, & Changelog

This document tracks all host system configurations, project files, architecture decisions, and the changelog of **AIBox** for easy maintenance, auditing, and future re-installation.

---

## 1. Host System Modifications (Omarchy / Arch Linux)

All host-level configurations are automated in [bin/setup-system](bin/setup-system) and can be reverted cleanly using [bin/uninstall](bin/uninstall).

| System Component | Path / Name | Purpose |
| :--- | :--- | :--- |
| **System Packages** | `incus`, `dnsmasq`, `xorg-xhost`, `acl`, `qemu-system-x86`, `edk2-ovmf` | System container & VM manager, local DHCP/DNS server, X11/Wayland display bridge, and POSIX ACL utilities. |
| **Subordinate UID/GID** | `/etc/subuid` & `/etc/subgid` (`root:1000000:1000000000`) | Maps container `root` to an unprivileged UID range on the Host so autonomous AI agents cannot damage the host OS. |
| **User Groups** | `incus-admin`, `kvm`, `render`, `video` (for the current user) | Grants passwordless access to Incus, hardware virtualization (`/dev/kvm`), and Intel Iris Xe GPU acceleration (`/dev/dri`). |
| **Systemd Drop-in ACL** | `/etc/systemd/system/incus.service.d/acl.conf` | Automatically applies read/write ACL permissions on `/var/lib/incus/unix.socket` when `incus.service` starts. |
| **Btrfs Storage Pool** | `default` (`/var/lib/incus/storage-pools/default`) | Native Btrfs subvolume storage pool with **Btrfs Quotas** enabled for strict per-environment disk size limits and <1s copy-on-write snapshots. |
| **Network Bridge** | `incusbr0` (`10.143.44.1/24`, IPv4 NAT enabled, IPv6 disabled) | Managed private bridge providing automatic DHCP IPv4 addresses and internet access to all environments. |
| **UFW Firewall Rules** | `ufw allow in on incusbr0` & `ufw route allow in/out on incusbr0` | Permits DHCP, DNS, and routed internet traffic from `incusbr0` through the active host UFW firewall. |
| **GPU & KVM Profile** | Incus profile `ai-gui` (`security.nesting=true`, `gpu` & `kvm` devices) | Enables nested Docker, hardware-accelerated Desktop GUI apps, and full-speed Android Emulators inside containers. |
| **Shared Workspaces** | `~/aibox/workspaces/<name>` (configurable) ⟷ `/home/workspace` | Two-way shared directory between Host and container using POSIX default ACLs (`setfacl`) and UID shifting (`shift=true`). Existing environments keep the workspace path they were created with, and their container mount is moved from `/workspace` to `/home/workspace` automatically on the next Start/Enter. |
| **App Configuration** | `~/aibox/config.json` & `~/.config/aibox/location.json` | Persists the active system root location (`location.json`), workspace and OS image storage locations, the editable OS catalog, preset titles, disk/RAM/CPU choices, defaults, and first-run completion (`config.json`). |
| **OS Image Storage** | `~/aibox/os-images` (configurable) | Offline OS image exports (`<id>` metadata + `<id>.root`) used as a fallback import source when the local Incus image is missing. |
| **Background Task State** | `~/aibox/state/` (`task.pid`, `task.meta`, `task.log`, `task.sh`, `result.json`) | Tracks detached background operations (`setsid`) so tasks survive GUI window closure and automatically re-attach on startup. |
| **Root File Access State** | `~/aibox/state/file-access/` (`<env>.json`, `<env>.log`) | PID/port of the per-environment localhost-only SFTP listener (`incus file mount --listen --no-auth`), so **Root Files** survives AIBox restarts and dead listeners are pruned on refresh. |

---

## 2. Project File Inventory (`~/Program/aibox`)

Built with Rust (edition 2021) + `cxx-qt` + Qt Quick 6, compiled via Cargo (`makepkg` for Arch packaging).
**Architecture decision:** Core rewritten in Rust (`aibox-core`); QML unchanged (`src/qml/`); `cxx-qt` binding (`aibox-app`) with tiny C++ shims for Qt APIs `cxx-qt` cannot express directly.

| File / Path | Category | Description |
| :--- | :--- | :--- |
| [rust/Cargo.toml](rust/Cargo.toml) | Workspace | Cargo workspace (`aibox-core`, `aibox-app`), version `0.3.0`. |
| [rust/crates/aibox-core/src/](rust/crates/aibox-core/src) | Source (Rust) | Pure Rust application core: `util`, `config`, `theme`, `i18n`, `secrets`, `session`, `history`, `snapshot`, `workspace`, `network`, `display`, `backup`, `health`, `provision`, `incus`, `task`, `engine`, and headless `cli`. |
| [rust/crates/aibox-core/src/util/perf.rs](rust/crates/aibox-core/src/util/perf.rs) | Source (Rust) | Public best-of-N helper that times the calling thread's CPU time, used by the parse, history, and palette performance guards and by the resilience integration tests so a busy or throttled machine cannot fail them. |
| [rust/crates/aibox-core/tests/resilience.rs](rust/crates/aibox-core/tests/resilience.rs) | Integration Test | ENOSPC export/import/snapshot/restore and native atomic writes through command and writer stubs, interrupted detached-task recovery, 200-environment/10k-history/5k-diff CPU-bounded load guards, fixed refresh command count, and legacy config/history/secrets/task/theme fixtures under `tests/fixtures/legacy/`. |
| [rust/crates/aibox-core/tests/golden/](rust/crates/aibox-core/tests/golden) | Golden Fixtures | Committed `.jsonl` parity fixtures replayed by `aibox-core` `golden.rs`. |
| [rust/crates/aibox-core/tests/](rust/crates/aibox-core/tests) | Integration Tests | `script_syntax.rs` parses every generated shell script with `bash -n`, `archive_security.rs` extracts adversarial workspace tarballs (`../`, absolute paths, escaping symlinks, hardlinks), `secrets_failure.rs` stubs `incus` through `PATH` to cover failed/successful secret pushes (canary redaction, `0600` host file, `0400` remote, temp-file cleanup) and atomic store write failures, `secrets_store_integrity.rs` covers exact `0600`/`0700` store modes, corrupt and truncated JSON, atomic failed environment writes, path-traversal names, cross-process writers, idempotent assignment/visibility/deletion, and an env-file round-trip property test, `properties.rs` runs seeded xorshift property tests over pure parsers/normalizers (names, sizes, auto-snapshot timestamps, rsync itemize, diff excludes, allowlist entries, secret redaction, backup manifest round-trip and `entries_from_values`), `i18n_catalog_lint.rs` checks QML `qsTr` parity with `en.json`, `file_size_lint.rs` enforces the 1500-line ceiling, `backup_integrity.rs` exercises archive cache fingerprints, manifest SHA-256 cross-checks, export space boundaries, orphan detection/cleanup containment, scheduled backup retention, and hostile tar link targets with a real GNU `tar`, `e2e_lifecycle.rs` runs the real lifecycle scripts against a stateful fake `incus` (create, clone, snapshot, export/import, wipe, rollback), `task_lock_concurrency.rs` races eight real processes on the task lock to pin stale/reused PIDs, crash recovery, live-PID reattach, and the release contract, `rust/crates/aibox-core/tests/workspace_security.rs` exercises root file access state paths/PIDs/ports and bounded failure details, clipboard paste containment and pruning, extra-mount validation/quoting through a fake `incus`, and per-file diff symlink escapes on real directory trees, `session_security.rs` covers ANSI chunk splits, UTF-8-safe 200 KB session caps, canary redaction, and retention pruning containment, `cli_e2e.rs` and `cli_config_e2e.rs` run `up`/`run`/`exec`/`enter`/`svc`/`snapshot`/`healthcheck`/`completions` against the stateful fake Incus and pin config precedence/migration, `core_hotspots.rs` isolates environment-dependent path behavior with `EnvGuard` and `TempDir`, `health_checks.rs` covers host/Incus health checks, cadence caching, watchdog and idle decisions, and pool overcommit math through a recording `StubRunner`, `services_contract.rs` covers systemd/OpenRC parsing, unit-name validation, service script quoting, and system-state diffs, `network_adversarial.rs` covers allowlist parsing/resolution, hostile ACL script quoting through a fake `incus`, kernel egress log formats and limits, and localhost port validation/allocation races, and `theme_palette_invariants.rs` pins the 49 palette tokens, deterministic derivation, per-mode contrast, cache bounds, and theme-parser hardening, `settings_migration.rs` pins v1→v2 settings migration, unknown-key preservation, and atomic save failure, and `theme_palette_golden.rs` snapshots the theme palette. Shared helpers live in `tests/common/mod.rs`; the fake `incus`, CLI harness, and `StubRunner` live in `tests/support/`. |
| [rust/crates/aibox-app/src/main.rs](rust/crates/aibox-app/src/main.rs) & [lib.rs](rust/crates/aibox-app/src/lib.rs) | Source (Rust) | Process entry point dispatching `--redact-session` and headless CLI in Rust, and calling `aibox_gui_main` for the QML GUI. |
| [rust/crates/aibox-app/src/qt_backend*.rs](rust/crates/aibox-app/src/qt_backend.rs) | Source (Rust) | `cxx-qt` `Backend` QObject wrapping `Engine` and GUI state, split by feature module (`config`, `secrets`, `snapshot`, `workspace`, `network`, `backup`, `health`, `provision`, `sessions`, `task`). |
| [rust/crates/aibox-app/src/qt_theme.rs](rust/crates/aibox-app/src/qt_theme.rs), [qt_translator.rs](rust/crates/aibox-app/src/qt_translator.rs) & [qt_watcher.rs](rust/crates/aibox-app/src/qt_watcher.rs) | Source (Rust) | `cxx-qt` `Theme` and `TranslatorState` QObjects backed by a shared debounced directory watcher (`notify`) and Hyprland rounding query. |
| [rust/crates/aibox-app/src/qt_convert.rs](rust/crates/aibox-app/src/qt_convert.rs) | Source (Rust) | `serde_json::Value` to `QVariant` / `QVariantList` / `QVariantMap` / `QStringList` converters. |
| [rust/crates/aibox-app/src/qt_backend_runtime.rs](rust/crates/aibox-app/src/qt_backend_runtime.rs) | Source (Rust) | `Backend` QObject lifecycle, runtime catalog, demo state, and UI/path helpers. |
| [rust/crates/aibox-app/cpp/main.cpp](rust/crates/aibox-app/cpp/main.cpp) | Source (C++) | QML GUI entry point (`aibox_gui_main`) setting up `QGuiApplication` + `QQmlApplicationEngine`. |
| [rust/crates/aibox-app/cpp/shim/](rust/crates/aibox-app/cpp/shim) | Source (C++) | Tiny C++ shims (`translator_shim.{h,cpp}`, `clipboard_shim.{h,cpp}`, `qml_helpers.{h,cpp}`, `test_helpers.{h,cpp}` for QObject/smoke/gallery entry points, and `qml_test_support.{h,cpp}` + `qml_test_scenarios.{h,cpp}` for the QML scenario helpers and dialog/component scenarios, plus `qml_test_keyboard.{h,cpp}` for the ten keyboard-only dialog flows). |
| [rust/crates/aibox-app/tests/](rust/crates/aibox-app/tests) | Integration Tests | Offscreen Qt/QML integration tests (`backend_qobject.rs` for QObject/signal/async tests, `backend_invokables.rs` driving real `#[qinvokable]` bodies through generic JSON dispatch against a TempDir + fake `incus`, `backend_contract.rs` for the invokable/allowlist/golden contract, `qml_smoke.rs` loading `qrc:/Main.qml`, all settings sections, and all dialogs with zero-warning enforcement, `qml_interactions.rs` (34 scenarios) driving dialog validation, ten keyboard-only dialog flows, empty/filled lists, error banners, init/first-run flows, settings toggles, shortcuts, Escape order, focus return to the trigger, modal Tab/back-tab traps, and the static accessibility contract (`qml_accessibility_lint.rs`) through `aibox_test_qml_scenario`, `shortcut_contract.rs` keeping `ShortcutMap.qml`, `HelpOverlay.qml`, and the README shortcut table in sync, `qml_color_lint.rs` enforcing zero hardcoded colors or legacy tokens in `src/qml/`, `qml_lint.rs` gating `qmllint` warning counts per category against `qml-lint-baseline.json`, `theme_matrix.rs` for ignored offscreen screenshot matrix generation, and `theme_visual_diff.rs` comparing dHash plus palette fingerprints for main, settings, create, wipe, and the ComponentGallery against `tests/visual-baselines/theme-hashes.json`). |
| [rust/crates/aibox-app/tests/qml-lint-baseline.json](rust/crates/aibox-app/tests/qml-lint-baseline.json) | Test Baseline | Per-category `qmllint` warning counts (2324 across 2 categories at Qt 6.12.0 after session 32; originally 2355 across 6) recorded by `qml_lint.rs`; a category may shrink but never grow. |
| [src/qml/Main.qml](src/qml/Main.qml) | Source (QML) | Application window shell: state properties, dialog visibility, keyboard shortcuts, first-run overlay, and composition of the extracted panels and dialogs. |
| [src/qml/components/](src/qml/components) | Source (QML) | Reusable controls and design tokens. `Style.qml` (registered by `qmldir`) is the single source for surfaces, spacing, type scale, radii, control sizes and modal metrics. `ModalDialog` is the shared modal shell; `ActionButton`, `FlatInput`, `ChipInput`, `SizeUnitChips`, `ModalHeader`, `MenuRow`, `TagBadge`, `MeterBar`, `SegmentedTabs`, `SelectChip`, `SelectCard`, `CheckRow`, `ResourceMeterCard`, `BrandMark` and `SlidersIcon` are shared building blocks. |
| [src/qml/dialogs/](src/qml/dialogs) | Source (QML) | Modal overlays: Create, Clone, Environment Actions, First Run, Wipe, Restore, Change Review, Help, History, Egress, Ports, Mounts, Edit Quotas, Backups, Secrets, Stale Report, Tools. |
| [src/qml/panels/](src/qml/panels) | Source (QML) | Main layout: `AppHeader`, `StatusBanner`, `MainContent` composition, `EnvironmentList`, `EnvironmentInspector`, `NetworkModeCard`, `AutostartCard`, `DesktopIntegrationCard`, `AudioCard`, `GpuVideoCard`, `HostServicesCard`, `ExtraDevicesCard`, `SnapshotsCard`, `OsCatalogPanel`, and `SettingsPanel` with its `settings/` sections (locations, storage pool, OS catalog, create options, safety). |
| [src/resources.qrc](src/resources.qrc) | Resource | Bundles QML and translation catalogs directly into the `aibox` binary. |
| [src/i18n/en.json](src/i18n/en.json) | Localization | English source strings and plural rules. |
| [pkgbuild/PKGBUILD](pkgbuild/PKGBUILD) | Packaging | Arch Linux package definition (`0.3.0`) installing `/usr/bin/aibox`, license, SVG icon, and `.desktop` entry. |
| [pkgbuild/aibox.desktop](pkgbuild/aibox.desktop) | Launcher | Desktop entry for the Omarchy App Launcher (`Super + Space`). |
| [pkgbuild/aibox.svg](pkgbuild/aibox.svg) | Asset | Scalable SVG application icon. |
| [bin/setup-system](bin/setup-system) | Script | Automated host setup script for Incus, Btrfs storage pool, UFW rules, and GPU/KVM profile. |
| [bin/build](bin/build) | Script | Compiles the `aibox-app` binary into `rust/target/release/aibox` via `cargo build --release --locked -p aibox-app`. |
| [bin/test](bin/test) | Script | Runs `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, then `cargo test --workspace --release --locked` (default), `--lib --tests` (`--fast`), or `cargo nextest run` plus doctests (`--nextest`, falling back to `cargo test` when nextest is absent), with `QT_QPA_PLATFORM=offscreen`. The `--nextest` path uses the `slow` profile and marks tests over 10 s in the final summary. |
| [bin/integration](bin/integration) | Script | Opt-in runner for the real-host suite: exits with a clean skip unless `AIBOX_REAL_HOST=1`, verifies `cargo` and a reachable `incus`, picks a writable Btrfs scratch when possible, runs `cargo test -p aibox-core --release --locked --test real_host -- --ignored --nocapture --test-threads=1`, and sweeps leftover `aibox-it-*` instances and ACLs from prefix markers on `EXIT`/`INT`/`TERM`. Never used by `./bin/test` or CI. |
| [rust/crates/aibox-core/tests/real_host.rs](rust/crates/aibox-core/tests/real_host.rs) | Integration Test | Ignored, opt-in scenarios against a real Incus host: capability preflight, create/start/exec/stop/delete from a cached local image, host ↔ guest workspace roundtrip with spaces, paired Incus + Btrfs workspace snapshot/restore, export/SHA-256/import with archive index, ACL lifecycle, and KVM/DRI passthrough. `RealHostGuard` deletes only names with the suite's unique `aibox-it-<pid>-<nanos>-<counter>` prefix and skips cleanly on missing capabilities. |
| [rust/crates/aibox-core/tests/packaging.rs](rust/crates/aibox-core/tests/packaging.rs) | Integration Test | Packaging and sandbox install contracts: pins `PKGBUILD` `pkgver` to the workspace version, package file list/dependencies and `makepkg --printsrcinfo`, desktop entry fields plus locale-catalog parity and `desktop-file-validate`, SVG well-formedness (optional `xmllint`), and a full `bin/install` → `bin/uninstall` round-trip under a temporary `DESTDIR`/`HOME`/`XDG_*` sandbox that asserts file modes, preserved user data, and an untouched real home. Also exercises `aibox theme render-icon` into sandbox paths. |
| [bin/coverage](bin/coverage) | Script | Wraps `cargo llvm-cov` for `aibox-core` (default) or `aibox-app` (Rust only): summary, `--lcov [FILE]`, and `--check [FILE]` against the package baseline (`rust/coverage-baseline.txt`, or `rust/coverage-app-baseline.txt` with `-p aibox-app`), failing on a drop above 0.5 points. |
| [bin/mutants](bin/mutants) | Script | Safe bounded `cargo mutants` runner: requires a clean tree, accepts only globs inside the committed `examine_globs`, writes its config and `mutants.out` to a scratch directory outside the repo, runs in place per file/shard, and restores any source still carrying the mutation marker on exit or interrupt. Copy mode is unavailable because `aibox-core` includes `pkgbuild/aibox.svg.tpl` from outside the Cargo workspace. |
| [rust/.config/nextest.toml](rust/.config/nextest.toml) | Test Config | nextest profiles: `default` keeps `fail-fast = false`, `retries = 0` (no retries that hide flaky tests), and a 240 s hard timeout (`slow-timeout` 120 s, `terminate-after = 2`); `slow` inherits it but only marks tests over 10 s so the slowest ones are reported without failing. |
| [rust/.cargo/mutants.toml](rust/.cargo/mutants.toml) | Test Config | cargo-mutants scope: `util/shell.rs`, `util/names.rs`, `util/size.rs`, `provision/`, `backup/`, `secrets/`, `workspace/diff/`, and `snapshot/`, with `aibox-core` tests under `--release --locked` and a 120 s minimum timeout. |
| [rust/crates/aibox-app/tests/backend_contract.rs](rust/crates/aibox-app/tests/backend_contract.rs) | Integration Test | Qt-free contract test that parses every `#[qinvokable]`, golden dispatcher arm, and `.jsonl` row; fails on uncovered invokables, orphan dispatchers/rows, and stale allowlist entries. The invokable allowlist is empty and a regression test keeps it empty. |
| [rust/crates/aibox-app/tests/backend_invokables.rs](rust/crates/aibox-app/tests/backend_invokables.rs) | Qt Test | Custom harness that drives the core `Backend` invokables through the generic C++ shim against a temporary project and a stateful fake `incus`. |
| [rust/crates/aibox-app/tests/backend_domains.rs](rust/crates/aibox-app/tests/backend_domains.rs) | Qt Test | Same harness for backups, workspace diff/restore/mounts, network, secrets, sessions, snapshot/health, config, provisioning, and terminal entry, including demo and error paths. |
| [rust/crates/aibox-app/tests/support/backend_harness.rs](rust/crates/aibox-app/tests/support/backend_harness.rs) | Test Support | Shared fixture for both invokable harness binaries: project root, fake `incus`, stubbed desktop helpers, and a private `AIBOX_SECRETS_PATH`. |
| [.github/workflows/mutants.yml](.github/workflows/mutants.yml) | CI | Weekly/manual `Mutation testing` workflow: Arch container, pinned `cargo-mutants 27.1.0`, eight shards of `rust/.cargo/mutants.toml`, and uploaded `mutants.out/` reports. |
| [rust/coverage-baseline.txt](rust/coverage-baseline.txt) | Test Baseline | Stored `aibox-core` line-coverage percentage used by the CI ratchet. |
| [rust/coverage-app-baseline.txt](rust/coverage-app-baseline.txt) | Test Baseline | Stored `aibox-app` (Rust Backend only) line-coverage percentage used by the CI ratchet. |
| [.github/workflows/ci.yml](.github/workflows/ci.yml) | CI | Pull-request Arch Linux container: `./bin/test`, cached cargo tools and `rust/target`, `cargo llvm-cov nextest` lcov reports for `aibox-core` and `aibox-app`, the `coverage-lcov`/`coverage-app-lcov` artifacts, and both coverage ratchets. |
| [bin/fuzz](bin/fuzz) | Script | Runs the nightly `rust/fuzz` targets with a fixed libFuzzer seed from the committed seeds (`--seconds=N`, `--build`, optional target names); never used by `./bin/test`. |
| [rust/fuzz/](rust/fuzz) | Fuzz Harness | Standalone Cargo workspace with `cargo-fuzz` targets `incus_list_parse`, `cli_parse_args`, `backup_manifest`, `i18n_catalog`, `backup_archive`, `manifest_toml`, and `theme_toml`, plus a committed seed corpus under `fuzz/seeds/` (about 150 KB) and a small `Cargo.lock`. |
| [.github/workflows/fuzz.yml](.github/workflows/fuzz.yml) | CI | Weekly and manual `Fuzz` workflow: nightly toolchain, `cargo-fuzz`, stable clippy over `aibox-core --features fuzzing`, 60 seconds per target, artifact upload on failure. |
| [.github/workflows/visual.yml](.github/workflows/visual.yml) | CI | Weekly and manual `Visual regression` workflow: Arch container pinned to the `2026/11/27` Archive snapshot (Qt 6.12.0, Adwaita Sans, JetBrainsMono Nerd Font), runs `theme_visual_diff -- --ignored` and the `qmllint` baseline; never a pull-request gate. |
| [bin/install](bin/install) | Script | Standard installation entry point; builds the application and installs it into `~/.local/` (`~/.local/bin/aibox`, desktop entry, icon, and license) without `sudo`, or builds/installs the Arch Linux package with `--system`. In sandbox mode (`AIBOX_INSTALL_SKIP_BUILD=1` or `AIBOX_TEST_MODE=1`) it skips dependency installation and the build, rebases destinations under `DESTDIR`, and takes the binary from `AIBOX_INSTALL_BINARY`. |
| [bin/uninstall](bin/uninstall) | Script | Cleanly removes the user-local `aibox` installation and any legacy `aibox` pacman package (with `--full` option to also remove Incus, UFW rules, and all containers). In sandbox mode (`AIBOX_TEST_MODE=1`) it skips the pacman branch and honours `DESTDIR`/`XDG_*` paths. |
| [AGENTS.md](AGENTS.md) | Agent Policy | Mandatory workflow, repository layout, style rules, and maintenance guidance for human and AI contributors (English, no emoji). |

---

## 3. Changelog

### Parser, Display, Snapshot, and Workspace Coverage (session 36)

- **Parser and Incus list**: unit tests now cover hash/change detection against
  a real `.snapshots` tree, active-rate reparse, `parse_json`, OS-name
  fallbacks, autosnap/autostop/idlestop/record overrides, login-user
  validation, network-mode inference from eth0 ACLs, workspace device fallback,
  `.pre-subvol`, snapshot totals and the workspace filesystem cache. Wire
  tests pin flexible scalar visitors, duplicate snapshot keys and typed errors.
- **Display**: batched `session_bridge_script` coverage (wayland/x11,
  pulse+pipewire+cookie, appearance mount, D-Bus runtime dir, printer) is
  checked with `bash -n`; other tests disable every bridge in a VM spec and
  clean up ephemeral proxies. D-Bus auth proxy tests cover the NUL-prefixed
  `NEGOTIATE_UNIX_FD` reply, multi-entry addresses, stale-socket replacement
  and parent creation.
- **Snapshots, workspace and palette**: deterministic mtime comparison for
  `workspace_unchanged_since_last_snapshot`, listing/orphan edges, qgroup and
  cache JSON apply, palette mode/mix defaults, `load_colors_and_palette`
  candidate paths and `format_dump`. Diff preview covers symlinks, dirs, FIFOs
  and the 512 KB limit; restore covers parent creation, symlink-escape and
  special-file guards. File-access tests pin state roundtrip, live/dead
  listener pruning, the failure-log cap and port selection.
- **Production fix**: `apply_cached_snapshot_sizes` now sets the changed flag
  only when the merged `snapshotSizes` or `workspaceSnapshotSizes` JSON value
  actually differs from the existing value; it previously returned `true` for
  any non-empty cache. Merge precedence (cached wins), keys, signatures and
  ordering are unchanged. `SnapshotSizeCache::apply_to_envs` documents that it
  returns `true` only on a real change, matching the typed
  `apply_to_environment` contract.
- **Measured coverage**: `aibox-core` **95.15%** line coverage (36494 LH /
  38353 LF), up from 94.54%. Missed lines before -> after:
  `incus/list/parse.rs` 74 -> 31, `display/dbus_auth_proxy.rs` 57 -> 54,
  `snapshot/workspace.rs` 54 -> 41, `display/plan.rs` 52 -> 20,
  `snapshot/sizes.rs` 52 -> 56, `workspace/file_access.rs` 57 -> 28,
  `workspace/diff/restore.rs` 44 -> 41, `incus/list/wire.rs` 42 -> 33,
  `workspace/diff/file.rs` 33 -> 12, `theme/palette/mod.rs` 43 -> 26.
  `snapshot/sizes.rs` LF grew because the new test module is counted as source;
  covered production lines increased.
- **Ratchet**: `rust/coverage-baseline.txt` moved from 94.54 to **95.15**
  because the +0.61-point gain meets the 0.5-point threshold; `--check`
  passed against the old baseline. Verification was targeted: format, clippy
  and module-filtered `--lib` tests. The full suite, `./bin/install`,
  mutation, fuzz, real-host and visual jobs were not run.

### Privacy Guard for Personal Identifiers

- **Rule**: `AGENTS.md` now forbids committing real usernames, device/host names, home paths, machine-specific project paths, IP addresses, emails, and tokens; neutral placeholders such as `/home/user`, `/home/workspace`, `$HOME`, `example-host`, and `demo` are required.
- **Fixture scrub**: the lifecycle-monitor JSON sample and the login-username tests now use `demo` / `Demo.User` instead of a real account name. Behaviour is unchanged; the tests still cover mixed case, underscores, dashes, and digits.
- **Enforcement**: `rust/crates/aibox-core/tests/privacy_lint.rs` scans `src/`, `bin/`, `pkgbuild/`, `rust/crates/`, `README.md`, `CATALOG.md`, and `AGENTS.md` for `/home/<name>` and `/Users/<name>` paths and fails on any segment outside the generic placeholder list. It is a cheap static test with no new dependency.
- **History note**: the older fixture strings remain in Git history; this change only prevents new leaks and cleans the current tree.

### Full Verification and Coverage Ratchet (Batch 3 close-out)

- **Full suite**: `./bin/install` built and installed the release binary, `./bin/test` passed the whole workspace, `./bin/test --nextest` reported **823 passed / 12 skipped** (real-host and slow visual tests stay opt-in), and the visual/`qmllint`/`theme_matrix` checks passed.
- **Measured coverage**: `aibox-core` **92.89%** line coverage (35730 lines, 2539 missed) and `aibox-app` **79.36%** (6937 lines, 1432 missed), both measured with `cargo llvm-cov` and both above the previous gates.
- **Ratchet**: `rust/coverage-baseline.txt` moved from 86.67 to **92.89** and `rust/coverage-app-baseline.txt` from 50.30 to **79.36**, so future regressions fail the gate instead of passing silently. The 0.5-point tolerance is unchanged.
- **Mutation testing deferred**: the weekly `mutants.yml` workflow and `bin/mutants` stay documented, but mutation triage is no longer part of the active plan. It rebuilds the crate and re-runs the whole suite per mutant (~2 minutes each, 1653 mutants), which is too slow to finish alongside coverage work; remaining survivors will be handled by the scheduled weekly shards rather than an interactive session.

### Engine, Config, Provision, Backup and Secret Store Coverage (session 35)

- **Engine**: unit tests now exercise the parallel snapshot fetcher (all
  catalog/pool flag combinations, fallback queries, and both daemon-error
  messages), incremental parsing with disk alert levels and catalog fallback,
  stderr-bearing failed script history, and lazy history loads.
- **Config and provisioning**: manifest tests cover VM/GUI/headless detection,
  port bindings, malformed and duplicate TOML, scalar/array escape paths, and
  reconcile branches for allowlists, secrets and new port forwards. Config
  tests pin default repair, tolerant number/string parsing, clamping and
  fallback paths. Lifecycle tests cover template start rejection, start/stop
  rollback ordering, template marking/teardown, and display/env fallbacks.
- **Backup and secrets**: new inline tests cover compression codec variants and
  the gzip fallback in a fresh process, manifest write pre-flight errors,
  scheduled-backup decisions, SHA-256 chunk boundaries, store lock contention,
  permission repair, and invalid-path/name rejection.
- **Measured coverage**: `aibox-core` **94.54%** line coverage (35072 LH /
  37097 LF), up from 93.64%. Missed lines in the target files went from
  100/57/43/69/61/38 to 25/18/18/2/23/27 for `engine.rs`,
  `config/manifest.rs`, `config/model.rs`, `provision/lifecycle.rs`,
  `backup/export.rs`, and `secrets/store.rs`. No golden rows or public
  state/archive formats changed.
- **Ratchet**: `rust/coverage-baseline.txt` moved from 93.64 to **94.54**
  (gain ≥ 0.5 points) and passed `--check`. Verification was targeted:
  `cargo fmt --all --check`, `cargo clippy -p aibox-core --all-targets`,
  module-filtered `--lib` tests, `backup_integrity`, `secrets_store_integrity`,
  `cli_config_e2e`, `file_size_lint`, and `privacy_lint`. The full suite,
  mutation, fuzz, real-host and visual jobs were not run.

### CLI Dispatch, History, and Session Coverage (session 34)

- **CLI parsing**: a pure unit test matrix now covers malformed and duplicate
  options, alias forms (`-h`, `-y`), missing/blank option values, unsupported
  flag/command combinations, positional arity for every subcommand, duration
  unit bounds, `parse_command_name`, `argv_without_program`, and
  `is_cli_invocation`. Each rejected case asserts a usage exit code instead of
  relying on golden fixtures.
- **Dispatch and history**: direct tests pin `require_environment` refresh
  failures, task-lock contention, quiet vs streamed progress, success/failure
  history records, and the `Command::None` usage path. History tests add
  JSON-wrapped unread counts, demo/empty log reads, blocked/unchanged seen
  markers, non-file cleanup, all supported timestamp formats, legacy `.json`
  pruning, and duration recording.
- **Sessions and E2E**: temporary-directory tests cover recording path
  uniqueness and `0700` modes, wrap-command fallbacks, corrupt/stale index
  rebuilds, non-epoch session timestamps, timing files outside the sessions
  root, and `redact_session_main` with both global and per-environment stores
  plus retention pruning. CLI E2E adds timeout 137, prepare failure and warning
  paths, size-probe failures in `snapshots`, and newest-workspace-snapshot
  selection in `diff`.
- **Measured coverage**: `aibox-core` **93.64%** line coverage (33926 LH /
  36229 LF), up from 92.89%. Target
  files went from 150/117/86/78/57/49/43 uncovered lines to 36/73/75/49/25/67/18
  for `cli/parse.rs`, `session.rs`, `cli/mod.rs`, `history.rs`,
  `cli/commands/env.rs`, `cli/commands/mod.rs`, and `cli/commands/snapshot.rs`
  respectively. The `cli/commands/mod.rs` source line count grew because its
  new inline test module is counted with production source.
- **Ratchet**: `rust/coverage-baseline.txt` moved from 92.89 to **93.64**
  (gain ≥ 0.5 points). Verification was targeted: `cargo fmt --all --check`,
  `cargo clippy -p aibox-core --all-targets -- -D warnings`, `cli::` and
  `history::` unit filters, `cli_e2e`, `session_security`, and `file_size_lint`.
  The full suite, mutation, fuzz, real-host and visual jobs were not run.

### Resilience, Load, and Legacy State Upgrade (session 33)

- **ENOSPC without a full disk**: a new `tests/resilience.rs` drives export,
  import, snapshot and workspace-restore scripts against stubbed `incus`, `tar`
  and `btrfs` commands that write partial output and exit with `No space left on
  device`. The export case keeps a pre-existing manifest byte-identical and
  proves `verify_backup_archive` rejects the partial archive instead of
  publishing it; import keeps the old workspace and never reports completion;
  a failed system snapshot stops before the workspace snapshot; a failed restore
  leaves neither a `.restore-tmp` nor a `.restore-old` directory. A writer stub
  returning the real `ENOSPC` errno through `atomic_write_with` pins the shared
  guarantee: the previous file stays byte-identical and no `*.tmp.*` survives.
  Blocked-parent variants prove the same for the secrets store, operation
  history, seen marker and session redaction.
- **Interruption and restart**: a detached task running under fake `incus` is
  reattached while live, then killed as a process group. Reattaching afterwards
  persists a `failed` `result.json`, consumes `task.meta` and leaves no active
  lock, so a replacement task starts immediately. A legacy `task.meta` missing
  `targetEnvName`, `downloadingOsId` and `reason` parses with serde defaults and
  never sticks the lock. In `backend_domains.rs`, the first `Backend` is freed
  mid-task and a fresh one configured on the same state dir: it attaches to the
  identical `task.pid` and process set, cancels cleanly and leaves no task
  process behind.
- **Load guards**: 200 environments, 10 000 history entries and a 5 000-entry
  diff are timed with `util/perf.rs` best-of-N thread CPU time (measured bests:
  about 12 ms, 20 ms and 9 ms per operation on this host), with generous budgets
  so a busy parallel suite cannot fail them. A 5 001st diff entry truncates at
  the documented cap. A `StubRunner` refresh of 200 environments calls
  `incus list` exactly once and an unchanged list produces no environment
  change.
- **Legacy fixtures**: `tests/fixtures/legacy/` holds v0/v1 config, mixed
  history JSONL, legacy array-format secrets and `<env>` secrets, an old
  `task.meta` and a minimal `colors.toml`. Round-trip tests assert that new
  fields get defaults, unknown config fields survive save/reload, old secret
  values remain loadable, and no old data is deleted by a load. The migration
  policy is documented in `README.md`; no public state format changed.
- **Verification**: `cargo fmt --all --check`, clippy for both crates with
  `-D warnings`, targeted `resilience`, `cli_config_e2e` and `settings_migration`
  (29 tests) plus `backend_domains` (21 scenarios) pass. No production bug was
  found that needed a code fix; the magic-only check for manifest-less legacy
  archives is a documented limit. The full suite was not run (on-request only).

### QML Accessibility Contracts and Lower `qmllint` Baseline (session 32)

- **Accessibility**: every primary custom control now has an explicit
  accessible identity and a keyboard path. `ActionButton` (buttons and dialog
  close), `FlatInput` and `ChipInput` text fields, `ToggleChip`, `CheckRow`,
  `SelectChip`, `SelectCard`, `MenuRow`, `SegmentedTabs` page tabs, the
  environment list delegate and the history entry delegate declare
  `Accessible.role`, `Accessible.name`, `Accessible.description` where useful,
  and `activeFocusOnTab`; Return/Enter and Space activate them through the
  existing `clicked()`/`toggled()`/`selected()` signals. Icon-only header
  buttons got explicit names (`Settings`, `Keyboard Shortcuts`) and the modal
  close button is named `Close dialog`. New strings are in `src/i18n/en.json`.
  The Tab binding keeps a focused item tabbable while it becomes disabled so
  Qt does not emit "Cannot set activeFocusOnTab to false once item is the
  active focus item".
- **Static contract**: the new
  the offscreen `qml_test_keyboard` shim and the new `qml_accessibility_lint` test pin an explicit list
  of controls and named objectNames (no heuristic scan) and verifies that
  accessible strings exist in the English catalog. `qml_interactions.rs` adds
  ten keyboard-only scenarios (create, clone, ports, mounts, quotas, backups,
  tools, settings/safety, help and restore): Tab reaches the primary action,
  Enter activates it, Escape closes the dialog. The pre-existing
  `focus_return` flake was addressed at the harness cause (activate the
  offscreen window and give the focus-tracking `Connections` a full event turn
  before opening the modal), not by relaxing its assertion.
- **Warnings**: at Qt 6.12.0, `Quick.layout-positioning` 26 → 0,
  `id-shadows-member` 2 → 0, `property-override` 1 → 0 and `unresolved-type`
  1 → 0, a 100% reduction of the 30 non-`unqualified`, non-`missing-property`
  warnings. Layout fixes use `Layout.preferred*`/`Layout.maximum*` instead of
  `width`/`height` on layout-managed children; `MainContent`'s id no longer
  shadows the `app.mainContent` property; `ResourceMeterCard` reuses `Card`'s
  `title`; the gallery imports `QtQuick.Controls.Material`. `unqualified`
  2021 → 2020. `qml-lint-baseline.json` was lowered to 2324 warnings in two
  categories and is never raised.
- **`missing-property` audit**: 304 warnings name 88 distinct members. 81 are
  real properties/functions declared in `AppState.qml`; the remaining three
  names are `reload` (QML section functions behind a `Loader`),
  `activeFocusItem` (`QQuickWindow`) and `layoutDirection`
  (`Qt.application`). No misspelled property was found. These warnings are a
  `qmllint` limitation for `property QtObject app` and C++/Loader-typed
  objects, not application bugs.
- **`unqualified` decision — defer**: the 2020 remaining warnings come from
  `backend`, `theme` and `translator` being QQmlEngine context properties
  (`cpp/main.cpp`, `test_helpers.cpp`). Migrating them to
  `qmlRegisterSingletonInstance` plus an explicit module URI would also need
  generated `.qmltypes` so `qmllint` can resolve the Rust `#[cxx_qt]` QObjects,
  and would touch nearly every QML file plus both engines. That is too large
  and risky to mix with an accessibility change, so it is deliberately not
  attempted here. Long-term target: register the three objects as module
  singletons folder by folder, generate/ship `.qmltypes`, then ratchet the
  `unqualified` baseline to zero with `qml_lint` after every step.
- **Verification**: `cargo fmt --all --check`,
  `cargo clippy -p aibox-app --all-targets -- -D warnings`,
  `/usr/lib/qt6/bin/qmllint -I src/qml` (0 errors), the targeted multi-binary
  QML test run (34 interactions, 2 smoke, 2 lint, 3 accessibility) and the
  `i18n_catalog_lint` test pass. Visual/theme matrix tests were not run: no
  theme token or palette changed. The full suite was not run (on-request only).

### Safe Mutation Triage and Notes Cleanup (session 31)

- **Safe wrapper**: `bin/mutants` requires a clean working tree, accepts only `--file` globs inside the committed `examine_globs`, generates a scratch config and output directory outside the repository, runs cargo-mutants in place per file or shard, and restores any source still carrying `~ changed by cargo-mutants ~` after a normal exit or an interrupt. It never commits `mutants.out*`. Copy mode was removed because `aibox-core` includes `pkgbuild/aibox.svg.tpl` from outside the Cargo workspace, so cargo-mutants' scratch copy fails its unmutated baseline build; `--jobs` is also incompatible with `--in-place`. The committed `rust/.cargo/mutants.toml` and `mutants.yml` were not changed.
- **Measured coverage**: `cargo mutants --list` generates 1653 mutants at this HEAD (1586 at the session-25 baseline). Session 31 ran two bounded targets: `backup/mod.rs` (9 mutants, 6 killed) and `backup/schedule.rs --shard 1/4` (7 mutants, 4 killed); one rejected copy-mode attempt tested zero mutants. Cumulative triage is roughly 150/1653 (≈9%), far short of the 50% goal. The remaining `backup/*`, `secrets/*`, `snapshot/*`, `workspace/diff/*`, `provision/*`, `util/size.rs`, and the other `backup/schedule.rs` shards are left to the weekly eight-shard CI job and a later session; no scope was narrowed and no coverage claim was inflated.
- **Survivors**: `parse_env_array` in `backup/mod.rs` had three survivors (`vec![]`, `vec![Default::default()]`, and a deleted array match arm); `json_wrappers_forward_nonempty_environment_arrays` now feeds a real JSON array through both JSON wrappers. `systemd_quote` in `backup/schedule.rs` had three survivors (deleted newline/CR, backslash, and quote arms); `systemd_quote_escapes_quote_and_backslash_and_drops_line_breaks` pins the exact escaping. For each group a mutant was applied by hand, the new test failed, and the source was restored. No survivor was skipped, and no product algorithm was changed to kill a cosmetic mutant.
- **Equivalent/documented limits**: the `libc::WEXITED | libc::WNOWAIT` → `^` mutant in `secrets/inject.rs` remains behaviourally equivalent (disjoint flag bits) and is documented here rather than skipped. The `[REDACTED]` marker can contain a short secret as a substring; it does not leak the original value and canary tests avoid that collision, so the marker stays as-is.
- **Notes triage**: every entry in `temp/NOTES.md` now has a final status. Five `selesai` entries were normalized to `sudah ditangani di sesi N`, one entry without a status gained one, and four entries stay `baru` with explicit reasons: remaining mutation scope, QML focus flake, rsync quick-check semantics, and the 92% coverage target.
- **Verification**: targeted `cargo fmt --all --check`, `cargo clippy -p aibox-core --all-targets -- -D warnings`, and both new unit-test filters are green. The full suite was not run.

### Core Coverage Hotspots Closed With Behavior Tests (session 27)

- **No golden churn**: every new assertion checks an observable effect (state transition, file content/mode, command order, parsed result, or returned error). No `*.jsonl` row was added or regenerated.
- **Time and parsing edges**: `util/time.rs` now pins Qt-style local/UTC/compact/epoch stamps; `snapshot/sizes.rs` covers non-object JSON entries, missing/negative/overflow sizes, malformed `du`/`btrfs qgroup` rows, cache idempotence, typed and JSON cache merges; `incus/catalog.rs` and `incus/list/metrics.rs` cover invalid catalog payloads, alias/properties matching, CPU ranges, percent clamping, counter resets, and time-based fallbacks.
- **Filesystem and archive integrity**: `backup/import.rs` verifies gzip/zstd magic, truncated and empty archives, manifest version/digest checks, SHA-256 and size mismatches, legacy header fallback, import guards, and sidecar deletion; `provision/resources.rs` rejects every invalid quotas combination and covers VM/host swap script paths; `util/paths.rs` pins location-file precedence, unsafe workspace parents, executable-bit lookup, and atomic-write abort/error cleanup.
- **Streaming and secrets**: `task/progress.rs` covers progress verbs with and without a pending environment, oversized line buffers, log-tail redaction/replacement, truncated logs, and cancellation results; `secrets/state.rs` covers corrupt/missing store recovery, deduplicated value caches, scoped resolution, demo→real transitions, and typed mutator errors; `session.rs` pins recording overrides, ANSI/UTF-8-safe truncation, log reading, and deletion containment.
- **D-Bus auth proxy without a real bus**: `display/dbus_auth_proxy.rs` now exercises explicit `SCM_CREDENTIALS`, local `NEGOTIATE_UNIX_FD` rejection, two parallel clients through the real listener, clean client disconnect, and invalid listen parents using only `UnixListener`/`UnixStream` inside temp directories.
- **CLI dispatch**: `cli_e2e.rs` adds start/stop idle, missing, and busy paths; snapshot listing with system/workspace sizes and orphans; restore scope fallback; workspace diff rendering and rsync failures; exec summary/timeouts; recorded terminal entry; and backup-schedule cadence errors. A new `core_hotspots.rs` isolates environment-dependent path tests with `EnvGuard` and `TempDir`.
- **Measured result**: every file in the session-27 table is now ≥85% line coverage (`util/time.rs` 100.0, `snapshot/sizes.rs` 89.6, `backup/import.rs` 95.1, `display/dbus_auth_proxy.rs` 90.9, `secrets/state.rs` 85.1, `task/progress.rs` 92.1, `provision/resources.rs` 99.1, `cli/commands/env.rs` 89.8, `cli/commands/snapshot.rs` 87.1, `cli/commands/backup_schedule.rs` 85.6, `incus/list/metrics.rs` 98.2, `incus/catalog.rs` 98.5, `session.rs` 88.2, `engine.rs` 86.1, `util/paths.rs` 91.3). Total `aibox-core` is 89.57%, short of the 92% goal because the remaining uncovered lines are concentrated in out-of-scope script/IO modules; details are in `temp/coverage-baseline.md` and `temp/NOTES.md`.
- **Verification**: `cargo fmt --all --check`, `cargo clippy -p aibox-core --all-targets -- -D warnings`, and 127 targeted unit/integration tests pass. The full suite was not run (on-request only). Two pre-existing failures in `cli::tests::cli_check_and_diff_json_and_text_outputs` and `workspace::diff::rsync::tests::real_rsync_detects_added_modified_deleted_and_honors_excludes` were confirmed on clean HEAD, recorded in `temp/NOTES.md`, and excluded from the coverage measurement.

### Packaging and Sandbox Install Round-Trip (session 30) (`tests/packaging.rs`)

- **Package contract**: `pkgbuild/PKGBUILD` `pkgver` is pinned to the `[workspace.package] version` in `rust/Cargo.toml`; the test checks the four installed files, their modes, the required `depends`, and, when `makepkg` is present, `makepkg --printsrcinfo` output. The correct invocation is `cd pkgbuild && makepkg --printsrcinfo`; `makepkg -p pkgbuild` fails because `-p` expects a file in the current directory.
- **Launcher and icon**: the desktop entry must declare `Type=Application`, `Icon=aibox`, `Exec=aibox %f`, and `StartupWMClass=aibox`, and any `Name[...]`/`Comment[...]` qualifier must have a matching `src/i18n/<locale>.json`. The stale Danish (`[da]`) strings were removed because that catalog no longer exists. Both SVG assets are checked structurally, with stricter `xmllint`/`desktop-file-validate` runs when those tools are available.
- **Sandbox install/uninstall**: `bin/install` and `bin/uninstall` gained a test mode (`AIBOX_INSTALL_SKIP_BUILD=1` / `AIBOX_TEST_MODE=1`, `DESTDIR`, and relative `XDG_*` paths) that skips pacman, `bin/build`, and the post-install icon refresh; `bin/install` can take its binary from `AIBOX_INSTALL_BINARY`. A round-trip test asserts installed file modes (`0755` binary/hook, `0644` desktop/icon/license), the rebased `Exec` and hook paths, removal of all installed files on a non-`--full` uninstall, preservation of config/state data, and that the real `$HOME` is byte-for-byte unchanged. `aibox theme render-icon` is exercised with explicit and XDG-default sandbox outputs.
- **Verification**: `cargo fmt --all --check`, `cargo clippy -p aibox-core --all-targets -- -D warnings`, the targeted `--test packaging` run (7 passed), `makepkg --printsrcinfo`, and shell syntax checks all pass. `shellcheck` is not installed and was skipped. The full suite was not run (on-request only).

### Opt-In Real-Host Integration Suite (session 29) (`tests/real_host.rs`, `bin/integration`)

- **Opt-in only**: eight ignored tests in `rust/crates/aibox-core/tests/real_host.rs` require `AIBOX_REAL_HOST=1` and `--ignored`; `./bin/test`, nextest, and CI never run them. `bin/integration` skips cleanly with an explanation when the env guard is absent, checks `cargo`/`incus`, runs the suite single-threaded, and sweeps leftover prefixes from marker files on `EXIT`/`INT`/`TERM`.
- **Non-destructive by construction**: every object name starts with `aibox-it-<pid>-<nanos>-<counter>`; a `RealHostGuard` registry only tracks names that pass a strict prefix check, removes snapshots, instances, and ACLs on every path, and deletes a scratch directory under `AIBOX_INTEGRATION_DIR`. Workspace paths may contain spaces; a cached local image is reused so no download or public network is involved.
- **Coverage**: host preflight (daemon, Btrfs driver, cached image, KVM, `/dev/dri`, `ai-gui`, D-Bus, systemd user), create/start/exec/stop/delete, host ↔ guest workspace roundtrip with spaces, paired system + Btrfs workspace snapshot/restore/delete with a pre-restore copy, export/SHA-256/archive-index/import roundtrip, network ACL rule/attach/detach/delete, and KVM/DRI passthrough. Missing capabilities print `SKIP` with a reason instead of failing.
- **Runner hardening**: the command helper drains stdout and stderr on separate threads while waiting with a deadline, so listing a large export archive cannot deadlock on a full pipe; the export scenario releases the source before import because a copied NIC keeps its volatile MAC and Incus rejects a duplicate.
- **Verification**: `cargo fmt --all --check`, `cargo clippy -p aibox-core --all-targets -- -D warnings`, the default `cargo test --test real_host -- --nocapture` (all tests ignored), `./bin/integration` without the guard (clean skip), and `AIBOX_REAL_HOST=1 ./bin/integration` on this host (8 passed with real Incus, no leftover instances/ACLs/scratch). The full suite was not run (on-request only).

### Security Decisions and Residual Guards (session 28) (`workspace/diff/{restore,rsync,file}.rs`, `backup/{scripts,orphans}.rs`, `secrets/{state,store,inject}.rs`)

- **1 — snapshot symlinks (decision A)**: `restore_single_file` now refuses a snapshot symlink whose absolute or relative target resolves outside the workspace, before writing anything. In-workspace relative links stay restorable. This closes the session-02 note; the old test that expected an outside-pointing link to be recreated was updated to assert rejection and no written link.
- **2 — rsync status mapping**: rsync runs snapshot → workspace, so `*deleting` means a file that exists only in the workspace (`added`), `>f+++++++++`/`cd+++++++++`/`cL+++++++++` mean a file that exists only in the snapshot (`deleted`, restorable), and `>f.st......` stays `modified`. An interim change in this session inverted those two cases; it was caught by the real-rsync unit test and corrected before the session closed. The `+`/`-`/`~` glyphs in `ChangeReviewDialog.qml` stay pinned by a source contract in `qml_interactions.rs`, and the **Restore this file** button appears for the `deleted`/`modified` entries that still exist in the snapshot. The `diff.jsonl` fixtures keep their original direction semantics; only the six `Backend::isSafeItemizePath` rows below were added.
- **3 — itemize path guard**: `./foo` is accepted as a normal rsync spelling of `foo` and normalized before storage; NUL bytes, `.`/`..` components, and absolute paths are rejected by delegating to the same `is_safe_relative_path` used by restore. Six `Backend::isSafeItemizePath` golden rows pin the contract. No other golden file changed.
- **4 — manifest JSON escaping**: shell-generated manifests now interpolate `envName` through a `serde_json` string literal instead of raw `printf '"%s"'`, so quotes, backslashes, newlines and Unicode stay valid JSON without changing the public manifest format. Archive basenames keep their existing shell-level `\`/`"` escaping.
- **5 — per-environment secret permissions**: `save_environment_secret`, `delete_environment_secret` and `set_environment_local_secret_enabled` now repair `0640`/`0644` stores to `0600` before reading values, mirroring the global path but never consuming a secret from a loose file. Rejected writes leave the old file byte-identical and unchanged in mode.
- **6 — temp secret fallback**: an invalid `XDG_RUNTIME_DIR` now falls back to a dedicated `0700` `aibox/` directory under the temp dir instead of writing a bare file next to unrelated temp files. A symlink or non-directory at that location is refused with `TempFile`; the `0600` file is still removed after push success and failure.
- **7 — residual guards**: `validate_orphan_path` also rejects a symlinked allowed root or parent component, so lexical paths cannot hide a deletion outside the permitted directory; `validate_extra_mount_path` and the `file_access` PID guard already resolved symlinks and checked `/proc/<pid>/cmdline`, and now have explicit contract tests.
- **Verification**: `cargo fmt --all --check`, clippy for both crates with `-D warnings`, and targeted `workspace_security`, `backup_integrity`, `secrets_failure`, `golden`, `script_syntax`, `backend_contract`, and `qml_interactions` runs pass. The full suite was not run (on-request only).

### App Coverage Gate and Domain Invokable Harness (`bin/coverage`, `.github/workflows/ci.yml`, `tests/backend_domains.rs`, `tests/support/backend_harness.rs`, `tests/backend_contract.rs`)

- **Measured baseline**: `aibox-app` line coverage was 50.30% (3401/6762 lines) with the Batch 3 harness. The new `rust/coverage-app-baseline.txt` stores `50.30`, and `./bin/coverage -p aibox-app --check` compares against it (0.5-point tolerance) using the same rule as the core gate.
- **CI gate**: the pull-request workflow now produces `lcov-app.info` with `cargo llvm-cov nextest -p aibox-app`, uploads it as `coverage-app-lcov`, and runs `./bin/coverage -p aibox-app --check lcov-app.info` after the core ratchet. `bin/coverage` picks `lcov-app.info` and `rust/coverage-app-baseline.txt` automatically for `-p aibox-app`.
- **Shared harness**: `tests/support/backend_harness.rs` owns the project fixture, the stateful fake `incus` (now also answers `export` so export/wipe verification passes), stubs for `xdg-open`, `xdg-terminal-exec`, `journalctl`, `sudo`, and `notify-send`, and redirects `AIBOX_SECRETS_PATH` into the temporary project. No test opens a real file manager, terminal, notification, or secrets store.
- **Domain scenarios**: `tests/backend_domains.rs` adds 17 scenarios covering backup scan/space/export/import/wipe/delete and orphans; workspace diff streaming, per-file diff, single-file restore, extra mounts, root file access, and paste; network modes, CIDR allowlists, egress recording/logs, and port forwards; global and per-environment secrets; recorded sessions and operation logs; snapshot lifecycle, display/audio/D-Bus/device toggles, pool helpers; settings persistence and validation; create/clone/start-stop/resources/prefetch; and terminal entry. Expected failures (audio/D-Bus off, non-Btrfs conversion) are asserted as errors instead of silent successes.
- **Contract**: every `#[qinvokable]` now has a harness trace, so the `backend_contract.rs` allowlist shrank from 42 entries to zero, and `allowlist_does_not_grow` fails if an entry is added back. `invokable_harness_corpus` reads both harness binaries.
- **Measured result**: `aibox-app` line coverage is now 78.74% (5315/6750). Every `qt_backend_*` module is above 60%: backup 86.0, workspace 73.7, network 63.9, secrets 90.5, sessions 69.4, task 62.6, snapshot 91.4, health 91.4, config 79.9, provision 73.5, refresh 82.4, runtime 85.9, watch 76.4, and the `Backend` shell 98.4. The committed baseline stays at the measured 50.30 for a staged ratchet (max +0.5 point per change).
- **Verification**: targeted runs of `backend_contract`, `backend_invokables`, and `backend_domains` pass, along with `cargo fmt --all --check` and `cargo clippy -p aibox-app --all-targets -- -D warnings`; the full suite was not run for this session. `qml_interactions` has a pre-existing offscreen focus flake under parallel coverage load, recorded in `temp/NOTES.md`.

### Targeted Verification by Default, Full Suite on Request (`AGENTS.md`, `README.md`)

- **Default**: every feature, fix, or test change adds or updates the tests that cover it, then runs only those tests (format, the touched crate's clippy, and the relevant test file or filter). A change without related tests is not finished.
- **Full suite only on request**: `./bin/install`, `./bin/test`, `./bin/test --nextest`, coverage (`aibox-core` and `aibox-app`), and the visual/QML matrix run only when the user explicitly asks. They are not part of the normal per-change workflow and are not run automatically at the end of a batch.
- **Reporting**: normal changes report exactly which targeted tests ran and state that the full suite was not run. Failures found during an on-demand full run are fixed before reporting; out-of-scope issues go to `temp/NOTES.md`.
- **Documentation**: `temp/README.md`, `temp/PLAN-batch3.md`, and sessions 26–33 now describe targeted verification per session and an on-request full run.

### Coverage Runs Skip CPU-Time Performance Guards (`src/history.rs`, `src/incus/list/mod.rs`, `src/theme/palette/mod.rs`)

- **Regression found by coverage**: `cargo llvm-cov nextest` instruments the crate and inflates thread CPU time, so the three best-of-five guards failed under the coverage job even though `./bin/test` was green. Each guard now carries `#[cfg_attr(coverage, ignore = "coverage instrumentation distorts CPU-time performance guards")]`; normal builds still enforce the 2 ms, 20 ms, and 3 ms budgets, while the coverage job skips only those three tests.
- **Verification**: `cargo llvm-cov nextest -p aibox-core` passes with 694 tests and 5 skipped; measured line coverage is 90.35% for `aibox-core` and 50.28% for `aibox-app`.

### Mutation Triage of Backup, Snapshot, Provision, and Secrets Modules (`rust/crates/aibox-core/src/{backup,snapshot,provision,secrets}`, `README.md`)

- **Bounded per-module runs**: the committed 1586-mutant scope (eight `examine_globs`) needs hours per run, so it was triaged one module at a time through a scratch `--config` outside the repository that repeats the profile keys and lists only the target files; the committed scope was not narrowed. Runs and results: `provision/templates.rs` + `snapshot/scripts.rs` 32 mutants (25 killed), `provision/autostart.rs` 13 (11), `backup/mod.rs` 9 (4), `backup/scripts.rs` 7 of 32 before the run was interrupted (all killed), and `provision/user.rs` + `secrets/{inject,error,mod}.rs` 73 (61 killed, 1 unviable). 134 mutants were tested; the 25 survivors are all closed below.
- **Backup**: `backups_dir_path`, `detect_orphans_json`, and `build_stale_report_json` had no test that read their output, so replacing their bodies survived. `backup/mod.rs` now pins the `/backups` suffix and a malformed/non-array JSON degradation plus an orphan and stale report round-trip. `space.rs` gained inline tests for the 100 MiB margin boundary, `i64` overflow, symlink-skipping directory walks (including dangling and directory links), ancestor and root resolution, demo-mode display strings, and a blank-workspace estimate.
- **Snapshot**: `build_set_auto_snapshot_script`, `build_set_workspace_snapshot_script`, and `build_delete_pre_subvol_backup_script` were entirely untested; they now assert the exact `user.aibox.autosnap`/`user.aibox.wssnap` keys, stage markers, and quoted cleanup path. `create_snapshot_script` dropped a redundant `include_workspace &&` conjunct (the mutant turned the guard into an equivalence no test could observe), and a new test covers both the paired and unpaired workspace snapshot paths.
- **Provision**: the autostart test now asserts the exact `incus config set` line, so priority/delay `0` are unset instead of written as `0`, and the priority-only/delay-only cases are separate mutants. `provision/user.rs` gained coverage for 32-character truncation, unsupported-character replacement, leading-digit prefixing, underscore preservation, blank/absent `XDG_RUNTIME_DIR`, and shell-quoted hostile usernames.
- **Secrets**: `secrets/error.rs` has its first tests: `SecretNotFound` names the environment when scoped and `From<SecretsError> for String` keeps the rendered message. `secrets/inject.rs` pins env-file quoting and invalid-name skipping, `/dev/shm` path uniqueness, `--uid`/`--gid`/`--mode 0400` argument order, the `0600` temp file, the timeout kill path, and the `XDG_RUNTIME_DIR` fallback for a directory that cannot accept a new file (`/proc/sys/kernel`, which also works when the suite runs as root). The `waitid` poll loop moved its exit decision into `waitid_is_done(rc, errno)`, a pure predicate the tests drive with success, `EINTR`, and other errors.
- **Equivalent mutant**: `libc::WEXITED | libc::WNOWAIT` → `^` in `secrets/inject.rs` is equivalent because the two flag bits are disjoint; `libc` has no `BitOr` alternative that avoids the mutant, so the survivor is documented here instead of narrowing the scope.
- **Verification**: every survivor above was re-applied by hand and the new test fails on it before the original code is restored; `./bin/install` and `./bin/test` pass with no new warnings.

### CI Flake Hardening, Scheduled Visual Job, and `qmllint` Baseline (`.github/workflows/visual.yml`, `tests/qml_lint.rs`, `src/util/perf.rs`, `src/history.rs`, `src/incus/list/mod.rs`, `src/theme/palette/mod.rs`)

- **Scheduled visual job**: `.github/workflows/visual.yml` runs weekly and manually in an Arch container pinned to the `2026/11/27` Archive snapshot (Qt 6.12.0, `adwaita-fonts` 51.0, `ttf-jetbrains-mono-nerd-basic` 3.5.1). It reruns the 23-theme x 5-screen `theme_visual_diff -- --ignored` baseline and the `qmllint` baseline, and it never runs on a pull request.
- **`qmllint` baseline**: `tests/qml_lint.rs` counts `qmllint` warnings per category and fails only on a new error or a per-category increase against `tests/qml-lint-baseline.json`. The committed baseline is 2324 warnings across 2 categories on Qt 6.12.0 (2020 `unqualified` from `backend`, `theme`, and `translator` context properties and 304 `missing-property`); the original 2355 warnings also included 26 `Quick.layout-positioning`, two `id-shadows-member`, one `property-override`, and one `unresolved-type`, all removed in session 32. Shrinking counts are reported as improvements, and `AIBOX_REQUIRE_QML_LINT=1` turns a missing tool into an error in the scheduled job.
- **Benchmark hardening**: the 20-instance Incus parse guard, the 1000-entry history load/count guard, and the palette derivation guard now measure thread CPU time and assert on the fastest of five batches (`util/perf.rs`), so scheduler preemption and a busy parallel suite cannot fail them. The named 2 ms and 20 ms budgets are unchanged; the palette ceiling moves from 1 ms to 3 ms because its old absolute budget assumed turbo clocks and failed at 16% CPU scaling.
- **Slow-test reporting**: nextest keeps `retries = 0`; the new `slow` profile and `./bin/test --nextest` mark tests above 10 s in the final summary without failing the run. `shellcheck` remains an optional manual check; generated scripts stay gated by `bash -n` in `script_syntax.rs`.

### Palette Invariants, Contrast Guards, Cache Bounds, and Legacy Settings (`rust/crates/aibox-core/tests/theme_palette_invariants.rs`, `tests/settings_migration.rs`, `src/theme/parse.rs`)

- **Palette invariants**: `color_tokens()` is pinned to exactly 49 unique tokens in documented order across all 23 fixtures and every mode, and the JSON wire keys are asserted to match that list and to carry the same QML hex values. `derive_palette` must return byte-identical results for identical input through both the uncached and cached paths, while mode override and high contrast must actually change it.
- **Alpha and dump round-trip**: every token is opaque except `scrim`/`scrimStrong`, which must stay translucent and ordered; `with_alpha`/`to_qml_argb` clamp negative, oversized, `NaN`, and infinite opacity. `format_dump()` is parsed back into `(token, hex)` pairs that must decode to the derived `Rgba` and print the exact `N.NN:1` card ratio for opaque tokens only.
- **Contrast**: `validate_palette_contrast` must be clean for all 23 fixtures across six mode/high-contrast combinations (previously four). High contrast is proven to raise ratios (AAA 7:1 text, 3:1 borders and chart hues) rather than only recoloring, and a deliberately broken palette reports the expected `textPrimary`/`borderStrong`/`chart1`/`onDanger` violations with their 1.00 actual and documented minima.
- **Cache**: hit/miss counters, `len`/`is_empty`, and identical values on hits are pinned; the derive cache is filled past its 64-entry bound to prove it clears instead of growing, and the content cache is proven to skip reparsing on hits and evict its oldest entry at the bound. Both caches use synthetic `ThemeColors` and fixture text, so no file mtime matters.
- **Theme parser**: missing fields, invalid hex (`#GGGGGG`, 5/7/8-digit, unquoted, empty), comments, section headers, indentation, single quotes, CRLF, duplicate keys (first wins, a malformed first value still allows a later valid one), and `read_key`/`read_string_key` strictness are covered; garbage `ThemeColors` strings still derive a contrast-safe palette.
- **Bug fix (`theme/parse.rs`)**: a UTF-8 BOM before the first key was treated as part of the key name, so a BOM-prefixed `colors.toml` silently ignored its first color. `read_key`, `read_string_key`, and `parse_colors` now strip a leading BOM, and BOM+CRLF parses identically. Golden palette snapshots are unchanged.
- **Settings migration**: legacy v1 JSON (implicit, `schemaVersion: 0`, negative, or malformed) gains the v2 defaults without leaking migration keys into `extra`; a future schema version is preserved and written back explicitly; unknown keys survive load/save/reload; wrong types are either rejected (`Invalid(root)`, `Parse`) or ignored field by field; numeric bounds clamp; required `Off`/`Host` swap entries are restored; a failed atomic save leaves the previous config byte-identical with no temp file; identical saves skip the rewrite; and `parse_config_json` matches the checked loader, giving `config/settings/mod.rs` real coverage.

### Network Allowlist, ACL, Egress, and Port Adversarial Coverage (`rust/crates/aibox-core/tests/network_adversarial.rs`, `src/network/{allowlist,acl}.rs`)

- **Seventeen offline scenarios**: allowlist parsing/resolution, Incus ACL script generation, kernel egress logs, and localhost port validation. Resolution uses `StaticResolver`; ACL scripts pass `bash -n` and then run against an `incus` stub that records NUL-separated argv, so quoting is proven from the argv the stub receives; port tests bind only `127.0.0.1:0` with bounded retries and a deadline instead of a fixed sleep.
- **Allowlist**: domains/hosts/IPv4/IPv6/CIDRs, duplicate and mixed separators, empty lines and `#` comments, private/rebinding rejection with warnings, resolver failure warnings for IPv4-only and dual-stack resolution, and a seeded 200-case property test proving random input never panics and always yields safe, unique, deduplicated entries.
- **Bug fix (`network/allowlist.rs`, `network/acl.rs`)**: `#` now starts a line comment, and rejected tokens are surfaced by `parse_allowlist_entries_with_warnings`. `setNetworkMode`/`setEgressRecording` fail with `Invalid allowlist entry: <token>` instead of silently narrowing the list, and an egress-recording allowlist is stored normalized (no comments or duplicates) in `user.aibox.netallow`.
- **ACL**: hostile environment names, allowlist text, and CIDRs (`;`, `$(...)`, backticks, quotes, newlines) keep their exact argv; a failing `incus network acl rule add` aborts before `user.aibox.netmode`/`user.aibox.netallow` are written; offline mode pins the `none` device and deletes both ACLs; diffs deduplicate and tolerate garbage JSON; port-forward scripts keep hostile names and device names intact.
- **Egress**: ISO-8601, syslog, and `[uptime]`-prefixed lines, IPv6 canonicalization, missing/range/non-numeric `DPT` placeholders, unparsable destinations kept verbatim, truncated tails, `maxEntries` clamping (0/negative), newest-first ordering, the 4096-key retention cap, partial-line incremental reads, empty-filter resets, and malformed JSON envelopes.
- **Ports**: held and released loopback ports, host 1024–65535 and guest 1–65535 boundaries (0, negative, 65536, `i32::MIN/MAX`), URL/device boundaries, and a four-thread allocator race that never chooses the same port. No network, real Incus, btrfs, or desktop session is used.

### Health Checks, Cadence, Watchdog, Idle, Pool, and Service Parser Coverage (`rust/crates/aibox-core/tests/health_checks.rs`, `tests/services_contract.rs`, `tests/support/stub_runner.rs`)

- **Recording stub runner**: `tests/support/stub_runner.rs` implements `CommandRunner` with a table or closure of `(program, args) -> CommandOutput`, logs every command and socket probe, injects socket writability, and answers unplanned commands with exit code 127 instead of silent empty output. No test calls systemd, OpenRC, Incus, UFW, or `findmnt`, and watchdog/idle cases use explicit `now_ms` instead of sleeping.
- **Seventy new offline tests**: 54 in `health_checks` and 16 in `services_contract` cover the lowest-coverage health and service modules from the baseline.
- **Host checks**: group membership success, missing groups, failed `id` (unknown user), UFW inactive/active/partially configured, and workspace probe coverage for Btrfs `user_subvol_rm_allowed`, non-Btrfs mounts, failed `findmnt`, lookalike option tokens, and walking up to the nearest existing parent.
- **Incus checks**: socket ACL pass/deny with the exact managed path, daemon reachability with the cached list payload and stderr detail, bridge dry-run/fix/re-check (including a create that exits zero but leaves the bridge missing), pool capacity at the strict 85/95 boundaries, degradation when the daemon is down, `--bytes` fallback to human units, and quota summation with `[OVERCOMMITTED]`.
- **Cadence cache**: startup runs every check once, poll reuses static results verbatim while re-running only `incus_daemon`/`pool_capacity`, `should_fix` forces static checks even during a poll, `invalidate` clears entries and both timestamps, and `checked_at_ms` tracks the static/dynamic halves independently.
- **Watchdog**: healthy→warn→critical→healthy transitions notify only on level increases and re-arm through the 5-point hysteresis band, threshold/previous-level clamping, one auto-stop target per batch with `auto_stopping` reported accurately, busy/stopped/opted-out exclusions, three-sample CPU/RAM streaks, and auto-stop script quoting for hostile environment names.
- **Idle policy**: `user.aibox.idlestop` parsing (inherit/off/1–1440), effective-minute clamping, blocker precedence (`stopped`, `template`, `disabled`, `busy`, `exec-session`, `port-forwards`), half-window warning for one-minute thresholds, CPU-spike resets, fallback timestamps, negative-percent clamping, and normalized policy scripts.
- **Pool math**: exact capacity boundary, negative/zero requests, saturating overflow, high-usage and unbounded-quota messaging, malformed/non-array JSON, quota totals that saturate at `i64::MAX`, and `to_value` alert levels.
- **Services**: systemd/OpenRC parsers on empty, short, tabbed, malformed, unknown-state, and multi-runlevel output; exact `__MGR:` dispatch; `is_valid_unit_name` rejection of `;`, `$()`, backticks, whitespace, paths, quotes, newlines, leading dashes, and over-length names; nested `sh -c` quoting for action/log/list/capture scripts; log line clamping; and system-state capture/parse/diff/format for added and removed packages, services, and ports.
- **Bug fix (`health/checks/host.rs`)**: when `id -nG` fails (unknown user or broken NSS), the groups check now reports `Could not inspect groups for '<user>'.` instead of falsely listing every required group as missing. Golden fixtures were replayed unchanged.

### CLI Manifest, Ephemeral Run, and Config Migration E2E (`rust/crates/aibox-core/tests/cli_e2e.rs`, `tests/support/fake_incus.rs`)

- **Twenty offline CLI scenarios**: the new `cli_e2e` binary drives `cli::execute_with` against the stateful fake Incus for `up` (create, in-place reconcile, unrelated environments untouched, `--dry-run`, invalid/duplicate keys, rollback), `run --ephemeral --from` (success, Ctrl-C-like exit 130, clone failure, `--keep-on-fail`, missing template), `exec`/`enter` argv forwarding and exit codes with a workspace path containing spaces, `svc` (systemd/OpenRC lists, logs, unsafe units, unknown actions, stopped environments), `snapshot`/`snapshots`/`restore` plus the shared delete script, `healthcheck` (`--set`, `--off`, text/JSON, auto-restart, usage errors), `check --fix` safe-repair boundaries, and `completions`/`--help`; `cli_config_e2e` covers precedence and migration separately so it needs no Incus.
- **`aibox up --dry-run`**: prints the create or reconcile script and returns success without acquiring the task lock, creating an instance, or touching the workspace. Bash, zsh, and fish completions and the `up` help text document the option.
- **Strict manifest validation**: duplicate keys (including a repeated `[environment] name`) now fail with `Line N: duplicate key '...'` instead of silently keeping the last value.
- **Legacy settings entry point**: `config::settings::parse_config_json` now uses the same v1→v2 migration and defaults as `config.json` loading, so JSON without newer fields no longer fails with `missing field` errors while unknown keys remain preserved.
- **Fake Incus fidelity**: the stub understands `--format=json`, `restart`, `config get`, and option-first `delete --force <name>`, emits canned `incus exec` output for service/health checks, and its list helpers use local variables so multiple instances form valid JSON.
- **Config coverage**: tests pin `AIBOX_LOCATION_FILE` → `XDG_CONFIG_HOME` → `HOME` precedence, `~`/relative location paths, project `aibox/` versus legacy `.aibox/`, `AIBOX_SECRETS_PATH`, legacy config defaults, unknown-key preservation, corrupt-file non-destruction, and byte-identical failed atomic saves.

### Dialog and Shared-Component QML Coverage (`rust/crates/aibox-app/tests/qml_interactions.rs`, `cpp/shim/qml_test_*.{h,cpp}`, `tests/theme_visual_diff.rs`)

- **Sixteen new offscreen scenarios** run through `aibox_test_qml_scenario`: `backups_import_selection`, `backups_focus_trap`, `history_tabs`, `stale_confirm_flow`, `ports_validation`, `mounts_validation`, `egress_empty_state`, `quotas_validation`, `network_allowlist_editor`, `restore_options`, `tools_flow`, `stop_dialog`, `first_run_dialog`, `help_overlay_content`, `focus_return`, and `environment_selection`. They cover empty/filled lists, form validation and error banners, selection-gated buttons, the inline stale-report confirmation, the Tools shortcut flow, the blocking first-run modal, scrollable shortcuts, and template badges, alongside the original eight.
- **Scenario harness split**: the shared tree walkers, key/click helpers (including real mouse clicks for `MouseArea` option rows), tab/back-tab containment, and visible-text collection live in `cpp/shim/qml_test_support.{h,cpp}`; every scenario lives in `cpp/shim/qml_test_scenarios.{h,cpp}` and is dispatched from `aibox_test_qml_scenario`. `test_helpers.cpp` keeps the QObject, smoke, gallery, and render entry points under the 1500-line ceiling.
- **Focus return to the trigger**: `DialogHost` remembers the last focused main-window control and, after the last modal closes, defers a `forceActiveFocus()` back to it (skipping destroyed shells). `focus_return` fails without the change.
- **First-run coverage without demo fixtures**: `first_run_dialog` is the only scenario that loads with `AIBOX_DEMO_MODE=0`; `configure()` runs with Incus hidden from `PATH` so no background workers start, submits an unwritable target built from a blocker file (root-safe), and proves Escape cannot dismiss the blocking modal.
- **Layout stability**: `wait_for_visible_item` performs a one-pixel window resize when a lazily loaded dialog shows implicit child widths, mirroring a real window-manager layout pass instead of weakening the size assertions.
- **Gallery visual baseline**: `theme_visual_diff` now fingerprints `gallery` (the `ComponentGallery` screen) for all 23 themes; the baseline gained only the new `gallery` entries after two identical renders per theme.
- **QML test anchors**: dialogs and panels gained `objectName`s only (no visual or behavioural change); the share of `qmllint` warnings is unchanged (2356 warnings, 0 errors) and no new `qsTr()` strings were introduced.

### Backend Invokable Harness and Demo Duplicate Validation (`rust/crates/aibox-app/tests/backend_invokables.rs`, `cpp/shim/test_helpers.{h,cpp}`, `tests/backend_contract.rs`)

- **Generic invokable shim**: `aibox_test_backend_invoke(backend, method, args_json, out, len)` resolves an invokable by name and argument count, converts each JSON value to the declared `QString`/`int`/`bool`/`QStringList`/`QUrl`/`QVariant` parameter, dispatches through `QMetaObject::metacall` (no ten-argument cap, unlike `QMetaMethod::invoke`), and returns an `{"ok":…,"value":…}` envelope. `aibox_test_backend_property` exposes any QObject property as JSON for assertions.
- **Real invokable bodies under test**: the new `backend_invokables` custom harness (13 scenarios) drives URL conversion, selection/focus flags, create/clone duplicate and empty-name validation, demo duplicate validation, history acknowledge/clear, path-guarded recording deletion, backup deletion with manifest sidecar, unknown OS download rejection, clipboard/secret guards, invalid/unknown-environment action paths, and real detached-task effects (snapshot creation, pre-subvolume backup removal, template marking, extra-device config, GPU probe, cached image removal) against a stateful fake `incus`.
- **Demo duplicate validation**: `Backend::existing_environment_names()` merges `engine.environments` with `demo_environments`; create/clone now reject duplicate names in demo mode through the backend instead of relying only on QML buttons (NOTES sesi 08).
- **Contract tightening**: `backend_contract.rs` now accepts only call-shaped references (`.<name>(` / `-><name>(`), plus exact names in the invokable harness, so unrelated string literals cannot count as coverage. Reviewed all 28 dispatcher-less entries: 25 are now exercised by the harness and 3 external-launch helpers keep an explicit reason. The allowlist dropped from 76 to 42 entries and gained a `allowlist_does_not_grow` ceiling test.
- **No new runtime dependency, no QML change, no golden fixture change.**

### Workspace Runtime and D-Bus Auth Security (`rust/crates/aibox-core/src/workspace/`, `src/display/dbus_auth_proxy.rs`, `src/session.rs`, `tests/workspace_security.rs`, `tests/session_security.rs`)

- **Paste folder containment**: `prepare_pasted_image_path` refuses a `.aibox-paste` that is a symlink or a non-directory (and re-checks after `create_dir_all`), and `prune_stale_pasted_images` returns without following a symlinked paste folder and only removes regular files found by `lstat`, so pruning can never delete a link target outside the workspace.
- **Absolute extra mounts**: `validate_extra_mount_path` rejects relative paths before `is_dir`, because a relative path resolved against the GUI/CLI working directory instead of the intended host folder. Mount scripts keep quoting every name/path/device argument; the new tests run them through `/bin/bash` with a fake `incus` to prove hostile names (`'; touch …`, `$(…)`, backticks, spaces, newlines) arrive as single argv entries and `bash -n` accepts every script.
- **Bounded root-file failure detail**: `read_file_access_failure_detail` reads only the final 64 KiB of the listener log, reports the last non-empty line, caps it at `MAX_FAILURE_DETAIL_CHARS` (240) on a UTF-8 boundary, and degrades non-UTF-8 output to a lossy string instead of returning nothing or echoing an unbounded line.
- **D-Bus auth address hardening**: `parse_bus_path` rejects a percent-decoded NUL byte (which `connect(2)` would truncate) in addition to empty paths, bad escapes, non-UTF-8 escapes, and `unix:abstract`/TCP addresses. New `UnixStream::pair()` tests drive `handle_client` against a fake bus socket and prove that only `AUTH EXTERNAL`/`DATA` lines before `BEGIN` are rewritten, the binary tail (including non-UTF-8 and auth-looking bytes) is forwarded byte-for-byte, `NEGOTIATE_UNIX_FD` gets a local `ERROR`, and an unterminated auth stream over 16 KiB fails with `InvalidData` without forwarding anything.
- **Session tail and retention safety**: `format_recorded_session_text` drops leading UTF-8 continuation bytes after the tail/raw window cut so a multi-byte character is never replaced with `U+FFFD`. `prune_recorded_sessions` skips symlinked environment directories and drops index entries whose log/timing paths resolve outside the sessions root, so a tampered `sessions.idx` cannot make retention delete a host file. Real `TempDir` tests pin per-environment and total-byte caps, the hostile-index case, and canaries that straddle the 64 KiB redaction chunk boundary.
- **Tests and fixtures**: `tests/workspace_security.rs` (16 tests) and `tests/session_security.rs` (7 tests) are new; `dbus_auth_proxy` inline tests grew to 16. No runtime dependency was added and no golden fixture changed.

### Provision, Lifecycle, and Task Resilience (`rust/crates/aibox-core/src/provision/`, `src/task/`, `src/incus/list/`, `tests/e2e_lifecycle.rs`, `tests/task_lock_concurrency.rs`, `tests/script_syntax.rs`)

- **Partial-launch rollback**: the create script now probes `incus info "$NAME"` before `incus launch` and wraps the launch in `if ! ...; then`. When the launch fails after creating the instance (start rejected by KVM, storage, or quota), the trap sets `ROLLBACK_INSTANCE=1` only if the name did not exist before, then `incus delete --force` and both network ACL deletes run. A pre-existing instance with the same name is never deleted. Only the launch block of the six `Backend::createEnvironmentScript` golden rows changed; `args` and every other line are byte-identical.
- **Quota bounds**: `is_valid_size_spec` now rejects zero and `i64`-overflowing sizes (for example `0GiB` and `99999999999999999999GiB`) in addition to negative and wrong-unit values, so create, clone, update, and swap validation fail with `InvalidDiskQuota`/`InvalidRamLimit` before any `incus launch` argument is built.
- **Zombie PIDs**: `is_pid_alive` reads `/proc/<pid>/stat` after `kill(pid, 0)` and treats `Z`/`X` states as dead, so an unreaped crashed child no longer keeps the task lock active. An unreadable `/proc` entry still counts as alive (safe default).
- **Script classification**: `script_syntax.rs` classifies a full script by its first non-comment statement instead of a substring search, so `echo "set -euo pipefail"` is checked as a fragment. The golden suite now reports 55 full scripts and 23 fragments.
- **Command-line builders**: `script_syntax.rs` also parses `Backend::buildSessionWrapCommand`, `Backend::buildEnterCommand`, `Backend::adminFixCommand`, and `Backend::execIncusCommandArgs` (argv arrays re-quoted) with `bash -n`, both from 14 golden rows and from hostile direct inputs (quotes, `$`, backticks, spaces, newlines in names/paths/env values).
- **Corrupt task output**: malformed `@@STAGE`/`@@EXIT` lines, ANSI escapes, percentages without a known verb, and markers split across chunks no longer panic; an `@@EXIT` value that does not fit `i32` is treated as failure instead of success.
- **Incus wire JSON**: `wire.rs` tests cover null/missing fields, scalar coercion (numbers, booleans, floats in config/profiles/state/snapshots), unknown or null instance statuses, unknown types, and wrong top-level shapes; a numeric `name` is a typed `serde_json` error and `parse` degrades to an empty list instead of panicking.
- **Refresh history policy**: `Engine::refresh` failures stay with the caller and never append history; 60 consecutive corrupt polls leave the seeded entries (two failed, one success) intact on disk and in cache, while a real operation still records exactly one entry. No throttle or dedupe was needed because refresh failure is not auto-recorded.
- **Reattach**: a new scenario runs `prepare_shell_task` + `build_detached_launch_command` for real, checks that `task.pid` matches the `/proc` start time, reattaches to the live task (`StillRunning`), then reattaches again after `@@EXIT:0` (`Finished`) and confirms `task.pid`/`task.meta` are cleared.
- **Tests and fixtures**: `e2e_lifecycle.rs` gains partial-launch (instance + both ACLs removed) and pre-existing-instance (survives) cases; `task_lock_concurrency.rs` gains the detached-reattach and unreaped-zombie scenarios; no runtime dependency was added.

### Secrets Store Integrity (`rust/crates/aibox-core/src/secrets/`, `tests/secrets_store_integrity.rs`, `tests/secrets_failure.rs`)

- **Serialized read-modify-write**: `SecretsState` mutations now take an exclusive `flock` on `<store>.lock` (`0600`, retried for up to 10 s) before loading and saving, so two `aibox` processes that save different secrets cannot drop each other's update. The anchor file stays on disk after unlock for the same inode-stability reason as `task.flock`.
- **Atomic environment stores**: `save_environment_secret`, `delete_environment_secret`, and `set_environment_local_secret_enabled` write through the same sibling-temp + rename + fsync path as the global store, so a failed write leaves `<env>.json` byte-identical, `0600`, and free of temp files.
- **Defined corruption behaviour**: truncated JSON, non-JSON bytes, empty files, invalid UTF-8, and NUL bytes return `SecretsError::Parse`/`Io` without panicking and never echo a secret value; wrong types, non-object entries, duplicate names (first wins), duplicate JSON keys (last wins), and scalar top-level documents degrade to an empty or filtered pair list. A corrupt file is preserved instead of being overwritten by the next save.
- **Environment name containment**: hostile names (`..`, `../escape`, absolute paths, backslashes, control characters, uppercase, dots, more than 64 characters) are rejected by `is_safe_environment_file_name` and resolve to an empty path, so no store file can be created outside `secrets.d`.
- **Collision-free redaction marker**: `SecretRedactor` still uses `[REDACTED]`, but switches to `[MASKED]`/`[HIDDEN]`/`[FILTERED]`/`[SECRET]`/`***`/`###` (or a generated pad run) when a secret value is a substring of the chosen marker, so a short value such as `ACT`, `D]`, or `*` is no longer discoverable inside its own redaction marker. `StreamingRedactor` uses the same marker.
- **Cross-environment stderr redaction**: new `push_environment_secrets_to_container_redacting` accepts every known secret value; the CLI passes `SecretsState::all_secret_values()`, so `incus` stderr that echoes another environment's secret is scrubbed before it reaches an error or a session log. The raw stderr buffer and the temporary value copies are zeroized.
- **Tests**: `tests/secrets_store_integrity.rs` verifies exact `0600`/`0700` modes (including the lock anchor), corruption handling, atomic failed writes through planted temp-name collisions, traversal rejection, two real child processes writing 25 secrets each (the test fails without the lock), idempotent assignment/visibility/deletion behaviour scoped per environment, and a seeded 40-case property test that checks arbitrary values (newlines, quotes, `$`, backticks, backslashes, Unicode) through `build_secret_env_file_content` with `bash -n` and a real source. `tests/secrets_failure.rs` adds the cross-environment canary and marker-collision cases. No dependency was added.

### Backup Archive Integrity (`rust/crates/aibox-core/src/backup/`, `tests/backup_integrity.rs`, `tests/properties.rs`)

- **Cache fingerprint**: `.archive-index.json` is now version 2 and each cached archive stores the SHA-256 of its first 64 KiB (`content_hash`). A cache hit requires equal mtime, size, a non-empty hash, and equal leading bytes, so rewriting an archive in place with the same length and timestamp no longer reuses stale metadata. Version 1 indexes are discarded on read.
- **Link-target guard**: `aibox_assert_safe_archive` now runs a second `tar -tv` listing pass in the `C` locale and rejects absolute symlink and hardlink targets plus relative `..` hardlink targets before extraction. Relative `..` symlink targets remain allowed at this stage because they may still resolve inside the workspace, and are still removed by `aibox_assert_workspace_symlinks` after extraction.
- **Manifest digest fix**: manifest generation and import verification now hash through stdin (`sha256sum < file`). GNU coreutils prefixes the digest with a backslash when the printed filename needs escaping, which previously wrote an unparsable digest into the sidecar for names containing quotes or backslashes.
- **Behavioural tests**: `tests/backup_integrity.rs` covers the cache rewrite contract and legacy index rejection, GNU `sha256sum` cross-checks, same-size tampering and truncation, shell-generated manifests with quoted basenames, export request validation (busy, unknown environment, traversal names), exact disk-space boundaries and fallbacks, symlink-safe workspace sizing, orphan detection/validation/cleanup containment, retention clamping and tie-breaks, and hostile hardlink/symlink payloads that must fail before extraction.
- **Property tests**: `properties.rs` adds `BackupManifest` serialize → parse → serialize stability (camelCase keys, omitted optional workspace fields) and deterministic `entries_from_values` conversion over bounded arbitrary JSON rows.

### Deterministic Host Port Availability Test (`rust/crates/aibox-core/src/network/ports.rs`, `rust/crates/aibox-core/src/workspace/file_access.rs`)

- **Flake**: `port_forward_validation_and_conflict_detection_matches_qt_test` bound an ephemeral loopback port, dropped the listener, then asserted that the same port was available. Another test or host process could be handed that just-released ephemeral port before the check, so the assertion failed intermittently in a parallel suite run and in mutation baselines.
- **Fix**: a test-only `retry_ephemeral_port_probe` helper in `workspace::file_access::test_support` retries the bind → drop → probe sequence up to 64 times. Every attempt still asserts that a bound port is reported busy, and the probe only succeeds when `is_host_port_available` reports the released port as free; the matching assertion in the `file_access` port-selection test uses the same helper.
- **Scope**: test code only. Production probing and validation are unchanged, no assertion was weakened, and no dependency was added.

### Backend Invokable Contract and Scoped Mutation Testing (`rust/crates/aibox-app/tests/backend_contract.rs`, `rust/.cargo/mutants.toml`, `.github/workflows/mutants.yml`)

- **Invokable trace contract**: `backend_contract.rs` parses every `#[qinvokable]` in `src/qt_backend*.rs` (honouring `#[cxx_name]`), every top-level golden dispatcher arm, and every `.jsonl` row. It fails with the full uncovered list when an invokable has no golden dispatcher, no integration-test/C++-shim reference, and no reasoned allowlist entry; when a golden dispatcher has no row; when a row has no dispatcher; or when an allowlist entry is stale or names a missing dispatcher.
- **Reasoned allowlist**: 76 invokable names (77 declarations, because two Rust functions share the `cloneEnvironment` `#[cxx_name]`) are allowlisted with a reason, and 48 of them also point at the golden dispatcher that covers the pure logic they delegate to. The test rejects an allowlisted name that already has a trace, so the list cannot silently rot as tests are added.
- **Scoped mutation testing**: `rust/.cargo/mutants.toml` restricts cargo-mutants to `util/shell.rs`, `util/names.rs`, `util/size.rs`, `provision/`, `backup/`, `secrets/`, `workspace/diff/`, and `snapshot/`, runs `aibox-core` tests with `--release --locked` and a 120 s minimum timeout, and keeps `./bin/test` unchanged. Mutation builds override only the LTO/codegen-unit settings through `--config` so a mutant rebuild fits the timeout, and run the tests single-threaded to avoid unrelated timing/port races; `panic = "abort"` in `[profile.release]` is untouched.
- **Scheduled shards**: `.github/workflows/mutants.yml` runs weekly (Sundays 03:00 UTC) and on `workflow_dispatch` in eight shards with `cargo-mutants 27.1.0`, uploading `rust/mutants.out/` reports; pull requests never run it.
- **Docs and ignore**: README Development documents the contract command, the `cargo mutants` list/subset/shard commands, and how to read `caught.txt`, `missed.txt`, and `timeout.txt`; `rust/mutants.out/` is gitignored.

### Nextest, LLVM Coverage, and Coverage Ratchet (`rust/.config/nextest.toml`, `bin/coverage`, `.github/workflows/ci.yml`)

- **nextest profile**: `rust/.config/nextest.toml` sets `fail-fast = false`, `retries = 0` (a retry would hide a flaky test), and `slow-timeout` 120 s with `terminate-after = 2` for a 240 s hard timeout. nextest runs every test in its own process, so the tests that mutate `HOME`, `XDG_CONFIG_HOME`, and `AIBOX_LOCATION_FILE` no longer need a shared in-process lock.
- **Custom harness protocol**: the four `harness = false` binaries (`aibox-core::task_lock_concurrency`, `aibox-app::backend_qobject`, `qml_interactions`, `qml_smoke`) now answer nextest's `--list --format terse` and `--ignored` discovery with one `<name>: test` line, so `./bin/test --nextest` discovers and runs them as single-unit tests instead of failing at the list phase.
- **Coverage script**: `bin/coverage` gained `-p aibox-core|aibox-app` (QML is not instrumented), `--lcov [FILE]` (default gitignored `lcov.info`), and `--check [FILE]`, which compares line coverage with `rust/coverage-baseline.txt` and fails when it drops more than 0.5 points. `--check` reuses an existing lcov report, so CI does not instrument twice.
- **Baseline**: `rust/coverage-baseline.txt` stores `86.67` as the starting `aibox-core` line coverage measured with `cargo llvm-cov -p aibox-core --release --summary-only` (function 82.56 %, region 87.18 %).
- **CI**: `.github/workflows/ci.yml` installs `cargo-nextest`, `cargo-llvm-cov`, and the Arch `llvm` package, caches `~/.cargo/bin`, `~/.cargo/registry`, and `rust/target`, produces `lcov.info` with `cargo llvm-cov nextest`, uploads it as the `coverage-lcov` artifact, and enforces `./bin/coverage --check lcov.info`. The default `./bin/test` still needs neither tool and falls back to `cargo test`.
- **Flake fixes exposed by per-test isolation**: the QML smoke harness sends Escape through the QPA shortcut path (a raw `QKeyEvent` to an inactive offscreen window was dropped under parallel load), and `backend_qobject` now reaps the fake listener's `sleep` child and `exec`s the monitor stub so nextest's leak detector stays green.
- **Docs**: README Development documents tool installation, `./bin/test --nextest`, the coverage commands, and how to read or raise the baseline.

### Deterministic Fuzz Targets for External Parsers (`rust/fuzz/`, `bin/fuzz`, `.github/workflows/fuzz.yml`)

- **Standalone nightly workspace**: `rust/fuzz` is its own Cargo workspace (`[workspace]` in `fuzz/Cargo.toml`), so the nightly-only `libfuzzer-sys` crate and its `aibox-core` path dependency never join the main workspace. `./bin/test` keeps running on stable with no nightly toolchain or `cargo-fuzz` installed.
- **Four original targets**: `incus_list_parse` feeds arbitrary bytes through `incus::list::parse` with a fresh `CounterState` and the GUI parse defaults; `cli_parse_args` splits UTF-8 on NUL and calls `cli::parse_args`; `backup_manifest` calls the `fuzzing`-feature byte entry point for backup manifest validation; `i18n_catalog` calls `i18n::Catalog::from_json_layers`.
- **No production API creep**: the only production change is a `fuzzing` Cargo feature on `aibox-core` plus `#[cfg(feature = "fuzzing")]` wrappers that reuse the exact production validation path (the file reader delegates to a shared `parse_manifest_text`, and the legacy archive magic check is a pure function shared with the file reader). The feature is off for every normal build and test.
- **Small committed corpus, deterministic runs**: `fuzz/seeds/` holds the 20-instance Incus fixture, three golden `incus list` payloads, six golden argv arrays, two manifest documents, `src/i18n/en.json`, five `aibox.toml`/`colors.toml` documents, and three tar.gz backup archives (about 150 KB total). `bin/fuzz` rebuilds the disposable, gitignored corpus from those seeds, prints the seed count, and passes `-seed=20261128` with a `-max_total_time` bound, so a CI run is reproducible; `corpus/`, `artifacts/`, and `target/` stay untracked.
- **Scheduled, not a PR gate**: `.github/workflows/fuzz.yml` runs weekly (Mondays 04:00 UTC) and on `workflow_dispatch`, lints `aibox-core --features fuzzing` with stable clippy, builds the targets, fuzzes each one for 60 seconds, and uploads `rust/fuzz/artifacts/` only on failure. Local verification also ran the three new targets for 30 seconds each (about 2.7 million executions total) without a crash.

### Fuzz Expansion for Backup Archives, `aibox.toml`, and Themes (`rust/fuzz/`, `bin/fuzz`, `.github/workflows/fuzz.yml`)

- **`backup_archive`**: rejects an empty or truncated header through the same pure `validate_legacy_archive_header` used by `verify_backup_archive` for gzip and zstd magic, walks tar headers (including ustar prefixes, GNU long names, and pax `path=`) in the target, feeds every member name to `is_safe_archive_member`, and passes any `*.manifest.json` member payload to the shared manifest validator.
- **`manifest_toml`**: runs `config::manifest::parse_manifest_toml` over arbitrary UTF-8, covering unknown keys, wrong value types, duplicate keys/sections, quoting, comments, arrays, name rules, ports, and autostart bounds, plus `parse_manifest_port_spec` on the first line.
- **`theme_toml`**: runs `theme::parse_colors` (BOM/CRLF, comments, missing fields, malformed hex) and then `accent_foreground`, `read_key`, `read_string_key`, and `parse_rounding`, so a fallback accent can never panic a downstream consumer.
- **Seeds and CI**: three `.tar.gz` seeds (workspace only, manifest inside, deliberately truncated), three `aibox.toml` seeds (full, minimal, comments/quotes), and three `colors.toml` seeds (dark, light, BOM+CRLF with invalid hex). `bin/fuzz` includes all seven targets by default and logs the copied seed count; the weekly workflow now runs stable `cargo clippy -p aibox-core --features fuzzing --all-targets -- -D warnings` before the nightly build, closing the gap recorded in session 10 NOTES.

### Offscreen Theme Visual Regression Baselines (`rust/crates/aibox-app/tests/theme_visual_diff.rs`, `tests/visual-baselines/theme-hashes.json`)

- **Two 64-bit fingerprints per screen**: all 23 Omarchy theme fixtures render `main`, `settings`, `create`, and `wipe` offscreen. Each screenshot gets a 9x8 grayscale dHash (spacing, layout, and clipped text) plus a palette hash over 4-bit-per-channel colour buckets covering at least 0.5% of the image. The palette hash exists because a grayscale dHash alone cannot see a hue-only accent change; both are compared with a Hamming distance limit of 3 of 64 bits.
- **Tiny committed baseline**: `tests/visual-baselines/theme-hashes.json` stores only 16-character hex digests (about 9 KB for 23 themes x 4 screens) and never PNGs.
- **Deterministic by construction**: every theme renders twice per run, and both passes must match bit-for-bit before the baseline is compared or refreshed, so an animation, clock, or random value can never become an accepted baseline.
- **Explicit run and refresh**: the test is `#[ignore]` so `./bin/test` stays fast. Run it with `-- --ignored --nocapture`; after an intentional visual change refresh with `UPDATE_VISUAL_BASELINES=1` and rerun without the variable. `image` (PNG decoding only) is a `[dev-dependencies]` entry.

### Offscreen QML Interaction Tests and Shortcut Contract (`rust/crates/aibox-app/tests/shortcut_contract.rs`, `tests/qml_interactions.rs`, `cpp/shim/test_helpers.cpp`)

- **Shortcut contract (no Qt)**: `shortcut_contract.rs` parses every `sequence:` from `src/qml/ShortcutMap.qml`, every `k:` cell from `src/qml/dialogs/HelpOverlay.qml`, and the first column of the README `## Keyboard Shortcuts` table. Aliases (`Escape`/`Esc`, `Return`/`Enter`, `Up`/`↓`, etc.) normalize before comparison, multi-key cells split on `" / "`, and coverage is checked in both directions with an explicit internal-only allowlist, so a shortcut added to code without docs (or documented without a binding) fails with the offending key and target file.
- **Eight interaction scenarios**: `aibox_test_qml_scenario(theme_dir, scenario, ...)` loads a fresh `QQmlApplicationEngine` per case with a temporary project root and demo fixtures: create validation (empty/valid/duplicate name), clone validation (empty/same-as-source/valid), settings auto-snapshot toggle writes the backend property, secret name/value validation, `N` opens Create through the platform shortcut path, `?` toggles the help overlay, Escape closes the inline OS editor before Settings, and repeated Tab stays inside the modal focus scope. Every scenario also fails on any Qt/QML warning.
- **QML and production fixes**: `ModalDialog` now wraps its content in a `FocusScope` and `Main.qml` drops root focus while a modal is open, so Tab cannot escape a dialog; `CloneDialog` disables Clone when the new name equals the source; `CreateDialog` disables Create for names already present (`AppState.isEnvironmentNameTaken`); `SecretsDialog` requires a valid secret name via the new `Backend.isValidSecretName` invokable and a non-empty value; and `HistoryDialog`'s duplicate delegate id was renamed to `sessionItem`.
- **Stable hooks, no visual change**: `objectName`s were added to the create/clone/secret fields and submit buttons, the safety toggle/save button, and the modal focus scope; none of them affects layout or styling.
- **Build support**: `build.rs` locates the versioned Qt `QtGui/<version>/QtGui` header directory so the C++ shim can include `qpa/qwindowsysteminterface.h` for synthetic platform key events; offscreen tests still need no compositor, Incus, btrfs, or network.
- **qmllint baseline deferred**: the optional Part C was not automated; the manual run found ~2249 context-property `unqualified` warnings and one real duplicate-id error, which was fixed. The remaining lint baseline is recorded in `temp/NOTES.md`.

### Cross-Process Task Lock Concurrency (`rust/crates/aibox-core/tests/task_lock_concurrency.rs`)

- **Real processes, not threads**: a `harness = false` binary re-executes itself with `AIBOX_LOCK_CHILD_DIR` and waits for a `ready-*`/`go` barrier, so eight concurrent acquirers race on the same `task.flock` and exactly one records `acquired` while the other seven report `busy`.
- **Stale and reused PIDs**: a `task.pid` pointing at a dead process and a live PID whose `/proc` start time does not match are both reclaimed by `acquire_cli_task_lock`; `is_task_lock_active(dir, true)` still trusts `task.pid` blindly, which is now pinned by a test.
- **Live PID and reattach**: a recorded live PID keeps the lock active and `is_task_lock_active` returns it; `evaluate_attach_existing_task` restores the task description and environment for a running task, and the lock turns stale once the process is reaped.
- **Crash recovery**: a child that dies from `SIGKILL` leaves a stale lock that the next acquire takes over.
- **Release contract**: `release_cli_task_lock` clears `task.pid`/`task.meta` even when they belong to another live process (no ownership check) and keeps the `task.flock` anchor inode, because unlinking a lock file that another process already holds open would allow two locks on different inodes.
- **Deterministic and offline**: 10 ms polling with explicit deadlines, helper processes killed and reaped on drop, and the whole binary finishes in under a second on release builds, including when pinned to a single CPU; no Incus, btrfs, network, or desktop session is involved.

### Fake Incus End-to-End Lifecycle (`rust/crates/aibox-core/tests/e2e_lifecycle.rs`, `tests/support/fake_incus.rs`)

- **Production lifecycle scripts run against a stateful fake**: eight tests execute the real `build_create_environment_script`, `build_clone_environment_script`, start/stop, snapshot create/restore/delete, export/import, and wipe scripts through `/bin/bash -c`, with a stateful `incus` plus stubbed `btrfs`, `stat`, `script`, `sleep`, `setfacl`, and `xhost` prepended to `PATH`.
- **Unknown subcommands fail loudly**: every `incus` subcommand the stub does not implement exits `99` and prints `unhandled: ...`, so a missing gap fails the test instead of passing silently.
- **Covered flows**: create with quotas and a workspace device; launch-failure and device-add-failure rollbacks (instance, ACLs, workspace); clone with allowlist and offline networking plus a CoW workspace; snapshot restore with a `pre-restore-*` safety snapshot and correct stop/start ordering; export/import roundtrip over real gzip tarballs; and wipe with and without workspace files while backup archives survive.
- **Host isolation**: `HOME`, `TMPDIR`, `XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`, and the working directory live inside a `/dev/shm` scratch tree (falling back to the system temp dir), and `DISPLAY`/`DBUS_SESSION_BUS_ADDRESS` are removed, so no real Incus, btrfs, desktop session, or network is touched. The whole file finishes in about a second.
- **Shared helper**: `tests/common/mod.rs` gains `TempDir::new_preferred`, which prefers `/dev/shm` and falls back to the system temp dir.

### Engine and State-Machine Invariants (`aibox-core` inline tests)

- **Auto-snapshot pruning**: seeded xorshift property tests over `auto_snapshots_to_prune` and `auto_snapshots_to_prune_tiered` prove that manual snapshots are never returned, the result count is `max(0, auto - keep)`, the newest `keep`/`keep_recent` snapshots survive, output is oldest-first without duplicates, and re-pruning the survivors is a no-op.
- **Interval and staleness boundaries**: `should_create_auto_snapshot` is pinned exactly at `interval` (inclusive), one second before it, with manual/broken names, and with a negative interval clamped to zero; `classify_environment_staleness` is pinned at the inclusive stale threshold, the 1–3650 day clamp, templates, unknown timestamps, future clocks, and extreme values. There is no `critical` staleness class, so a running environment past the threshold is reported as stale.
- **History integrity**: `record_operation_history` keeps tail truncation (`... [truncated] ...`) while redacting secrets in descriptions, reasons, and the retained log tail; repeated loads, acknowledgements, and reloads never duplicate rows. Duplicate IDs left by a retried append are collapsed to the first newest-first occurrence.
- **Config atomicity**: a failed save caused by a regular file where the parent directory is expected returns `ConfigError::Io`, leaves the previous `config.json` byte-identical, and leaves no `.tmp` files behind.
- **Refresh state machine**: a sequential fake `CommandRunner` proves that corrupt `incus list` JSON and daemon outages return structured errors while keeping the previously loaded environments and history cache intact, with no duplicate history entries after repeated failures.

### Property Tests for Pure Core Parsers (`rust/crates/aibox-core/tests/properties.rs`)

- **Seeded, dependency-free generators**: seven property tests cover `sanitize_name`, `parse_size_bytes`, `parse_auto_snapshot_timestamp`, `parse_rsync_itemize`, `parse_diff_excludes`, `parse_allowlist_entries`, and `redact_secrets`/`redact_secrets_bytes`; each runs 300 deterministic xorshift cases and reports the seed, case index, and input on failure. `shell_quote` keeps its existing property test and is not duplicated.
- **Locked invariants**: name sanitization stays idempotent and `[a-z0-9-]`; sizes never panic or return negative values and keep `GiB = 1024^3`; canonical `auto-*` names round-trip their epoch; rsync items stay within the cap; excludes and allowlist entries are idempotent; every non-empty secret, including shared-prefix overlaps, is removed.
- **Rsync path hardening**: `StreamingRsyncParser` now drops itemize rows whose path is absolute or contains a `..` component, so unsafe names never reach the diff list or a restore request.
- **New `test-release` profile**: `rust/Cargo.toml` gains a `test-release` profile (inherits `release`, `panic = "unwind"`) for debugging property failures with unwinding panics; `./bin/test` keeps using `--release` with `panic = "abort"`.

### Secrets Failure Paths (`rust/crates/aibox-core/tests/secrets_failure.rs`)

- **Failed injection leaves nothing behind**: A stubbed `incus` on `PATH` exits non-zero with a random `AIBOX_CANARY_*` value on stderr; `push_environment_secrets_to_container` returns an error whose message is redacted (`[REDACTED]`, no canary), and neither `XDG_RUNTIME_DIR` nor the `TMPDIR` fallback keeps an `aibox-*.env` file.
- **Successful push contract**: the captured host file is `0600` with `NAME='value'` content, the remote argument is `devbox/dev/shm/aibox-*.env` pushed with `--mode 0400`, and the host temp file is gone once the call returns.
- **Structured temp-file failure**: an `XDG_RUNTIME_DIR` pointing at a regular file plus a `TMPDIR` below a regular file make both `create_host_temp_secret_file` and the push return `SecretsError::TempFile` instead of panicking.
- **Extreme quoting round-trips through bash**: values containing newlines, single quotes, `$()`, backticks, backslashes, tabs and double quotes source back byte-identically via `bash -c '. "$1"; printf %s "$TOKEN"'`.
- **Store failures never damage the old file**: saving through a regular file returns an error without creating a store, and a forced atomic-write failure keeps the previous `secrets.json` byte-identical with mode `0600`, no temp file, and no canary in memory or on disk.
- **Canary scan of the state dir**: after a failed push, a recursive scan of the state directory (including a redacted session log written from the same stderr) finds no trace of the canary.

### Archive Path Security (`rust/crates/aibox-core/src/backup/`, `tests/archive_security.rs`, `src/workspace/diff/restore.rs`)

- **Workspace tarballs are validated before extraction**: `import_environment_script_with_options` now lists the workspace archive first (`tar -tPf`, including `.tar.zst` via `zstd -d`) and aborts on any member name that is absolute or contains a `..` component. GNU tar already strips those names by default; this guard fails the import before tar runs instead of relying on that behaviour.
- **Escaping symlinks are removed and fail the import**: absolute symlink and hardlink targets are rejected by the pre-extraction guard (see the Backup Archive Integrity entry); after extraction, `aibox_assert_workspace_symlinks` resolves every remaining workspace symlink and rejects targets outside the workspace root, removing the offending link first.
- **Rust mirror for manifest-less checks**: `is_safe_archive_member` and `unsafe_archive_members` expose the same lexical rule to callers and tests. `incus import` extraction remains Incus's responsibility and is not covered by this guard.
- **Adversarial integration tests**: `tests/archive_security.rs` builds real tarballs for `../escape.txt`, an absolute member, absolute and relative escaping symlinks, a safe archive with an internal symlink, and a hardlink archive, then runs the generated import script through `/bin/bash` and verifies no outside file is created or modified.
- **Manifest and cache robustness**: new tests cover wrong workspace size/SHA-256, corrupt or incomplete manifests, manifest-listed workspace archives that are missing, corrupt `.archive-index.json` recovery, and stale cache entries for deleted archives.
- **Single-file restore coverage**: tests now cover `../` and absolute paths, snapshot symlinks to outside directories, chained destination symlinks, and hardlinked snapshot files staying contained.

### Shell Script Syntax Lint (`rust/crates/aibox-core/tests/script_syntax.rs`, `tests/common/mod.rs`)

- **Every generated script is parsed by `bash -n`**: New `script_syntax` integration test replays all 78 non-empty golden rows whose `fn` ends in `Script`, `Snippet`, or `ScriptText` and parses each one with `bash -n`, matching the `/bin/bash -c` execution path. Golden replay alone could not catch a quoting bug once the fixture was regenerated.
- **Full scripts vs fragments**: Outputs containing `set -euo pipefail` or starting with a shebang are parsed as standalone programs; everything else is wrapped in a function so `return`, `exit`, and `local` stay valid. Fragments are additionally re-checked inside `build_task_script_wrapper`, and all full scripts are checked through the same wrapper.
- **Detached launch one-liner**: `build_detached_launch_command` output is parsed with `bash -n -c` using a state path that contains a quote and a space.
- **Negative guard**: `checker_rejects_broken_scripts` proves the checker fails on `if then`, on broken fragments, on a broken task wrapper, and on an unterminated quote; failure messages name the `fn`, `case`, and fixture line.
- **Shared `TempDir` helper**: `tests/common/mod.rs` gained a PID + timestamp + atomic-counter scratch directory that removes itself on drop, for reuse by later integration tests.

### Non-Root Default User and Resilient Instance Creation (`src/qml/`, `rust/crates/aibox-core/src/provision/`, `bin/setup-system`, `README.md`)

- **Non-root user is now the default choice**: The Create dialog selects **Create non-root user** by default and places it on the left, with **Root only** on the right (`UserSection.qml`, `AppState.qml`).
- **Fixed `incus launch` on hosts without a profile root disk**: The create script now passes `-s default` so Incus synthesizes an instance-level root disk before applying `-d root,...` quotas. Previously a `default` profile with no devices made creation fail with `Cannot override config for device "root": Device not found in profile devices`.
- **Idempotent host setup**: `bin/setup-system` now ensures the `incusbr0` bridge and the `default` profile `root`/`eth0` devices even when the `default` storage pool already exists, instead of skipping the whole preseed block.
- **Test hardening**: `backend_qobject` retries the fake file-access listener spawn on transient `ETXTBSY`, which could happen when another thread's fork briefly inherited the just-written script handle.

### Host Shutdown and Boot Behaviour (`bin/setup-system`, `README.md`)

- **Stop everything on shutdown, start only Start-on-Boot environments**: `bin/setup-system` now sets `boot.autostart=false`, `boot.host_shutdown_action=stop`, and `boot.host_shutdown_timeout=60` on the `ai-gui` profile, so Incus no longer restores previously running environments after a reboot. Environments with `boot.autostart=true` still start automatically.

### Performance Maintenance, Optimization, & Bug Fixes (`aibox-core`, `aibox-app`, `src/qml/`, `src/i18n/`)

- **Security & subprocess hardening (`secrets/redact.rs`, `secrets/inject.rs`, `task/progress.rs`, `process.rs`)**: Fixed Aho-Corasick dictionary-suffix walking so overlapping prefixes never leak shorter suffix secrets; switched `wait_child_with_timeout` to `WNOWAIT` so PIDs cannot be recycled before `SIGKILL`; wrote redacted temp logs with `0600` permissions; spawned timed `SystemRunner` commands in their own process group (`SIGKILL` on `-pid`) with a zero-thread fast path for untimed commands; and reused `SecretRedactor` across streaming chunks while skipping ANSI regex on plain lines.
- **Lifecycle, SessionBridge, pool, backup, & CLI fixes (`provision/lifecycle.rs`, `provision/user.rs`, `display/plan.rs`, `health/pool.rs`, `health/watchdog.rs`, `backup/`, `snapshot/workspace.rs`, `incus/catalog.rs`, `cli/`, `qt_backend_*.rs`)**: Fixed GUI `build_enter_shell_command` so non-zero bash exits no longer spawn a second `/bin/sh` without secrets; stopped host D-Bus proxy daemons on export-and-wipe and system snapshot restore; used `chown -R` on container `XDG_RUNTIME_DIR`; used saturating `i64` arithmetic in storage pool checks and canonicalized `MB`/`GB`/`TB` pool resize specs to binary `MiB`/`GiB`/`TiB`; fixed `auto_stopping` watchdog notification accuracy; enabled `pipefail` for backup manifest SHA-256 scripts; skipped redundant multi-GB hashing on legacy manifest-less backups and cached `CompressionCodec::detect()`; fixed `workspace_unchanged_since_last_snapshot` nested mtime comparison; recognized official Incus aliases in `catalog_for_entries`; and fixed `cli/commands/run.rs` passing `is_vm` into `demo_mode`.
- **Refresh & QObject optimizations (`incus/list/{wire,model,parse}.rs`, `workspace/file_access.rs`, `engine.rs`, `qt_backend_{refresh,config,workspace}.rs`)**: Extracted `RawIncus*` wire types into `incus/list/wire.rs` (keeping `parse.rs` well under 1500 lines); cached workspace filesystem/snapshot metadata in `CounterState` and invalidated `hash_list_inputs` on `.snapshots` changes; fast-pathed `apply_file_access_state` to 1 syscall when idle; added `Engine::fetch_snapshot_parallel` via `std::thread::scope`; gated `sync_config_properties` and `count_changed` signals to actual changes; and cleared `selected_diff_text` after demo single-file restore.
- **QML layout, race, focus, & performance fixes (`src/qml/`, `src/i18n/en.json`, `i18n_catalog_lint.rs`, `test_helpers.cpp`)**: Replaced `SnapshotsCard`'s collapsing `ListView` with `ColumnLayout` + `Repeater` and O(1) `wsSnapshotMap`; fixed `SecretsDialog`, `PortsDialog`, `HelpOverlay` (`zOrder`), and `ModalDialog` height/clipping; fixed `CloneDialog` error handling, `BackupsDialog` initial space fetch, `HistoryDialog` async session selection, `AutostartCard` error visibility, and `NetworkModeCard` dirty tracking; guarded `?` in `ShortcutMap` and added `TextEdit` focus detection; replaced `EnvironmentList`'s `QVariantList` reset with incremental `ListModel` updates; lazy-loaded `OsCatalogPanel`, `ThemeDebugOverlay`, `ActionButton` `SlidersIcon`, and 4 `SettingsPanel` sections; synced all 519 `qsTr` keys into `src/i18n/en.json` with missing-key lint enforcement; and expanded `qml_smoke` to cover `AppearanceSection` and `StopDialog`.

### Refresh `screenshot.png` with Current UI (`screenshot.png`, `CATALOG.md`)

- **Updated `screenshot.png`**: Re-rendered the `1080x720` offscreen demo screenshot using the `flexoki-light` light theme to reflect the current UI (including the Swap Memory card, Start on Boot, Desktop Integration, and the updated Shared Workspace card).

### Stage 9 Code Standardization — QML (`src/qml/`)

- **Added named timing, modal height, and settings section tokens in `src/qml/components/Style.qml`**: Added `animationFastMs`, `animationNormalMs`, `configNoticeDurationMs`, `modalHeightBackups`/`Compact`/`Stale`/`Settings`/`Diff`, and `settingsSection*` constants, replacing magic numbers across `AppState.qml`, `ShortcutMap.qml`, `AppHeader.qml`, `EnvironmentList.qml`, `SettingsPanel.qml`, `BackupsDialog.qml`, `ChangeReviewDialog.qml`, `HelpOverlay.qml`, `HistoryDialog.qml`, and `StaleReportDialog.qml`.
- **Standardized QML property, boolean, and helper names**: Renamed abbreviated internal properties (`netAllowlistDraft`, `netAllowlistEditing`, `autoSnapEnabledDraft`, `staleConfirmDeleteWs`, `newEnvProcLimit`, `editQuotaProc`, `importWsFile`, `restoreSnapName`, `diffSnapName`, `warnMsg`) and local JS variables (`cur`, `idx`, `wsSnaps`, `ioVal`, `hist`, `sess`, `curName`, `snapErr`, `wdErr`, `fp`, `wsPath`, `osPath`), converted `runningEnvironmentCount` to a declarative `readonly property int`, renamed `compactSize`/`sizePair` to `formatCompactSize`/`formatSizePair`, and removed the unused `app` property from `ThemeDebugOverlay.qml`.

### Remove Hover Tooltips and Danish Catalog (`src/qml`, `src/i18n`, `src/resources.qrc`, `rust/crates/aibox-core/tests/i18n_catalog_lint.rs`, docs)

- **Removed every hover tooltip**: `AppHeader.qml`, `NetworkModeCard.qml`, `EnvironmentInspector.qml`, and `ResourceMeterCard.qml` no longer show `ToolTip` popups on buttons, copyable values, the root-file-access row, or the expandable CPU card. The now-unused `hint` property was dropped from `ResourceMeterCard`, and its tooltip-only strings were removed from `en.json`.
- **English-only catalog**: deleted `src/i18n/da.json` and its `src/resources.qrc` entry. `i18n_catalog_lint` now validates only `en.json` for orphan keys and placeholder parity, and the README/AGENTS localization guidance points at `en.json`.

### Shared Workspace Inspector Cleanup (`src/qml`, `src/i18n`, `README.md`)

- **Removed the Downloads row from the Shared Workspace card**: `EnvironmentInspector.qml` now shows only the `Host ↔ Guest` mapping, since the extra `Downloads` line duplicated information already documented elsewhere and cluttered the card. The unused `Downloads` translation key was dropped from `en.json` and `da.json`, and the README explains that `/home/workspace/download` still exists without a dedicated row.

### Stage 8 Code Standardization — `theme`, `i18n`, `aibox-app`, & QML (`aibox-app`, `aibox-core`, `CATALOG.md`)

- **Split `qt_backend.rs` below 1500 lines**: Extracted `impl cxx_qt::Initialize for qobject::Backend` and `Backend` runtime/lifecycle/UI helpers into `rust/crates/aibox-app/src/qt_backend_runtime.rs` (bringing `qt_backend.rs` under 1300 lines), cleaned up local abbreviations (`idx`, `msg`, `tmpl`, `name_s`) and `STATUS_CLEAR_DELAY_MS`, and removed the `LEGACY_ALLOWLIST` entry from `rust/crates/aibox-core/tests/file_size_lint.rs`.
- **Updated `CATALOG.md` inventory**: Replaced the stale `variant.rs` reference with `rust/crates/aibox-app/src/qt_convert.rs` and added `rust/crates/aibox-app/src/qt_backend_runtime.rs`.

### Stage 7 Code Standardization — `session`, `history`, `task`, `engine`, & `cli` (`aibox-core`, `aibox-app`)

- **Moved session recording script out of `qt_backend_sessions.rs`**: Added `normalize_session_record_override` and `build_set_session_recording_script` to `aibox-core::session` and removed inline `user.aibox.record` shell construction from the Qt bridge.
- **Cleaned up `cli/commands/manifest.rs` & `qt_backend_task.rs`**: Extracted `resolve_manifest_launch_params` from `run_up` for single-level flow readability and replaced the magic 25-hour idle sample retention literal with `IDLE_SAMPLE_RETENTION_MS`.

### Stage 6 Code Standardization — `snapshot`, `workspace`, & `backup` (`aibox-core`, `aibox-app`)

- **Removed the remaining `#[allow(clippy::too_many_arguments)]` in `aibox-core`**: Introduced `AutoSnapshotRequest` + `MIN_AUTO_SNAPSHOT_INTERVAL_SECS` (`snapshot/auto.rs`), `AddExtraMountRequest` (`workspace/mounts.rs`), and `ExportAndWipeSpec` (`backup/scripts.rs`).
- **Moved snapshot & pre-subvolume scripts out of `qt_backend_snapshot.rs`**: Added `build_set_auto_snapshot_script`, `build_set_workspace_snapshot_script`, and `build_delete_pre_subvol_backup_script` in `snapshot/scripts.rs`, and updated all callers in `qt_backend_{provision,snapshot,task,workspace,backup}.rs`, `cli/commands/env.rs`, and `tests/golden/workspace.rs`.

### Stage 5 Code Standardization — `incus`, `health`, & `network` (`aibox-core`, `aibox-app`)

- **Removed `#[allow(clippy::too_many_arguments)]` in `health` & `network`**: Introduced `HealthCheckRunRequest` for `HealthCheckCache::run_with_cadence` (`health/checks/mod.rs`) and `AddPortForwardRequest` + port range constants (`MIN_HOST_PORT`, `MIN_GUEST_PORT`, `MAX_PORT`) for `validate_add_port_forward_with_bind` (`network/ports.rs`).
- **Standardized `health/idle.rs` & moved `journalctl` query to `aibox-core`**: Renamed `IdleInstanceStats` to `IdleEnvironmentStats` and moved host `journalctl -k` egress querying out of `qt_backend_network.rs` into `network::egress::query_kernel_egress_logs` with `DEFAULT_EGRESS_LOG_LIMIT` and `DEFAULT_JOURNALCTL_LINES`.

### Stage 4 Code Standardization — `display` & `services` (`aibox-core`, `aibox-app`)

- **Unified session bridge planning (`display/plan.rs`, `display/mod.rs`, `cli/commands/env.rs`, `qt_backend_task.rs`)**: Consolidated the duplicated `SessionPlans` (CLI) and `EnvBridgeFlags` (Qt) bridge builders into a single `SessionBridgeSpec` and `SessionBridgePlans` in `aibox-core::display`.
- **Cleaned up `display/dbus.rs` & `services/mod.rs`**: Removed the redundant `find_binary` wrapper in favor of `util::paths::find_executable_binary`, and replaced the magic `128` unit-name length limit with `MAX_UNIT_NAME_LEN`.

### Stage 3 Code Standardization — `config` & `secrets` (`aibox-core`, `aibox-app`)

- **Standardized `secrets` terminology (`secrets/{store,state,mod}.rs`, `session.rs`, `qt_backend_secrets.rs`)**: Replaced internal `instance` terminology with `environment` (`environment_secrets_dir_path`, `environment_secret_values`, `refresh_environment_secret_values_cache`, `set_global_secret_environment_visible`, `hidden_in_environments`) while preserving the `secrets.json` `"hiddenInInstances"` wire key and the QML `setGlobalSecretInstanceVisible` bridge contract.
- **Standardized `config` settings & manifest (`config/settings/safety.rs`, `config/manifest.rs`)**: Replaced magic threshold numbers with named constants (`MIN_AUTO_SNAPSHOT_KEEP_COUNT`, `MAX_AUTO_SNAPSHOT_KEEP_COUNT`, `MIN_WATCHDOG_DISK_WARN_PERCENT`, `MAX_WATCHDOG_DISK_WARN_PERCENT`, `MAX_WATCHDOG_DISK_CRITICAL_PERCENT`, `MAX_IDLE_STOP_MINUTES`, `MIN_STALE_DAYS`, `MAX_STALE_DAYS`), added `is_`/`should_` boolean prefixes, and removed abbreviations (`cfg`, `m`, `p`, `hp`, `gp`).

### Stage 2 Code Standardization — `util` & `process` (`aibox-core`, `aibox-app`)

- **Consolidated cross-domain helpers into `util/paths.rs` and `util/json.rs`**: Unified duplicated `find_executable` / `find_binary` (`qt_backend.rs`, `qt_theme.rs`, `cli/commands/env.rs`, `display/dbus.rs`), `nearest_existing_path` / `nearest_existing_dir` (`qt_backend.rs`, `qt_watcher.rs`), `expand_tilde_with_home` (`backup/mod.rs`), and moved `QtPrettyFormatter` + `to_json_qt_indented` from `cli/commands/mod.rs` to `aibox-core::util::json`.
- **Standardized `process.rs` and `util/` naming & constants**: Added named constants (`DEFAULT_COMMAND_TIMEOUT_MS`, `TIMEOUT_EXIT_CODE`, `MAX_TEMP_FILE_ATTEMPTS`, `MIN_CPU_OPTIONS_CORES`, `MAX_CPU_OPTIONS_CORES`), replaced unclear abbreviations (`loc_path`, `cfg`, `dur`, `st`, `h`, `c`, `caps`, `m`, `n`, `s`), and updated [AGENTS.md](AGENTS.md) with the English standardization conventions and domain glossary.

### Stage 1 Code Standardization — `provision` Pilot (`aibox-core`, `aibox-app`)

- **Consolidated `provision` builder chains and parameter structs (`provision/{mod,create,clone,resources,lifecycle,autostart,user,templates}.rs`)**: Replaced the multi-wrapper script/argument chains (`create_environment_script*`, `clone_environment_script*`, `build_prepare_script*`, `start_environment_script*`, `stop_environment_script*`, `enter_incus_exec_args*`, `exec_incus_command_args*`, `build_enter_command*`, `ai_exec_command_text*`, `prepare_toggle_start_stop*`) with single unified functions taking explicit spec/request structs (`ResourceQuotasSpec`, `CreateScriptSpec`, `CreateEnvironmentRequest`, `CloneScriptSpec`, `CloneEnvironmentRequest`, `UpdateResourcesRequest`, `PrepareEnterScriptSpec`, `EnterExecSpec`, `ExecCommandSpec`, `EnterCommandSpec`, `ToggleStartStopRequest`), removing all 11 `#[allow(clippy::too_many_arguments)]` attributes in `provision/`.
- **Standardized naming, prefixes, booleans, units, and constants (`provision/*`, callers)**: Applied `build_*`, `prepare_*`, `format_*`, `derive_*` prefixes; replaced misleading `_gib` string names with `ram_limit_spec` / `disk_quota_spec`; renamed internal booleans to `is_*` / `has_*` / `should_*` / `does_*` and removed abbreviations (`_s`, `ws`, `clean_proc`); extracted named constants (`MIN_CPU_CORES`, `MAX_CPU_CORES`, `FALLBACK_LOGIN_USERNAME`, `MAX_LOGIN_USERNAME_LEN`, `EXEC_READY_TIMEOUT_SECS`).
- **Moved provisioning orchestration out of Qt bridge (`qt_backend_provision.rs`, `provision/{resources,lifecycle}.rs`)**: Moved OS image download/remove/cache checks, allowlist DNS preflight predicate, and template stop-bridge composition into `aibox-core::provision`, and updated `cli/commands/{env,manifest,run}.rs`, `config/manifest.rs`, `qt_backend{,_health,_task}.rs`, and `tests/golden/provision.rs` with zero behavioral or script-output changes.

### Optional Non-Root Default User (`aibox-core`, `aibox-app`, QML, i18n, `README.md`)

- **Default User choice in Create dialog (`UserSection.qml`, `CreateDialog.qml`, `AppState.qml`)**: New environments default to **Root only**; users can opt into **Create non-root user** (pre-filled with a sanitized host username and **Allow passwordless sudo** enabled by default). Hidden when creating from a template.
- **User provisioning & UID matching (`provision/user.rs`, `provision/create.rs`, `provision/templates.rs`)**: Added `create_user_snippet` to create (or reuse) the user inside the container with the host UID when free, optionally install `sudo` and write `/etc/sudoers.d/90-aibox-user`, and persist `user.aibox.user`, `user.aibox.uid`, and `user.aibox.gid` in Incus config (inherited automatically by clones/templates).
- **Non-root Enter, `exec`, and secrets ownership (`incus/list/{model,parse}.rs`, `provision/lifecycle.rs`, `secrets/inject.rs`, `cli/commands/env.rs`, `qt_backend*.rs`)**: `Environment::login_user()` drives `--user`/`--group`/`HOME`/`USER`/`LOGNAME` flags on GUI Enter, `aibox enter`, `aibox exec`, and copied AI exec commands, sets `incus file push --uid/--gid` on injected secrets, and ensures container `XDG_RUNTIME_DIR` ownership matches the login user.

### Non-Conflicting Host Appearance Mounts (`aibox-core`, `README.md`)

- **Relocated system appearance mounts (`display/appearance.rs`)**: Moved read-only host mounts for `fonts-system`, `icons-system`, and `themes-system` from `/usr/share/{fonts,icons,themes}` to `/usr/local/share/fonts/aibox-host`, `/usr/local/share/aibox-host/icons`, and `/usr/local/share/aibox-host/themes` so guest package managers (`dpkg`/`apt`, `pacman`) can still write to `/usr/share/{fonts,icons,themes}` when installing GUI applications and themes.
- **Session environment discovery**: `build_appearance_plan` now exports `XDG_DATA_DIRS=/usr/local/share/aibox-host:/usr/local/share:/usr/share` when `icons-system` or `themes-system` is mounted and `XCURSOR_PATH=/root/.icons:/root/.local/share/icons:/usr/local/share/aibox-host/icons:/usr/share/icons` when `icons-system` is mounted.
- **Tests & docs**: Updated `display::appearance` unit tests and [README.md](README.md) to reflect the non-conflicting mount targets.

### Stale Proxy Cleanup & `incus start` Failure Propagation (`aibox-core`)

- **Pre-start stale proxy cleanup (`display/plan.rs`, `display/mod.rs`, `provision/lifecycle.rs`)**: Added `strip_ephemeral_proxy_devices_script` (`EPHEMERAL_PROXY_DEVICES`: `wayland`, `x11`, `pulse`, `pipewire`, `dbus`, `printer`) and invoked it right before `incus start` in both `start_environment_script_with_desktop` and `build_prepare_script_inner` (inside the non-running branch). Prevents `incus start` from failing with `bind: no such file or directory` on `/run/user/<uid>/bus` (or other container-bound proxy paths) before `/run/user/<uid>` exists in the fresh container `tmpfs`, while preserving legacy device inference on stopped instances.
- **Strict `set -e` failure propagation (`provision/lifecycle.rs`)**: Split `incus start {q_name} && sleep 1` onto separate lines in `start_environment_script_with_desktop` so a failed `incus start` immediately aborts the script under `set -euo pipefail` instead of continuing to `@@STAGE:100:Started.` and `@@EXIT:0`.
- **Tests**: Added unit test `start_strips_ephemeral_proxies_and_aborts_on_incus_start_failure` in `provision/lifecycle.rs` and updated golden fixtures (`provision.jsonl`, `cli.jsonl`).

### Incus 7.x `config set` Syntax Migration (`aibox-core`, `aibox-app`)

- **Deprecated syntax removal**: Switched all `incus config set <instance> <key> <value>` invocations across provisioning (`create`, `clone`, `resources`, `lifecycle`), display/audio/D-Bus/device bridges, network ACLs, health probes/idle watchdog, secrets, manifest reconciliation, backup import, and Qt snapshot/session toggles to Incus's `<key>=<value>` syntax, eliminating `Warning: the “<key> <value>” syntax is deprecated` during environment creation and management.
- **Tests**: Updated inline unit tests and golden replay fixtures (`backup.jsonl`, `provision.jsonl`, `network.jsonl`, `cli.jsonl`) to match the `<key>=<value>` format.

### Performance Optimization & Bug-Fix Pass (Core, Qt Backend, QML/i18n) (`aibox-core`, `aibox-app`, `src/qml/`, `src/i18n/`)

- **Core security, quoting & correctness**: Fixed double-quoted `shell_quote` in `backup/orphans.rs`, nested single-quoted `shell_quote` in `backup/scripts.rs` and `workspace/mounts.rs`, and JSON-escaped manifest archive filenames in `backup/scripts.rs`; blocked intermediate symlink directory escapes in `workspace/diff/file.rs`; pre-created `0600` session log/timing files and aligned prune limits in `cli/commands/env.rs`; fixed independent zero-threshold disk alert guards in `engine.rs`, non-UTF-8 byte preservation in `secrets/redact.rs`, `keep_count == 1` retention in `backup/export.rs`, `du -sb` partial exit code `1` handling in `snapshot/sizes.rs`, future-dated snapshot retention in `snapshot/auto.rs`, `flock` serialization in `task/lock.rs`, and `SystemRunner::run_with_timeout` thread joining + PID-reuse safety in `process.rs` and `snapshot/workspace.rs`.
- **Core hot-path optimizations**: Switched `TaskProgressState.line_buffer` to `Vec<u8>` with a 64 KiB cap, hoisted `SecretRedactor` construction outside the line loop, and replaced full-file `fs::read` on attach/complete/cancel with streaming redaction + tail-only reads in `task/progress.rs`; combined `record_operation_history` append + prune into a single pass in `history.rs`; skipped redundant recursive directory size walks during `execute_orphan_cleanup` in `backup/orphans.rs`.
- **Qt backend fixes, unblocking & optimizations**: Fixed `primary_action` corrupting `backend.count`, added `preflight_generation` cancellation guards to 7 async pre-flight workers, fixed `incus monitor` shutdown child leak, and added a background reaper for `spawn_detached`; offloaded `cancel_task`, `open_file_access` (`gio mime`), `refresh_backups`, and `refresh_recorded_sessions` off the Qt GUI thread; eliminated duplicate window-focus refreshes and throttled `task.log` inotify bursts in `qt_backend_watch.rs`; moved `snapshot_size_cache` application into `parse_refresh_in_worker` and reused `env_values` for `selected_environment_cache` in `qt_backend_refresh.rs`.
- **QML & i18n**: Fixed template double-click `openCreateDialog` args and busy-disabled the pool summary card in `EnvironmentList.qml`; guarded `ShortcutMap.qml` against focused `TextInput`s, handled templates on `Space`/`Return`/`S`, and cleared snapshot input on `P`; added `disabled` + `onAccepted` guards to `NetworkModeCard.qml`; removed duplicate dialog initializations (`BackupsDialog`, `SettingsPanel`, `EditQuotasDialog`, `FirstRunDialog`) and redundant `selectedEnvironment` reads (`MountsDialog`, `ShortcutMap`); documented `↑ / ↓` in `HelpOverlay.qml`, `README.md`, and both `src/i18n/en.json` and `src/i18n/da.json`.

### Performance Optimization & Bug-Fix Pass (Modules 1–3) (`aibox-core`, `aibox-app`, `src/qml/`, `src/i18n/da.json`)

- **Security & CLI correctness**: Fixed OS command injection and IPv6/HTTP validation in `health/probe.rs` and `cli/commands/healthcheck.rs`; fixed systemd `%%` specifier escaping, `systemd_quote`, canonical project paths, and paired Btrfs workspace snapshot pruning in `backup/schedule.rs` and `cli/commands/backup_schedule.rs`; fixed `cli/parse.rs` `--keep`/`--lines` scanning past `--` and subcommand-less flag guards; rejected leading-dash unit names in `services/mod.rs`; hardened `cli/commands/run.rs` ephemeral naming, busy-lock handling, allowlist CIDR resolution, and Btrfs/ACL cleanup; fixed `exec --timeout` (`124`/`137`) and `exec --summary` probe error checks + snapshot refresh; fixed `config/manifest.rs` quoting, validation, and network/secrets/running reconciliation; fixed `0.0.0.0` LAN bind validation in `network/ports.rs`; batched `provision/autostart.rs` config updates; completed `cli/commands/completions.rs`.
- **Display & session bridge optimization**: Hardened `display/dbus_auth_proxy.rs` (`NEGOTIATE_UNIX_FD` local rejection, thread/FD leak fix on error, 16 KiB auth buffer cap, 64-connection cap, `EINTR` retry and aligned `ControlBuf` in `send_with_credentials`); fixed `display/dbus.rs` PID-reuse `/proc/$PID/cmdline` checks and wait-loop liveness; added batched `session_bridge_script` in `display/plan.rs` combining container `mkdir -p` + download setup into a single `incus exec` and querying `incus config device show` once.
- **Qt backend & list parsing**: Excluded `pulse-cookie`, `APPEARANCE_DEVICE_NAMES`, and non-TCP/UDP proxies from `incus/list/quota.rs`; optimized `incus/list/parse.rs` metadata and ASCII comparisons; skipped host probing for headless/VM creates in `provision/create.rs`; added D-Bus bridge teardown on watchdog auto-stop, template conversion, and wipe; offloaded Enter host detection and session env building off the Qt main thread in `qt_backend_task.rs`; fixed `qt_backend_health.rs` guards and `qt_backend_network.rs` status resets.
- **QML & i18n**: Eliminated redundant `selectedEnvironment` `QMap` clones across 8 inspector cards by passing `env: root.env` from `EnvironmentInspector.qml` and enabled `ScrollBar.AsNeeded`; fixed `AutostartCard.qml` `i32` overflow/dirty/enter guards, `AudioCard.qml` & `ExtraDevicesCard.qml` chip layout and disabled states, `EnvironmentList.qml` double-click guards, `PortsDialog.qml` strict port parsing/busy guards/close reset, and `src/i18n/da.json` duplicate key & typo.

### Scheduled Backups (`aibox backup-schedule` & `aibox-core::backup::schedule`) (`rust/crates/aibox-core/src/backup/schedule.rs`, `backup/mod.rs`, `cli/commands/backup_schedule.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/mod.rs`, `cli/commands/completions.rs`)

- Added `aibox-core::backup::schedule` with `BackupCadence` (`Daily`, `Weekly`, `Off`), `unit_base_name`, `render_backup_service_unit`, `render_backup_timer_unit`, and `install_schedule_script` generating systemd user `.service` and `.timer` units (`~/.config/systemd/user/aibox-backup-<env>.{service,timer}`) with retention pruning.
- Added `aibox backup-schedule <env> <daily|weekly|off> [--keep <n>]` (default `--keep 7`, range `1..=365`) and updated `aibox help` and bash/zsh/fish completions.

### Health Check Probes (`aibox healthcheck` & `aibox-core::health::probe`) (`rust/crates/aibox-core/src/health/probe.rs`, `health/mod.rs`, `cli/commands/healthcheck.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/mod.rs`, `cli/commands/completions.rs`)

- Added `aibox-core::health::probe` with `HealthProbeResult`, `validate_probe_target` (supporting `http(s)://...`, `host:port`, and plain port normalization to `127.0.0.1:<port>`), `probe_target_script`, `set_healthcheck_script` (`user.aibox.healthcheck` / `user.aibox.healthcheck_restart`), and `notify_healthcheck_down_script` (`notify-send`).
- Added `aibox healthcheck <env> [--url <url|port> | --set <url|port> | --off] [--auto-restart] [--json]` and updated `aibox help` and bash/zsh/fish completions.

### System Change Summary (`aibox exec --summary`) (`rust/crates/aibox-core/src/services/system_diff.rs`, `services/mod.rs`, `cli/commands/env.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/completions.rs`)

- Added `aibox-core::services::system_diff` to snapshot installed packages (`pacman`, `dpkg-query`, `apk`), enabled services (`systemctl`, `rc-update`), and listening ports (`ss`) before and after `aibox exec --summary`.
- Prints added/removed packages, services, and ports plus an `aibox restore <env> <snap>` rollback command when a snapshot exists.

### Declarative `aibox.toml` Manifest (`aibox export-config` & `aibox up`) (`rust/crates/aibox-core/src/config/manifest.rs`, `config/mod.rs`, `cli/commands/manifest.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/mod.rs`, `cli/commands/completions.rs`)

- Added zero-dependency `aibox-core::config::manifest` with `EnvManifest`, `manifest_from_environment`, `render_manifest_toml`, `parse_manifest_toml`, `parse_manifest_port_spec`, and `reconcile_manifest_script` (applying autostart, desktop/audio/D-Bus/extra device toggles, missing port forwards, and optional packages).
- Added `aibox export-config <env> [--output <path>]` and `aibox up [path]` (default `./aibox.toml`) to create or reconcile environments declaratively, and updated `aibox help` and bash/zsh/fish completions.

### Ephemeral Environments (`aibox run --ephemeral --from <template>`) (`rust/crates/aibox-core/src/cli/commands/run.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/mod.rs`, `cli/commands/completions.rs`)

- Added `aibox run --ephemeral --from <template> [--keep-on-fail] -- <cmd...>` to clone a disposable environment (`eph-<template>-<epoch>`), start it, forward the command, and delete both the Incus instance and workspace afterward (or keep them on non-zero exit when `--keep-on-fail` is passed).
- Updated `aibox help` and bash/zsh/fish shell completions.

### Service Management (`aibox svc` & `aibox-core::services`) (`rust/crates/aibox-core/src/services/mod.rs`, `lib.rs`, `cli/commands/svc.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/completions.rs`)

- Added `aibox-core::services` with `ServiceEntry`, `is_valid_unit_name`, `list_services_script`, `parse_systemd_units`, `parse_openrc_units`, `parse_service_list`, `service_action_script` (`start`, `stop`, `restart`, `enable`, `disable`), and `service_logs_script` (`journalctl -u` with `/var/log/<unit>.log` fallback).
- Added `aibox svc <env> <list|logs|start|stop|restart|enable|disable> [unit] [--lines <n>] [--json]`, rejecting stopped or template environments and updating `aibox help` and bash/zsh/fish completions.

### Session Time Limit (`aibox exec --timeout <dur>`) (`rust/crates/aibox-core/src/cli/parse.rs`, `cli/mod.rs`, `cli/help.rs`, `cli/commands/env.rs`, `cli/commands/completions.rs`)

- Added `parse_duration_secs` (supporting `90`, `30s`, `15m`, `2h`, `1h30m`, bounded to `1s..=24h`) and `--timeout <dur>` / `--timeout=<dur>` on `aibox exec`.
- When `--timeout` is provided, `run_exec` wraps the `incus` invocation in `timeout --signal=TERM --kill-after=10s <secs>s incus ...` and prints a warning to stderr when the command times out (exit code `124`).
- Updated `aibox help` and bash/zsh/fish shell completions.

### Remote-SSH Access (`aibox ssh-config`) (`rust/crates/aibox-core/src/cli/commands/ssh_config.rs`, `cli/mod.rs`, `cli/parse.rs`, `cli/help.rs`, `cli/commands/mod.rs`, `cli/commands/completions.rs`)

- Added `aibox ssh-config [env]` to generate `Host aibox-<env>` SSH client stanzas using `ProxyCommand incus exec '<env>' -- sh -c '...'` (preferring `sshd -i` and falling back to `nc 127.0.0.1 22`).
- When `<env>` is omitted, outputs sorted stanzas for all non-template environments; when `<env>` is specified, validates it via `require_environment` (rejecting templates and missing environments with exit code `4`).
- Updated `aibox help` and bash/zsh/fish shell completions.

### Optional LAN Port Binding & Local `.aibox.test` Domain (`rust/crates/aibox-core/src/network/ports.rs`, `incus/list/`, `rust/crates/aibox-app/src/qt_backend.rs`, `qt_backend_network.rs`, `src/qml/dialogs/PortsDialog.qml`, `src/i18n/`)

- Extended `PortForwardEntry` (`bind_address`, `lan_exposed`; serialized as `bindAddress`, `lanExposed`) and `Environment` (`local_domain`; serialized as `localDomain` set to `<env>.aibox.test` for non-template instances). `extract_port_forwards_and_mounts` parses the bind address from `listen` and marks `0.0.0.0` / `::` forwards as `lan_exposed`.
- Added `add_port_forward_script_with_bind`, `validate_add_port_forward_with_bind` (requiring explicit confirmation before binding `0.0.0.0`), `local_domain_for`, and `local_domain_setup_hint` in `aibox-core::network::ports`.
- Exposed `addPortForwardWithBind(name, hostPort, guestPort, bindLan, confirmLan)` and `localDomainSetupCommand()` on `Backend`.
- Updated `PortsDialog.qml` with a local `.aibox.test` domain strip (**Copy** + **DNS Setup**), `bindAddress:hostPort -> guestPort` display with a `LAN` warning badge, and opt-in **Expose on LAN (0.0.0.0)** + confirmation checkboxes. Added all strings to `src/i18n/en.json` and `src/i18n/da.json`.

### Per-Environment Boot Autostart (`rust/crates/aibox-core/src/provision/autostart.rs`, `provision/mod.rs`, `incus/list/`, `rust/crates/aibox-app/src/qt_backend.rs`, `qt_backend_health.rs`, `src/qml/panels/AutostartCard.qml`, `EnvironmentInspector.qml`, `EnvironmentList.qml`, `src/resources.qrc`, `src/i18n/`)

- Added `aibox-core::provision::autostart` with `validate_autostart_options(priority, delay_secs)` (bounding priority to `0..=1000` and delay to `0..=3600` seconds) and `set_environment_autostart_script(name, enabled, priority, delay_secs)`. Enabling sets `boot.autostart=true` and writes `boot.autostart.priority`/`boot.autostart.delay` when positive (or unsets them when `0`); disabling sets `boot.autostart=false` while preserving existing priority/delay values so re-enabling restores them.
- Extended `Environment` (`boot_autostart`, `boot_autostart_priority`, `boot_autostart_delay`; serialized as `bootAutostart`, `bootAutostartPriority`, `bootAutostartDelay`) and the `incus list` parser to read `boot.autostart`, `boot.autostart.priority`, and `boot.autostart.delay` (negative or invalid numbers fall back to `0`).
- Exposed `setEnvironmentAutostart(name, enabled, priority, delaySecs)` on `Backend` for both containers and VMs (rejecting empty names, busy tasks, and templates).
- Added the **Start on Boot** card (`AutostartCard.qml`) in `EnvironmentInspector.qml` with an **Autostart** toggle, inline **Priority** and **Delay (s)** inputs when enabled, validation feedback, and a `BOOT` badge in `EnvironmentList.qml`. All strings are in `src/i18n/en.json` and `src/i18n/da.json`. No new keyboard shortcuts.

### Opt-in Camera, USB/Input and CUPS Printer Devices (`rust/crates/aibox-core/src/display/devices.rs`, `display/mod.rs`, `incus/list/`, `provision/create.rs`, `cli/commands/env.rs`, `rust/crates/aibox-app/src/qt_backend.rs`, `qt_backend_health.rs`, `qt_backend_task.rs`, `src/qml/panels/ExtraDevicesCard.qml`, `EnvironmentInspector.qml`, `src/resources.qrc`, `src/i18n/`)

- Added `aibox-core::display::devices` with `ExtraDeviceToggles` (`camera`, `usb`, `printer`), a testable `HostDevices` detector, `ExtraDevicesPlan`, and the apply/remove/set shell snippets shared by GUI Start, Enter, `aibox enter`, and `aibox exec`. Configuration lives in `user.aibox.camera`, `user.aibox.usb`, and `user.aibox.printer`; the serialized environment fields are `cameraEnabled`, `usbEnabled`, and `printerEnabled`. All three are **Off** by default, and legacy instances with old device names are not enabled implicitly.
- Detection keeps only numeric node names: `/dev/video*` for the camera, and `/dev/input/event*`, `/dev/input/js*`, and `/dev/input/mouse*` for USB/input. Nodes are sorted and deduplicated. The printer socket is `/run/cups/cups.sock` when it exists. Missing categories produce a warning instead of failing the whole plan.
- Camera and USB/input add one `unix-char` device per host node with `source` and `path` set to the same absolute host path, `mode=0666`, and `required=false`, so a node that disappears on the host cannot block a Start. Device names are `camera-video0`, `input-event0`, `input-js0`, and `input-mouse0`.
- Printer adds the `printer` proxy device (`connect=unix:/run/cups/cups.sock`, `listen=unix:/run/cups/cups.sock`, `bind=container`, `mode=0666`) and exports `CUPS_SERVER=/run/cups/cups.sock`. The apply snippet creates `/run/cups` in the container and always removes/re-adds only `camera-*`, `input-*`, and `printer`.
- `remove_extra_devices_script` discovers device names from `incus config device show` and removes any name starting with `camera-`/`input-` or equal to `printer`, so names that no longer exist on the host cannot linger. The loop is quoted and tolerant (`|| true`).
- `set_extra_devices_script` writes all three toggles and removes stale devices immediately, including while the instance is stopped, so turning one category Off cannot leave its devices behind while another category stays On. New devices are only added while the instance is `RUNNING`; the next Start/Enter applies them again. Stop keeps the configured devices for the next run.
- Create sets all three keys to `off` for GUI and headless containers and attaches no extra devices by default. The backend invokable `setEnvironmentExtraDevice(name, kind, enabled)` accepts `camera`, `usb`, or `printer`, rejects empty names, busy tasks, templates, and VMs, rebuilds the toggles from the selected environment, and refreshes through the normal task path.
- The **Extra Devices** card sits after **Host Services (D-Bus)**, is hidden for VMs, disabled for templates or while busy, and exposes **Camera**, **USB / Gamepad**, and **Printer (CUPS)** toggles. It warns that camera and input devices grant real host hardware access, that the printer exposes the host CUPS socket, and that USB/input exposes keyboard, mouse, and gamepad event devices. All strings are in `src/i18n/en.json` and `src/i18n/da.json`.
- Security model: the camera and input nodes are real `/dev` char devices and the CUPS proxy reaches the host print daemon; enable them only for trusted environments. USB/input can observe keyboard and mouse events from the host, so it is not a sandbox escape but a deliberate hardware-sharing grant. No new keyboard shortcuts.

### Filtered Host D-Bus Session: Notifications, Portals, File Pickers, Screen Sharing and Tray (`rust/crates/aibox-core/src/display/dbus.rs`, `display/dbus_auth_proxy.rs`, `display/mod.rs`, `incus/list/`, `provision/`, `cli/commands/env.rs`, `rust/crates/aibox-app/src/lib.rs`, `qt_backend*.rs`, `src/qml/panels/HostServicesCard.qml`, `EnvironmentInspector.qml`, `src/resources.qrc`, `src/i18n/`)

- Added `aibox-core::display::dbus` with `DbusMode` (`on`/`off`), a testable `HostDbus` detector, `DbusPlan`, and the apply/stop/test shell snippets shared by GUI Start, Enter, `aibox enter`, `aibox exec`, and Create. Configuration lives in `user.aibox.dbus`; the serialized environment field is `dbusEnabled`.
- The chain has two host processes per environment. `xdg-dbus-proxy` connects to the real session bus and exposes a private `filter.sock` with `--filter --talk=` allowlist entries; `aibox --dbus-auth-proxy` listens on `auth.sock`, connects to `filter.sock`, and rewrites the D-Bus auth exchange for the container. The hidden `aibox --dbus-auth-proxy <listen> <bus>` mode is an internal implementation detail and is not part of the user-facing command list.
- Plain `xdg-dbus-proxy` cannot serve an Incus container because the container's root UID differs from the host user: the proxy forwards the container's `AUTH EXTERNAL` line while the host bus sees the Incus/proxy credentials and replies `REJECTED EXTERNAL`. The auth proxy runs as the host user, rewrites `AUTH EXTERNAL <...>` and `DATA <...>` to the host UID encoded as hex of its ASCII decimal form (UID 1000 becomes `31303030`, not `3e8`), preserves the leading NUL byte and every other auth line, and sends the first chunk with explicit `SCM_CREDENTIALS` (pid/uid/gid). Bytes after `BEGIN` are forwarded raw. Pure `uid_auth_hex` and `rewrite_auth_lines` helpers cover partial lines, missing NULs, `DATA`, and passthrough cases.
- Per-environment state lives under `$XDG_RUNTIME_DIR/aibox-dbus/<sanitized-env>/` with `auth.sock` (public to the Incus proxy, `0600`), `filter.sock` (private, `0600`), `auth.pid`, and `filter.pid`; the directory is `0700`. Apply starts the filtered proxy first, then the auth proxy, reuses healthy PIDs/sockets, removes stale files, and then idempotently removes/re-adds the `dbus` proxy device (`connect=unix:<auth.sock>`, `listen=unix:/run/user/<uid>/bus`, `bind=container`, `mode=0666`). It also creates `/run/user/<uid>` inside the container.
- The allowlist is explicit: `org.freedesktop.Notifications`, `org.freedesktop.portal.Desktop`, `org.freedesktop.portal.Documents`, and `org.kde.StatusNotifierWatcher`. `org.freedesktop.secrets` and every other name stay blocked. Tray item names are best-effort because the proxy rejects wildcard `--own=org.kde.StatusNotifierItem-*` names; the watcher itself is allowed, so applications that can use a static name appear while dynamic tray items may not.
- `dbus_test_script` runs inside the environment with the bridge environment and uses `gdbus` to ping the portal and notification services, then verifies that `org.freedesktop.secrets` is denied. The **Host Services (D-Bus)** card exposes a **Filtered bus** toggle, the **Test Host Services** action, an explanation of what is shared, and the honest tray limitation; it is hidden for VMs and disabled for templates or while busy. All strings are in `src/i18n/en.json` and `src/i18n/da.json`.
- Create enables the bridge for GUI containers (`user.aibox.dbus on`) and disables it for headless presets and VMs. Legacy instances without the key infer On from an existing `dbus` device, otherwise they follow `desktop_enabled`, so existing GUI environments gain portals while headless ones stay off; an explicit `off` always wins.
- Stop teardown kills both PIDs (`TERM`, then `KILL` after a short grace), removes sockets/pid files, and removes the `dbus` device, including through `aibox stop`, the GUI Start/Stop toggle, and the idle auto-stop path. The Off toggle performs the same teardown even while the instance is stopped. `stop_environment_script_with_session` and `prepare_toggle_start_stop_with_session_and_stop` keep the legacy wrappers and golden fixtures byte-compatible when no stop snippet is supplied. The critical-disk watchdog auto-stop is a pure health batch without host plan context, so it leaves the two proxies running; the next Start reuses them, and the next Stop/Off tears them down.
- Security model: the container never receives the host bus socket directly and never gets `org.freedesktop.secrets`; only the four allowlisted well-known names are reachable. The auth proxy exists solely to bridge the Incus UID mismatch and does not add names to the allowlist. Host processes run as the user, sockets are `0600`, and the state directory is `0700`. The bridge is off by default for headless environments. No new keyboard shortcuts.

### Native Appearance: Host Fonts, Icons, GTK Theme and Cursor (`rust/crates/aibox-core/src/display/appearance.rs`, `display/plan.rs`, `provision/create.rs`, `cli/commands/env.rs`, `rust/crates/aibox-app/src/qt_backend_task.rs`, `src/qml/panels/DesktopIntegrationCard.qml`, `src/i18n/`)

- Added `aibox-core::display::appearance` with `AppearancePlan`, `HostAppearance`, `GtkSettings`, and a testable detector that takes an environment getter, an existence predicate, and a home path. Detection covers `/usr/share/fonts`, `/usr/share/icons`, `/usr/share/themes`, and the user directories `~/.local/share/fonts`, `~/.local/share/icons`, `~/.fonts`, `~/.icons`, `~/.themes`, `~/.config/gtk-3.0`, and `~/.config/gtk-4.0`; every source is optional, so a minimal host or a missing GTK config never fails the session.
- Existing sources become `disk` devices mounted with `readonly=true` and stable names (`fonts-system`, `fonts-user`, `fonts-legacy`, `icons-system`, `icons-user`, `icons-legacy`, `themes-system`, `themes-user`, `gtk3-config`, `gtk4-config`). System directories keep their `/usr/share/...` paths, while user directories map into the container root home (`/root/.local/share/fonts`, `/root/.themes`, `/root/.config/gtk-3.0`, and so on) because Omarchy containers run programs as root. Non-root container users keep their own home and still see the system directories; this is best-effort, like the display and audio bridges.
- Environment precedence is explicit: `XCURSOR_THEME` uses the host value, then `gtk-cursor-theme-name`, then `default`; `XCURSOR_SIZE` uses the host value, then `gtk-cursor-theme-size`, then `24`, and only accepts an integer in `8..=256`. `GTK_THEME` is forwarded unchanged from the host when set, otherwise it comes from `gtk-theme-name` with `:dark` appended when `gtk-application-prefer-dark-theme=1`. If the settings file has no theme name, no `GTK_THEME` is invented.
- Added a pure `parse_gtk_settings` parser for `gtk-theme-name`, `gtk-icon-theme-name`, `gtk-cursor-theme-name`, `gtk-cursor-theme-size`, and `gtk-application-prefer-dark-theme` that tolerates comments, group headers, whitespace, quoted values, inline comments, duplicates, and missing keys. The settings file is read only for precedence; the mounted directory is read-only, so the environment cannot rewrite host configuration.
- `apply_appearance_devices_script` creates every target parent inside the container, removes all appearance devices, and re-adds the planned read-only mounts; `remove_appearance_devices_script` removes the full stable list. Devices are re-applied on every Start/Enter, so Omarchy/Hyprland font, icon, or theme additions are picked up on the next session. Turning **Desktop Integration** Off also removes the appearance mounts, and VMs never receive them.
- Appearance runs only when Desktop Integration is On: the plan is merged into the session environment after display/audio/downloads/GPU (first value still wins), the apply script is appended to the GUI Start, Enter, `aibox enter`, `aibox exec`, and Create session snippets, and create skips it for headless presets and VMs. There is no separate appearance toggle. The **Desktop Integration** card now states that fonts, icons, GTK theme, and cursor follow the host, with the string added to `src/i18n/en.json` and `src/i18n/da.json`.
- Color-scheme (dark/light preference for portal-aware applications) is not set by this module. It arrives with the D-Bus/portal module, which can forward the host preference without hardcoding Omarchy-specific colours. No new keyboard shortcuts.

### GPU & Video Acceleration: `/dev/dri` Detection, Health Check and In-Container Test (`rust/crates/aibox-core/src/display/gpu.rs`, `rust/crates/aibox-core/src/health/checks/devices.rs`, `rust/crates/aibox-core/src/health/checks/mod.rs`, `rust/crates/aibox-app/src/qt_backend.rs`, `qt_backend_health.rs`, `src/qml/panels/GpuVideoCard.qml`, `src/qml/panels/EnvironmentInspector.qml`, `src/resources.qrc`, `src/i18n/`)

- Added `aibox-core::display::gpu` with `GpuInfo` (`dri_dir`, `render_nodes`, `card_nodes`, `intel`), `detect_gpu()`, and the testable `detect_gpu_with(&Path)` / `detect_gpu_at(dri, sysfs)` pair. Detection reads `/dev/dri` entries, accepts only `renderD*`/`card*` names with a numeric suffix, and detects Intel by reading `0x8086` from `/sys/class/drm/card*/device/vendor`. Missing directories or unreadable vendor files degrade to empty nodes instead of failing.
- Added `gpu_env()` / `gpu_env_with()`: the host `LIBVA_DRIVER_NAME` is forwarded to containers only when the host sets it, so AIBox never hardcodes or guesses a VA-API driver. `gpu_test_script(name, env)` runs inside the environment with the same desktop session variables as Enter/exec and prints `ls -l /dev/dri`, `vainfo` (or `vainfo is not installed (install libva-utils)`), `glxinfo -B` (or `glxinfo is not installed (install mesa-utils)`), `XDG_SESSION_TYPE`, and `LIBVA_DRIVER_NAME`. Every probe is optional and the script never aborts on a missing tool; names, values, and the inner script are shell-quoted.
- Added the `gpu_devices` host check (title **GPU render nodes (/dev/dri)**) after `ai_gui_profile` in `CANONICAL_CHECK_ORDER`, `run_health_checks`, and `HealthCheckCache::run_with_cadence`. It passes when a `renderD*` node exists, returns a warning when only `card*` nodes exist, and fails when `/dev/dri` is missing. The detail lists the nodes, notes that `ai-gui` exposes them with `mode=0666` so container root can access them, and recommends installing `mesa`, `intel-media-driver`, `libva-utils`, and `mesa-utils` inside the environment for VA-API/WebGL/GL. The check reads host files only and needs no root.
- Added the **GPU & Video** inspector card (hidden for VMs and presets without `GPU`) with a **Test GPU** action. The backend `testEnvironmentGpu(name)` rejects empty/busy/template/VM targets, builds the display session environment plus `LIBVA_DRIVER_NAME`, and runs the diagnostic through `run_shell_task` so output lands in the task log.
- `ai-gui` containers expose `/dev/dri` with `mode=0666`, so container root does not need the host `render`/`video` groups. A non-root container user still needs matching render/video GIDs; AIBox documents this instead of changing idmaps. No new keyboard shortcuts.

### Shared Download Folder: `/home/workspace/download` (`rust/crates/aibox-core/src/display/downloads.rs`, `rust/crates/aibox-core/src/provision/create.rs`, `rust/crates/aibox-core/src/cli/commands/env.rs`, `rust/crates/aibox-app/src/qt_backend_task.rs`, `rust/crates/aibox-core/src/config/defaults.rs`, `src/qml/panels/EnvironmentInspector.qml`, `src/i18n/`)

- Added `aibox-core::display::downloads` with `CONTAINER_DOWNLOAD_DIR`, `download_dir_script`, `download_env`, and a pure `upsert_download_dir` helper that replaces an existing `XDG_DOWNLOAD_DIR=` line in place, appends it when missing, collapses duplicates, and preserves every other `XDG_*_DIR` entry, comments, and blank lines. Values are quoted and shell-escaped, and applying the helper twice is a no-op.
- The host-side snippet runs `incus exec` to create `/home/workspace/download` and write `~/.config/user-dirs.dirs` inside the instance (root containers use `/root/.config`). The merge happens inside the container with `awk` plus a temp file and `mv`, so entries added by the user or an application survive; a fresh container receives the helper-computed file. Failures are tolerated so VMs without an Incus agent still Start/Enter, and the snippet is idempotent on every run.
- Wired into every entry path: Create (`create_environment_script_with_session`), GUI Start (`session_bridge_script_for_env`) and Enter preparation, `aibox start`/`aibox enter`, and `aibox exec` (`XDG_DOWNLOAD_DIR` in the merged session environment). Existing environments pick the change up on their next Start/Enter/exec.
- Added `download/` to `default_diff_excludes()` so new configurations do not report downloaded files as workspace changes. Existing saved configurations keep their own exclude list and are not migrated silently.
- The **Shared Workspace** card now shows a **Downloads** row with `/home/workspace/download` next to the Host ↔ Guest row. Added the `Downloads` string to `src/i18n/en.json` and `src/i18n/da.json`. No new keyboard shortcuts.

### Audio and Microphone Bridge: Per-Environment Off / Output / Output + Mic (`rust/crates/aibox-core/src/display/audio.rs`, `rust/crates/aibox-core/src/provision/`, `rust/crates/aibox-core/src/cli/commands/env.rs`, `rust/crates/aibox-app/`, `src/qml/panels/AudioCard.qml`, `src/i18n/`)

- Added `aibox-core::display::audio` with `AudioMode` (`off`, `output`, `full`), host Pulse/PipeWire socket detection (`$XDG_RUNTIME_DIR/pulse/native`, `$XDG_RUNTIME_DIR/pipewire-0`, and the `pulse/cookie` when present), and an `AudioPlan` shared by GUI Enter, `aibox enter`, `aibox exec`, Start, and Create.
- `Output` adds a `pulse` proxy (`connect=unix:<host pulse socket>`, `listen=unix:/run/user/<uid>/pulse/native`, `bind=container`, `mode=0666`), sets `PULSE_SERVER` (plus `XDG_RUNTIME_DIR`), and mounts the host cookie read-only at `/run/aibox/pulse-cookie` with `PULSE_COOKIE` only when the file exists. `Full` additionally adds a `pipewire` proxy and `PIPEWIRE_REMOTE=pipewire-0`; a missing PipeWire socket falls back to Pulse with a warning, and a missing Pulse socket warns that nothing can play.
- Apply scripts create `/run/user/<uid>/pulse` and `/run/aibox` before adding devices, remove/re-add devices on every Start/Enter, and remove `pulse`, `pipewire`, and `pulse-cookie` when audio is Off even while the instance is stopped. `set_audio_mode_script` writes `user.aibox.audio` and only applies devices while the instance is `RUNNING`.
- **Mic limitation:** `Output` avoids exposing the native PipeWire socket, but the PulseAudio compatibility socket still carries the host's source (microphone) ports, so per-application microphone denial is not enforced. True denial needs a future PipeWire policy layer; the UI and code document this instead of claiming stronger isolation.
- Per-environment `audioMode` is parsed from `user.aibox.audio`; legacy instances without the key infer `full` from a `pipewire` device, `output` from a `pulse` device, and otherwise `off`. GUI container presets now create with `output` and apply audio devices after launch; headless presets and VMs stay `off`. Display and audio snippets are combined and their environment pairs deduplicated (display wins) for every entry path.
- New **Audio & Microphone** card with `Off` / `Output` / `Output + Mic` chips, a mode explanation, the honest mic note, and a **Test Audio** action that runs `pactl info` inside the environment and reports the result in the task log. The card is hidden for VMs and disabled for templates or while busy.
- README notes that containers need `pactl` (PulseAudio utilities) or `pipewire-pulse` installed to make **Test Audio** succeed; AIBox does not install packages inside environments automatically.

### Native Wayland Display with Safe X11 Fallback (`rust/crates/aibox-core/src/display/`, `src/qml/panels/DesktopIntegrationCard.qml`, `src/i18n/`)

- Desktop integration now prefers native Wayland. When `WAYLAND_DISPLAY` resolves (relative to `XDG_RUNTIME_DIR` or absolute), a `wayland` proxy device exposes `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` as `/run/user/<uid>/wayland-0` inside the instance with `bind=container` and `mode=0666`, and the environment carries `WAYLAND_DISPLAY=wayland-0`, `XDG_RUNTIME_DIR`, `XDG_SESSION_TYPE=wayland`, `MOZ_ENABLE_WAYLAND=1`, `QT_QPA_PLATFORM=wayland;xcb`, `GDK_BACKEND=wayland,x11`, `SDL_VIDEODRIVER=wayland`, `ELECTRON_OZONE_PLATFORM_HINT=auto`, `CLUTTER_BACKEND=wayland`, and the host `XDG_CURRENT_DESKTOP` when set.
- The safe X11 proxy (`xhost +si:localuser:root`, no `xhost +local:`) stays as a fallback for legacy toolkits, Wine, and Java. Both devices are applied when both sockets exist; Wayland-only hosts warn that the X11 fallback is unavailable, and no-socket hosts warn once.
- Apply scripts now prepare the container-side parent directories before adding devices (`/run/user/<uid>` for Wayland, `/tmp/.X11-unix` for X11) and remove/re-add devices on every Start/Enter so a host socket changed by logout/login is refreshed. `remove_devices_script` and the Off branch of `set_desktop_mode_script` remove both `wayland` and `x11`; the On branch only applies devices while the instance is `RUNNING`, leaving the config key set for the next Start/Enter when stopped.
- The **Desktop Integration** card and README now describe native Wayland with X11 fallback, and clipboard/drag-and-drop/HiDPI following the Wayland session.

### Desktop Session Bridge: Safe X11 Proxy, `aibox exec` GUI Support & Per-Environment Toggle (`rust/crates/aibox-core/src/display/`, `rust/crates/aibox-core/src/provision/`, `rust/crates/aibox-core/src/incus/list/`, `rust/crates/aibox-core/src/cli/commands/env.rs`, `rust/crates/aibox-app/`, `src/qml/panels/DesktopIntegrationCard.qml`, `src/i18n/`)

- Added the `aibox-core::display` module (`host.rs`, `plan.rs`): one host-session detector and one `DisplayPlan` builder shared by GUI Enter, `aibox enter`, and `aibox exec`, so every entry path gets the same desktop devices and environment variables.
- Replaced the container X11 disk mount and `xhost +local:` grant with an Incus `proxy` device (`connect=unix:<host socket>`, `listen=unix:<host socket>`, `bind=container`) plus `xhost +si:localuser:root`, which authorizes only the host-side Incus proxy instead of every local X process. Desktop devices are removed and re-added on Start/Enter so a changed host socket (after logout/login) is picked up automatically.
- `aibox exec` now receives `DISPLAY` when desktop integration is on, so `aibox exec firefox` (and other GUI commands) works like Enter instead of running headless.
- Added per-environment `user.aibox.desktop` (`on`/`off`) with a **Desktop Integration** card in the inspector. Off is a pure headless/server mode. Legacy instances without the key infer their state from an existing `x11`/`wayland` device, and `desktopEnabled` is exposed to QML.
- Added `build_prepare_script_with_desktop`, `start_environment_script_with_desktop`, `create_environment_script_with_desktop`, and the `*_with_env` exec/enter builders while keeping the existing golden-tested wrappers byte-compatible.

### Security, Reliability, UI Responsiveness & QML Optimization Pass (`aibox-core`, `aibox-app`, `src/qml/`, `src/i18n/`)

- **Core safety & correctness fixes (`aibox-core`):**
  - Fixed `stat` format specifiers (`%T`/`%i`), `btrfs qgroup show -f --raw`, `wipe_environment_script` strict error handling (`set -euo pipefail`), `resize_storage_pool_script` shell quoting, `is_vm_env_type` (`"VM"` and `"VIRTUAL-MACHINE"`), and `atomic_write_with` sequence/exclusive creation.
  - Hardened path/snapshot validation across `util/paths.rs`, `session.rs`, `history.rs`, `workspace/diff/`, `workspace/mounts.rs`, `backup/orphans.rs`, and `cli/commands/snapshot.rs` (canonical containment checks, safe path/ID sanitization, FIFO/symlink guards).
  - Replaced `try_wait` + sleep polling with `SystemRunner::run_with_timeout` (`libc::waitid(WNOWAIT)` + concurrent stdout/stderr reader threads), added `TaskLock` start-time verification and `SIGTERM` grace before `SIGKILL` in `cancel_running_task`, drained final `task.log` bytes on background completion, fixed UTF-8 slicing panics in `history.rs` and `egress.rs`, persisted `swapOptions` cleanly, and fixed `secrets` permission checks and error propagation.
  - Optimized single-pass theme key/value parsing (`theme/parse.rs`), bounded `egress.rs` aggregation with `select_nth_unstable_by_key`, added `WorkspaceDiffCache` (`mtime` + TTL) and `dir_entry.file_type()` fast paths, avoided rewriting clean monthly history JSONL logs, and skipped idle core-weight reads or duplicate `incus profile show` calls.
- **App backend & async offloading (`aibox-app`, `cpp/shim/test_helpers.cpp`):**
  - Offloaded blocking DNS allowlist resolution (`set_network_mode`, `set_egress_recording`, `clone_environment`, `toggle_start_stop`), `check_export_space` (via async `exportSpaceInfo` + `refreshExportSpace`), `verify_backup_archive`, `enable_file_access` listener polling, and `hyprctl` rounding checks off the Qt thread with generation cancellation; extracted background scheduler/monitor/inotify task-watch workers into `qt_backend_watch.rs` with wakeable shutdown handling.
  - Preserved main-thread environment edits across unchanged worker refreshes (`env_config_gen`), fixed `download_os_image` lock pre-checks and `set_environment_auto_snapshot` target selection, added missing `demo_mode` guards (`wipe_environment`, `clear_operation_history`, `enter_environment`, backups/sessions/secrets/egress), cached `secrets_list_cache` and `TranslatorStateRust::language_str`, and ensured null-terminated `argv` and signal cleanup in test shims.
- **QML bug & rendering fixes (`src/qml/`, `src/i18n/da.json`):**
  - Fixed allowlist draft loss on 4s telemetry refreshes (`Main.qml`, `AppState.qml`), `HelpOverlay` vertical overflow (`ScrollView` + bounded height), `ChangeReviewDialog` stale diff leakage when no workspace snapshot exists, `ChipInput` backspace key handling (`Qt.Key_Backspace`), `StopDialog` background-stop race and `disabled` state in `WipeDialog`/`RestoreDialog`, `ShortcutMap` `"3"` modal guard and `DialogHost` `osEditorVisible` cleanup, `AppearanceSection` auto-dismissing save notices, `BackupsDialog` async `exportSpaceInfo` + import form reset, `FirstRunDialog` `Component.onCompleted` initialization, and removed duplicate `"Interface"` key in `src/i18n/da.json`.
  - Reduced per-tick QML/C++ marshalling by switching list counts to `backend.count` and `ListView.count`, caching `backend.selectedEnvironment`/`poolInfo`/`diffSummary`/`secretsList`/`environmentSecrets`/`templates`, keeping `NetworkModeCard` telemetry and `EnvironmentInspector` per-core `MeterBar` delegates persistent across 4s refreshes (`MetricCell`, `coreCount`), and gating `runningEnvironmentCount()` on active pool-resize confirmation.

### Performance Optimization & Bug-Fix Maintenance Pass (`aibox-core`, `aibox-app`, `src/qml/`, `src/i18n/`)

- **Single-pass `incus list` parsing & O(N) pool quota aggregation (`incus/list/`, `health/pool.rs`, `engine.rs`, `qt_backend_health.rs`):** Removed redundant `IgnoredAny` pre-validation and third JSON re-parse by introducing `parse_checked` / `parse_if_changed_checked` (validating in one pass), `Environment.root_pool` (`#[serde(skip)]`), `StoragePoolInfo::to_value` (avoiding stringify + reparse), and `sum_env_root_disk_quotas` across already-parsed `Environment` structs.
- **Core I/O & streaming optimizations (`incus/list/parse.rs`, `snapshot/workspace.rs`, `snapshot/sizes.rs`, `backup/space.rs`, `task/progress.rs`):** Cached `/proc/swaps` once per refresh, fast-failed `is_btrfs_subvolume` via `symlink_metadata` inode check before `statfs`, replaced the `try_wait` + `sleep(10ms)` polling loop in `container_workspace_path_for` with `mpsc::recv_timeout` + `SIGKILL`, switched `dir_size_recursive` to `entry.file_type()`, added `SnapshotSizeCache::prune_deleted_envs`, fixed `evaluate_check_background_task` concurrent-append offset (`new_offset + buf.len()`), and eliminated O(N^2) per-line `drain()` in `feed_process_output_streaming`.
- **App backend caching & bug fixes (`qt_backend*.rs`, `qt_theme.rs`):**
  - Cached `selectedEnvironment` and `templates` on `BackendRust` (`QMap`/`QList` copy-on-write clones on read) instead of re-serializing JSON to `QVariantMap` on every QML property access.
  - Replaced `v.to_string()` allocation in `hash_json_values` with zero-allocation recursive `Value` hashing.
  - Preserved real pool quota totals when `list_unchanged && include_pool` (and updated pool totals when quotas change between 30s pool polls), coalesced concurrent `refresh_with_options` calls via `pending_refresh` instead of dropping them, and synced `selectedEnvironment` + `templates` when `schedule_snapshot_size_worker` completes.
  - Made `refresh_stale_report` asynchronous (off the Qt thread) with generation cancellation and removed redundant 4-second background stale-report rescans; moved `sync_config_properties` to `qt_backend_config.rs` and persisted config before mutating in-memory `Engine::config` (also syncing `paths` and `refresh_backups` on `save_settings`).
  - Added `file_diff_generation` guard in `load_file_diff`, deduplication in `prefetch_os_image`, watchdog map pruning for deleted environments, demo-mode mutation syncing (`export_and_wipe_environment`, `set_environment_secrets`, `set_environment_record_sessions`), and directory-watched Hyprland rounding updates with a 30s fallback in `qt_theme.rs`.
- **QML & i18n polish (`src/qml/`, `src/i18n/`):** Cached `backend.selectedEnvironment`, `backend.poolInfo`, and `backend.staleReport` in local `readonly` properties to avoid repeated C++→JS map conversions, enabled `reuseItems: true` on `snapListView`, `diffListView`, and `egressListView`, prevented `BackupsDialog` from re-walking the workspace on 4-second metric ticks, included `*.tar.zst` in the backup file filter, and added `"WARN"` badge styling for warning history entries (with `en.json` and `da.json` parity).
- **Tests:** Added unit tests for `sum_env_root_disk_quotas`, `parse_checked` + `root_pool`, `SnapshotSizeCache::prune_deleted_envs`, large-chunk `feed_process_output_streaming`, unchanged-list pool quota preservation, and zero-alloc `hash_json_values`.

### Root Files Toggle Stuck on `OFF` (`rust/crates/aibox-core/src/workspace/file_access.rs`, `src/engine.rs`, `cli/commands/env.rs`, `rust/crates/aibox-app/src/qt_backend.rs`, `qt_backend_refresh.rs`, `qt_backend_workspace.rs`, `tests/backend_qobject.rs`)

- **Toggle state source (`qt_backend.rs`):** `selectedEnvironment` now attaches the live `fileAccessActive` / `fileAccessPort` / `fileAccessUrl` keys, so the **Root Files** card reflects an already running SFTP listener. Previously only the environment list carried these keys, so the inspector toggle stayed `OFF` while the listener was up, and clicking it called `enableFileAccess`, which returned early because the process was alive.
- **Key name mismatch (`qt_backend_refresh.rs`):** The refresh path wrote `fileAccessEnabled` while every QML and CLI consumer reads `fileAccessActive`; both paths now share `attach_file_access_fields` from `aibox-core`.
- **Refresh cadence (`engine.rs`, `qt_backend_refresh.rs`):** Root file access state is re-evaluated on every refresh and the environment model hash is compared every poll. Previously a listener start or stop never changed `incus list` JSON, so the model stayed stale until an unrelated environment field changed.
- **Stale engine cache (`qt_backend_refresh.rs`):** `sync_environments_from_engine` now stores the recomputed file-access state in `engine.file_access`, so enable/disable take effect immediately instead of after the next poll.
- **Idempotent enable (`qt_backend_workspace.rs`):** `enableFileAccess` on an already running listener now resyncs the model instead of returning silently.
- **Tests:** Added `attach_file_access_fields_uses_gui_key_names` in `aibox-core` and `selected_environment_reports_live_root_file_access` in `tests/backend_qobject.rs`, covering a live listener fixture, the selected-environment map, the environment list, and the disable path.

### Container Swap Limits, Host Swap Warning & Live Quota Editing (`incus/list`, `provision`, `aibox-app`, `src/qml`)

- **Container swap controls (`limits.memory.swap`):** Added `swapLimit` to the environment model and parser. Containers expose `Off`, `Host` (Incus default), and fixed sizes (`2GiB`, `4GiB`, `8GiB`). New environments default to `Off`, while `Host` leaves the Incus default untouched. VMs hide the control because their swap is guest-managed.
- **Live edits for existing environments:** `update_environment_resources` now accepts a swap value. `Off` writes `limits.memory.swap=false`, a size writes that value, and `Host` unsets the key. Updates apply live without restarting the container. Clone plans copy an explicit source value and leave the copied setting untouched when the source follows the host default.
- **Host swap visibility (`health/swap.rs`):** Reads `/proc/swaps` and exposes `hostSwapAvailable`. Create and Quotas show a warning when the host has no active swap. AIBox never creates host swap automatically.
- **Configurable swap choices:** Added `swapOptions` to the configuration model. Settings → Create Options exposes a swap chip editor (up to 4 choices) that accepts `Off`, `Host`, or a size such as `4GiB`, canonicalizes boolean aliases, rejects duplicates or invalid values, and resets with the other create defaults. `Off` and `Host` are always present and their chips are locked.
- **UI and localization:** Added swap chips to Create and Edit Quotas, a VM note for guest-managed swap, and a Swap Memory card to the environment inspector. Updated `src/i18n/en.json` and `da.json`.
- **Tests:** Added swap validation, script, parser, host-swap parser, and quota-editing coverage. Updated provision golden arguments to include `swapLimit`.

### QML UI: Fix Empty Quota/Settings Forms in Lazy-Loaded Dialogs, Size Unit Chips & Safer Toggle Saves (`src/qml/dialogs/EditQuotasDialog.qml`, `src/qml/panels/SettingsPanel.qml`, `src/qml/panels/settings/`, `src/qml/components/SizeUnitChips.qml`)

- **Lazy-loaded dialogs now populate saved values (`DialogHost.qml` loaders, `EditQuotasDialog.qml`, `SettingsPanel.qml`):** The lazily created dialogs open with `open` already true, so their `visibleChanged` handlers never ran and every form showed only placeholders. Both dialogs now load their state on `Component.onCompleted` as well as on later visibility changes, restoring the current instance quotas and the saved safety, create-option, and appearance settings.
- **Unit chips for size fields (`SizeUnitChips.qml`, `EditQuotasDialog.qml`, `src/resources.qrc`):** RAM, disk, and I/O quota fields now take a number only and offer compact unit chips (GiB/MiB/TiB for RAM and disk, MB/MiB/GB/GiB for I/O), pre-selecting the unit of the current instance. The dialog composes the final size spec and the pool overcommit warning uses the composed value.
- **Unticking safety toggles no longer demands the other fields (`SafetySection.qml`):** When automatic snapshots or the watchdog are disabled, empty numeric fields fall back to the stored configuration instead of failing validation.
- **Golden workspace replay isolation (`tests/golden/workspace.rs`):** The workspace replay now holds `GoldenEnvGuard` so the tilde-home case no longer races with other golden modules that temporarily set `HOME`.

### Tooling, Build & Test: Split `golden.rs`, `strip = true` Release Profile, `file_size_lint`, CI Workflow & Test/Coverage Helpers (`bin/`, `rust/Cargo.toml`, `rust/crates/aibox-core/tests/`, `.github/workflows/ci.yml`)

- **Split `golden.rs` (`tests/golden.rs`, `tests/common/mod.rs`, `tests/golden/*.rs`):** Split the 2600-line `tests/golden.rs` into 17 domain modules under `tests/golden/` (`backup`, `cli`, `config`, `diff`, `health`, `i18n`, `incus`, `network`, `provision`, `secrets`, `session`, `settings`, `snapshot`, `task`, `theme`, `util`, `workspace`) with shared `replay_jsonl` and `GoldenEnvGuard` helpers in `tests/common/mod.rs` (parallel execution for pure domains, mutex-guarded env and `TZ=UTC-7` restore plus deterministic `limits.cpu` fixture for host-independent CI execution).
- **Release profile stripping (`rust/Cargo.toml`):** Added `strip = true` to `[profile.release]` alongside `lto = "thin"`, `codegen-units = 1`, and `panic = "abort"`, reducing `rust/target/release/aibox` from 6.4M to 5.3M.
- **File size lint (`tests/file_size_lint.rs`):** Added an integration test enforcing the 1500-line ceiling on all non-test `.rs` and `.qml` source files (with a capped legacy allowlist entry for `qt_backend.rs` pending `app-backend` split).
- **Test & coverage tooling (`bin/test`, `bin/coverage`, `.github/workflows/ci.yml`):** Added `--fast` (release `--lib --tests`, skipping doc-tests) and `--nextest` flags to `bin/test` while keeping full `--release --locked` as default (warm `./bin/test` 18.44s vs 18.57s baseline), added `bin/coverage` wrapping `cargo llvm-cov -p aibox-core --summary-only`, and added a pull-request Arch Linux container CI workflow with in-progress concurrency cancellation in `.github/workflows/ci.yml`.

### QML UI: `Main.qml` & `CreateDialog.qml` Split, Lazy-Loaded Dialogs, Lightweight Delegates, `reduceMotion` & Dev Gallery Exclusion (`src/qml/`, `src/resources.qrc`, `aibox-app`)

- **Split `Main.qml` (`AppState.qml`, `ShortcutMap.qml`, `DialogHost.qml`, `Main.qml`):** Extracted shared window state and helper actions into `AppState.qml` (576 lines), global `Shortcut` definitions into `ShortcutMap.qml` (244 lines), and lazy modal loaders into `DialogHost.qml` (139 lines), reducing `Main.qml` from 999 lines to 78 lines.
- **Lazy-loaded dialogs (`DialogHost.qml`):** Wrapped all 18 modal dialogs and `SettingsPanel` in `DialogLoader` (`Loader` with `setSource(..., { "app": host.app })` on demand), cutting offscreen startup+grab wall time from ~1006 ms to ~750 ms (~256 ms faster) while preserving `qml_smoke` zero-warning verification across every dialog.
- **Split `CreateDialog.qml` (`dialogs/create/WorkspaceSection.qml`, `OsPickerSection.qml`, `ResourceSection.qml`):** Extracted the workspace/template picker, capability preset + OS grid, and disk/RAM/CPU/process/I/O quota sections into `src/qml/dialogs/create/`, reducing `CreateDialog.qml` from 632 lines to 199 lines.
- **Lightweight `ListView` delegates & `reduceMotion` (`EnvironmentList.qml`, `HistoryDialog.qml`, `MeterBar.qml`, `SettingsPanel.qml`):** Enabled `reuseItems: true` on `envListView`, `historyListView`, and `sessionsListView`, cached delegate display strings as `readonly` properties, and updated `MeterBar.qml` (and `ColorAnimation` durations) to respect `theme.reduceMotion` (duration `0`).
- **Release bundle cleanup & `qmlcachegen` evaluation (`src/resources.qrc`, `src/dev_resources.qrc`, `Cargo.toml`, `build.rs`, `test_helpers.cpp`):** Excluded `dev/ComponentGallery.qml` from `src/resources.qrc` in release builds (bundled only in debug or with `--features dev-gallery`, with `test_helpers.cpp` falling back to the local file for `theme_matrix`). Evaluated `cxx-qt-build` `qmlcachegen`/AOT (`QmlModule`): `/usr/lib/qt6/qmlcachegen` is available and supported by `cxx-qt-build`, but full AOT compilation requires migrating from `resources.qrc` + `QQmlContext::setContextProperty` (`backend`, `theme`, `translator`) to a `QmlModule` URI with `QML_SINGLETON` types; retained `resources.qrc` with lazy `Loader`s for now.

### App Theme & Translator: Shared Watcher, Directory Watches, Debounced Content-Hash Reloads & Event-Driven `hyprctl` (`rust/crates/aibox-app/src/qt_watcher.rs`, `qt_theme.rs`, `qt_translator.rs`, `tests/backend_qobject.rs`)

- **Shared directory watcher (`qt_watcher.rs`, `qt_theme.rs`, `qt_translator.rs`):** Consolidated `Theme` and `TranslatorState` file watching onto a single process-wide `SharedWatcher` thread using `recv_timeout` (zero polling), watching parent/target directories rather than individual files so atomic write-temp+rename saves and Omarchy theme symlink switches are detected reliably.
- **Debounced & content-hash-gated reloads (`qt_watcher.rs`, `qt_theme.rs`, `qt_translator.rs`):** Coalesced rapid filesystem event bursts in a 120 ms debounce window and compared file content hashes (`hash_files`) before parsing/reloading, skipping redundant reloads when watched directories emit unrelated events; verified with `coalesces_ten_file_events_within_50ms_into_single_reload` and `theme_qobject_burst_events_coalesced_to_single_reload` (10 writes in <50 ms → 1 reload).
- **Removed `sleep(15ms)` polling loop (`qt_theme.rs`):** Replaced the `try_wait` + `sleep(15ms)` loop in `query_hyprctl_rounding` with `mpsc::Receiver::recv_timeout(500ms)` and `SIGKILL` on timeout.

### App Backend: Worker Parsing, Split Modules, Adaptive Poll, Single Scheduler & Hash-Gated Signals (`rust/crates/aibox-app/src/`, `Main.qml`)

- **Split `qt_backend.rs` (`qt_backend.rs`, `qt_backend_refresh.rs`, `qt_convert.rs`):** Extracted refresh, background poll/monitor/watch workers, snapshot size worker, and stale/backup/session refresh helpers into `qt_backend_refresh.rs`, renamed `variant.rs` to `qt_convert.rs`, and brought `qt_backend.rs` under the 1500-line ceiling.
- **Worker-thread parsing & `Arc<[Environment]>` (`qt_backend_refresh.rs`):** Moved `Engine::apply_snapshot` parsing and JSON pre-serialization into `parse_refresh_in_worker` on the background thread, sharing `Arc<[Environment]>` between worker output and `BackendRust` so the Qt thread only applies snapshot-size cache updates and converts to `QVariant`.
- **Cadence separation & hash-gated signals (`qt_backend_refresh.rs`, `tests/backend_qobject.rs`):** Polled `incus list` on the fast cadence, `incus storage info/get` every 30s (`should_include_pool`), and `incus image list` only on-demand/lifecycle invalidation; gated `environmentsChanged` / `countChanged` / `selectedIndexChanged` on the serialized model hash (`hash_json_values`) and verified with `identical_refresh_emits_environments_changed_once`.
- **Single scheduler & adaptive polling (`qt_backend_refresh.rs`, `qt_backend_task.rs`, `qt_backend_workspace.rs`, `Main.qml`):** Replaced ad-hoc `thread::spawn` + `sleep` timers with a single debounced `SchedulerState` (`schedule_refresh`, `schedule_status_clear`), wired `Backend.setWindowActive` from `Main.qml` so polling scales between 4s/8s (active with running instances) and 20s (hidden/idle) with immediate focus-return refresh, and lowered idle task-watch wakeups to 5s (500ms when active + `inotify`).

### Core CLI: `ExitCode` Enum, `commands/` Split, `--json` Parity, Shell Completions & `clap` Evaluation (`rust/crates/aibox-core/src/cli/`, `README.md`)

- **Typed `ExitCode` enum (`cli/mod.rs`, `cli/parse.rs`, `cli/commands/`, `README.md`):** Added `ExitCode` (`Ok = 0`, `Failed = 1`, `Usage = 2`, `Busy = 3`, `NotFound = 4`) across CLI argument parsing and command execution, and documented the exit code table in `README.md`.
- **Modular `commands/` split (`cli/commands/mod.rs`, `env.rs`, `snapshot.rs`, `completions.rs`):** Split the 1058-line `cli/commands.rs` into focused submodules for environment lifecycle (`env.rs`), snapshot/restore/diff (`snapshot.rs`), shell completions (`completions.rs`), and shared dispatch/diagnostics/theme helpers (`mod.rs`).
- **Shell completions (`cli/commands/completions.rs`, `cli/parse.rs`, `cli/help.rs`, `README.md`):** Added `aibox completions <bash|zsh|fish>` generating standalone completion scripts for `bash`, `zsh`, and `fish`.
- **`clap` evaluation (`cli/parse.rs`):** Evaluated replacing the 357-line hand-rolled parser with `clap`; retained the zero-dependency parser because `clap` derive + custom GUI passthrough (`--project <dir>` without subcommand) + golden error-message parity would save fewer than 300 lines while adding proc-macro compile overhead and binary size.
- **Verification & golden tests (`cli/mod.rs`, `tests/golden/cli.jsonl`, `tests/golden.rs`):** Verified `--json` outputs across `list`, `check`, `snapshots`, `diff`, and `theme dump`, and added unit and golden tests for `ExitCode`, `completions`, `check --json`, `diff --json`, `snapshots --json`, and `enter` exit codes.

### Core Engine: Unified Refresh Path (`fetch_snapshot` / `apply_snapshot`), `RefreshDelta` & `EngineError` (`rust/crates/aibox-core/src/engine.rs`, `aibox-app`)

- **Unified refresh pipeline (`engine.rs`, `qt_backend.rs`):** Split refresh into `Engine::fetch_snapshot` / `Engine::fetch_snapshot_with_options` (pure I/O via `CommandRunner`, safe on worker threads) and `Engine::apply_snapshot` (pure state update + file access + pool/catalog evaluation). Removed the duplicated `sh -c` refresh script and `apply_refresh_output` in `Backend` so both CLI (`Engine::refresh`, `Engine::refresh_sync`) and GUI (`Backend::refresh_with_catalog`, `Backend::apply_refresh_snapshot`) share one code path.
- **`RefreshDelta` (`engine.rs`, `qt_backend.rs`):** `Engine::apply_snapshot` now returns `RefreshDelta` (`environments_changed`, `catalog_changed`, `pool_changed`, `list_parsed`, `allocated_bytes`, `unbounded_count`) so `Backend` only updates QVariant properties and emits `pool_info_changed`, `environments_changed`, and `os_catalog_changed` when state actually changes.
- **Typed `EngineError` (`engine.rs`):** Added `EngineError` (`thiserror::Error`) wrapping `IncusDaemonUnreachable`, `InvalidJson`, `ConfigError`, `SecretsError`, and `IoError`, replacing `Result<(), String>` on `Engine::refresh` and `Engine::refresh_sync`.
- **Verification & unit tests (`engine.rs`, `backend_qobject.rs`, `test_helpers.h/.cpp`):** Added mock-runner tests for unreachable Incus daemon, corrupted `incus list` JSON, missing storage pool, and `RefreshDelta` flags, plus a `backend_qobject` parity test confirming `Backend` and CLI `list --json` produce identical environment models from the same fixture.

### Core Task: Anti-PID-Reuse Lock, Atomic Writes, Streaming Incremental Log, `inotify` Watch & `result.json` (`rust/crates/aibox-core/src/task/`, `aibox-app`)

- **Anti-PID-reuse lock (`task/files.rs`, `task/lock.rs`, `task/runner.rs`):** Recorded `/proc/<pid>/stat` field 22 (`starttime`) alongside the PID in `task.pid` (`read_process_start_time`, `read_task_lock`, `write_task_lock`) and in `build_detached_launch_command`; `is_task_lock_active` now treats a live PID with a mismatched start time as stale.
- **Atomic writes (`task/files.rs`, `task/runner.rs`, `task/progress.rs`):** Switched `write_task_lock`, `write_task_meta`, `write_task_result`, `task.log` truncation, `task.sh` creation (`atomic_write_with_mode` `0o700`), and `redact_log_file_in_place` to `atomic_write`.
- **Incremental line-buffered log parsing (`task/progress.rs`, `qt_backend.rs`, `qt_backend_task.rs`):** Persisted `line_buffer` on `Backend` across ticks and switched `evaluate_check_background_task` and `evaluate_attach_existing_task` to `feed_process_output_streaming` / `flush_process_output_streaming` (with truncation reset when `file_len < offset`) so partial lines split across reads are buffered cleanly.
- **`inotify` task watch (`qt_backend.rs`):** Replaced the 250 ms polling loop with a `notify::recommended_watcher` on `state_dir` watching `task.log`, `task.pid`, and `result.json` with a 1 s fallback timeout.
- **Structured `result.json` (`task/files.rs`, `task/progress.rs`, `task/runner.rs`):** Added `TaskResult` (`exitCode`, `durationMs`, `lastStage`, `status`) written atomically to `state_dir/result.json` on completion, attach-finish, and cancellation (and cleared before a new task starts).
- **Verification tests (`task/files.rs`, `task/lock.rs`, `task/progress.rs`):** Added unit tests for `TaskResult` round-trip, live-PID with mismatched start-time stale lock detection, and mid-line split log parsing across incremental `evaluate_check_background_task` ticks.

### Core Incus: `list/` Split, Typed Serde Deserialization, Unchanged-Poll Skip, Rare Catalog & `incus monitor` (`rust/crates/aibox-core/src/incus/`, `aibox-app`)

- **Split `incus/list.rs` (`incus/list/mod.rs`, `model.rs`, `parse.rs`, `metrics.rs`, `quota.rs`):** Split the 1267-line monolithic `list.rs` into focused submodules for environment models, typed JSON parsing, CPU/network/proc-stat metrics, and root/device quota extraction while preserving all public re-exports.
- **Typed serde deserialization (`incus/list/parse.rs`, `incus/catalog.rs`):** Replaced `serde_json::Value` tree traversals with minimal typed `#[derive(Deserialize)]` structs (`#[serde(default)]` with null-safe and flexible scalar visitors) so unknown future Incus fields are ignored without errors and allocations are minimized.
- **Skip unchanged polls (`incus/list/parse.rs`, `qt_backend.rs`):** Added `hash_list_inputs` and `parse_if_changed` so byte-identical `incus list` polls (when no active CPU/network rates need settling and alert thresholds are unchanged) skip model rebuild, QVariant conversion, and `environments_changed` signals.
- **Rare OS catalog refresh (`qt_backend.rs`):** Added `refresh_with_catalog(bool)` so the periodic background metric poll skips `incus image list --format=json`, running catalog queries only at startup, manual refresh, or after create/import/image events.
- **Lifecycle event monitor (`incus/monitor.rs`, `qt_backend.rs`):** Added `parse_lifecycle_event` and a background `incus monitor --type=lifecycle --format=json` listener for instant state updates, extending the fallback metric poll interval from 4s to 10s while connected.
- **Verification & fixture (`tests/fixtures/incus/incus_list_20_instances.json`, `incus/list/mod.rs`, `incus/monitor.rs`):** Added a 20-instance Incus JSON fixture and verified `< 2 ms` release parse time, unknown-field tolerance, unchanged-poll skipping, lifecycle event parsing, and identical golden `environments_json` output.

### Core Provision: Structured Rollback, `ProvisionError` Validation, Fast CoW Clone, Image Pre-fetch & Script Templates (`rust/crates/aibox-core/src/provision/`, `aibox-app`, `CreateDialog.qml`)

- **Typed input validation (`provision/error.rs`, `provision/mod.rs`, `create.rs`, `clone.rs`, `lifecycle.rs`, `resources.rs`, `qt_backend_provision.rs`):** Added `ProvisionError` (`thiserror::Error`) and shared validation helpers (`validate_new_env_name`, `validate_limits`) so environment names, CPU cores, disk/RAM/process/I/O quotas, catalog selections, and workspace paths are validated in Rust before generating any shell script.
- **Structured reverse-order rollback (`provision/templates.rs`, `create.rs`, `clone.rs`):** Added `rollback_trap_snippet` (`EXIT` trap tracking `ROLLBACK_WS` and `ROLLBACK_INSTANCE`) to `create_environment_script` and `clone_environment_script` so mid-flight failures clean up created instances, network ACLs, and newly created workspace subvolumes/directories in reverse order while preserving pre-existing workspaces and logging `[rollback]` details to task history.
- **Fast clone (`provision/clone.rs`, `provision/templates.rs`, `qt_backend_provision.rs`):** Updated `incus copy` to use `--instance-only --stateless` and added `clone_environment_script_with_source` to clone the source workspace via `btrfs subvolume snapshot` (copy-on-write) when both source and destination reside on Btrfs.
- **Background OS image pre-fetch (`provision/resources.rs`, `qt_backend.rs`, `qt_backend_provision.rs`, `CreateDialog.qml`):** Added `prefetch_os_image_script`, `prepare_prefetch_os_image`, and `Backend::prefetchOsImage` to quietly pre-fetch uncached OS images in the background when an OS catalog entry is selected in `CreateDialog`.
- **Script templates (`provision/templates.rs`, `tests/golden/provision.jsonl`):** Extracted `CREATE_SCRIPT_TEMPLATE`, `CLONE_SCRIPT_TEMPLATE`, and `PREFETCH_IMAGE_TEMPLATE` with `render_template`, removed a duplicate workspace snippet at the end of `create_environment_script`, and updated golden fixtures.
- **Verification tests (`provision/create.rs`, `clone.rs`, `resources.rs`, `error.rs`):** Added `ProvisionError` validation tests, Btrfs snapshot clone test, OS image pre-fetch tests, and stage-by-stage failure rollback simulations (`@@STAGE:n`) across create and clone scripts.

### Core Health: `crate::process`, Explicit `socket_writable`, Check Cadence, Single-Query Idle Stats & `checks/` Split (`rust/crates/aibox-core/src/process.rs`, `health/`)

- **Extracted `crate::process` (`process.rs`, `engine.rs`, `cli/`, `golden.rs`):** Moved `CommandOutput`, `CommandRunner`, and `SystemRunner` out of `health::checks` into a dedicated `aibox_core::process` module and updated all core, CLI, and golden test callers.
- **Explicit `CommandRunner::socket_writable` (`process.rs`, `health/checks/incus.rs`):** Replaced the `__socket_rw__` pseudo-program convention in `SystemRunner` with a typed `fn socket_writable(&self, path: &str) -> bool` method on `CommandRunner` (using `libc::access` in `SystemRunner`).
- **Modular `checks/` split (`health/checks/mod.rs`, `host.rs`, `incus.rs`, `devices.rs`):** Split `health/checks.rs` into focused submodules for host checks (`host.rs`), Incus/pool checks (`incus.rs`), and device/profile checks (`devices.rs`), preserving all `aibox_core::health::checks` exports.
- **Per-check cadence & result caching (`health/checks/mod.rs`):** Added `CheckCadence` (`Static` vs `Dynamic`), `CheckRunMode` (`StartupOrManual` vs `Poll`), `CachedHealthCheck`, and `HealthCheckCache::run_with_cadence` so background polls re-evaluate only dynamic checks (`incus_daemon`, `pool_capacity`) while preserving cached static check results and timestamps.
- **Single-query idle stats (`health/idle.rs`):** Added `IdleInstanceStats`, `extract_idle_stats_from_envs`, and `extract_idle_stats_from_incus_list` to extract CPU and network activity for all instances from a single `incus list --format=json` payload without per-instance queries.
- **Verification tests (`health/checks/mod.rs`, `health/idle.rs`, `process.rs`):** Added tests for fake-runner failure combinations (daemon unreachable, socket permission denied, missing KVM/GPU), cadence caching (`Poll` skipping static checks), multi-instance CPU/net extraction from one `incus list` payload, and `SystemRunner::socket_writable`.

### Core Backup: Manifest Verification, Safe Orphan Cleanup, `mod.rs` Split, Parallel Compression, Cached Scan & Scheduled Backups (`rust/crates/aibox-core/src/backup/`, `aibox-app`)

- **Modular split (`backup/mod.rs`, `export.rs`, `import.rs`, `archive_scan.rs`, `space.rs`):** Split `backup/mod.rs` into focused submodules for export/manifest/scheduled backups (`export.rs`), import/verification (`import.rs`), cached archive scanning (`archive_scan.rs`), and disk space checks (`space.rs`), preserving all `aibox_core::backup` exports.
- **Archive manifest & SHA-256 verification (`backup/export.rs`, `backup/import.rs`, `backup/scripts.rs`, `qt_backend_backup.rs`):** Added `BackupManifest`, streaming pure-Rust `sha256_file`, `write_backup_manifest`, and `verify_backup_archive` returning structured `BackupError` variants (`NotFound`, `ManifestCorrupt`, `SizeMismatch`, `ChecksumMismatch`, `ArchiveCorrupt`). Export scripts now write `<archive>.manifest.json` sidecars and `Backend::import_environment` verifies checksums and legacy archive headers before importing.
- **Safe orphan cleanup (`backup/orphans.rs`):** Added `OrphanCleanupMode` (default `DryRun`), `plan_orphan_cleanup` with an explicit `confirmation_list`, and `execute_orphan_cleanup` which re-verifies against live environments so active workspaces and snapshots are never deleted.
- **Parallel `zstd -T0` compression & cached archive scanning (`backup/export.rs`, `backup/scripts.rs`, `backup/archive_scan.rs`, `qt_backend_backup.rs`):** Added `CompressionCodec::detect()` (`zstd -T0` with `gzip` fallback) for exports and `.archive-index.json` metadata caching in `scan_backup_archives_with_stats` supporting both `.tar.gz` and `.tar.zst` archives.
- **Scheduled backups (`backup/export.rs`):** Added `ScheduledBackupPolicy`, `should_create_scheduled_backup`, `scheduled_backups_to_prune`, and `decide_scheduled_backup` for opt-in periodic exports integrated with `auto_snapshot_enabled`.
- **Verification tests (`backup/mod.rs`):** Added unit tests for NIST SHA-256 vectors, export-manifest-verify-import round-trips, corrupt/truncated/missing archive structured errors, dry-run and active-environment-protected orphan cleanup, `.archive-index.json` cache hits and `zstd` scripts, and scheduled backup decisions/pruning.

### Core Network: Incremental Egress Tailing, IPv6 Allowlist/Egress, ACL Diff & Safe IP Parsing (`rust/crates/aibox-core/src/network/`)

- **Safe IP parsing (`network/allowlist.rs`):** Removed `.unwrap()` calls on IP parsing and ensured invalid CIDRs, malformed hostnames, and garbage DNS responses are skipped with warnings without panicking.
- **Incremental egress parsing & aggregation (`network/egress.rs`):** Added `EgressEnvState` and `EgressLogCache` to track per-environment byte offsets (`Seek`), detect log rotation/truncation (file size shrinking resets offset), and aggregate `(DST, DPT, PROTO)` counts using a single-pass token parser instead of per-line regexes.
- **IPv6 support (`network/allowlist.rs`, `network/egress.rs`, `network/acl.rs`):** Added `is_private_or_reserved_ipv6`, `parse_ipv6_subnet`, `HostResolver::resolve_ips`, `resolve_allowlist_cidrs_with_ipv6`, IPv6 `SRC`/`DST` handling in kernel egress logs, and `/128` deduplication in `add_egress_destination_allowlist`.
- **Incremental ACL diff (`network/acl.rs`):** Added `diff_acl_cidrs`, `parse_acl_egress_destinations`, and `acl_diff_shell_snippet` to compute minimal rule additions/removals instead of recreating the entire Incus ACL.
- **Verification tests (`network/`):** Added tests for a 100k-line egress log fixture (second refresh without new data completing in `< 5 ms`), log append and rotation, IPv6 allowlist/egress parsing, ACL diffing, and invalid allowlist entry handling.

### Core Workspace: Symlink-Safe Restore, Streaming Diff, Diff Cache & `diff/` Split (`rust/crates/aibox-core/src/workspace/diff/`, `aibox-app`)

- **Modular split (`workspace/diff/mod.rs`, `rsync.rs`, `file.rs`, `restore.rs`):** Split `workspace/diff.rs` into focused submodules for rsync arg building/parsing/caching (`rsync.rs`), per-file diff preparation and binary/line checks (`file.rs`), and symlink-safe single-file restore (`restore.rs`), preserving all `aibox_core::workspace::diff` exports.
- **Symlink-safe single-file restore (`workspace/diff/restore.rs`):** Replaced path-based `create_dir_all` / `remove_file` / `copy` in `restore_single_file` with `openat` + `O_NOFOLLOW` directory traversal, `fstatat(AT_SYMLINK_NOFOLLOW)` + `readlinkat` root-escape checks, and `openat(O_EXCL | O_NOFOLLOW)` + `renameat` atomic replacement.
- **Streaming incremental diff & diff cache (`workspace/diff/rsync.rs`, `qt_backend.rs`, `qt_backend_workspace.rs`):** Added `StreamingRsyncParser` and `WorkspaceDiffCache` (keyed by `(env, snapshot, workspace root mtime, excludes)`). `Backend::load_workspace_diff` now streams `rsync` stdout line-by-line with batched UI updates while `diffLoading` is active, caches completed results, and invalidates on `restore_single_file`.
- **Verification tests (`workspace/diff/`):** Added tests for target/parent symlink escape rejection, concurrent symlink-swap race safety, incremental streaming parity, diff cache hit/invalidation, and a 10,000-file workspace diff benchmark completing in `< 3 s` with default excludes.

### Core Snapshot: Centralized Quoting, Async Size Cache, Smart Auto-Snapshot & Tiered Retention (`rust/crates/aibox-core/src/snapshot/`, `aibox-app`)

- **Centralized shell quoting (`snapshot/workspace.rs`, `snapshot/scripts.rs`, `golden/snapshot.jsonl`, `golden/backup.jsonl`):** Routed all error/warning `echo` messages in `workspace_delete_snapshot_snippet`, `workspace_restore_snippet`, and `convert_workspace_to_subvolume_script` through `util::shell::shell_quote` so `$` and `"` inside hostile names/paths are never expanded or broken. Updated reviewed golden fixtures and added hostile-name (` `, `'`, `$`, `\n`) unit and golden tests.
- **Async snapshot size calculation & cache (`snapshot/sizes.rs`, `qt_backend.rs`):** Extracted snapshot size parsing (`parse_snapshot_sizes_json`, `parse_du_bytes_output`, `parse_btrfs_qgroup_bytes`), added `compute_workspace_snapshot_sizes` (`btrfs qgroup show -r --raw` with `du -sb` fallback) and `SnapshotSizeCache`, and wired `Backend` to compute missing read-only snapshot sizes on a background worker thread and prune deleted entries.
- **Smart auto-snapshot skip (`snapshot/workspace.rs`, `snapshot/auto.rs`):** Added `workspace_unchanged_since_last_snapshot` (comparing Btrfs subvolume `Generation` when available and falling back to filesystem tree mtime) so `decide_auto_snapshot` skips creating redundant workspace auto-snapshots when nothing has changed since the last snapshot.
- **Tiered retention policy (`snapshot/auto.rs`):** Added `RetentionPolicy` and `auto_snapshots_to_prune_tiered` supporting recent, daily, and weekly retention buckets while preserving manual snapshots.
- **Verification tests (`snapshot/auto.rs`, `snapshot/scripts.rs`, `snapshot/sizes.rs`, `snapshot/workspace.rs`):** Added unit tests for `min_interval_seconds` with a fake clock, tiered retention pruning, smart auto-snapshot skip/trigger, `btrfs qgroup` parsing and cache pruning, non-Btrfs degradation messages, and hostile-name script syntax/execution checks.

### Core History: Atomic Writes, Monthly JSONL Storage, In-Memory Cache & Pruning (`rust/crates/aibox-core/src/history.rs`, `engine.rs`, `aibox-app`)

- **Atomic writes (`history.rs`):** Switched history log writes, monthly metadata updates, and the `history-seen` marker (`acknowledge_operation_history`) to `atomic_write` so no partial files or leftover temp files occur on crash.
- **Monthly append-only JSONL format (`history.rs`):** Persisted new operation history metadata in monthly `<YYYY-MM>.jsonl` files while keeping backwards-compatible loading and pruning for legacy per-operation `*.json` files. Added `prune_operation_history` supporting both count-based and age-based pruning.
- **In-memory history cache (`engine.rs`, `qt_backend*.rs`):** Added `HistoryCache` on `Engine` (`reload_history`, `set_history_cache`, `invalidate_history`, `acknowledge_history`, `clear_history`, `recent_failed_history_count`) so QML `recentFailedHistoryCount` bindings and `acknowledge_operation_history` read from memory instead of scanning disk on every evaluation.
- **Verification tests (`history.rs`, `engine.rs`):** Added unit tests for corrupted JSON/JSONL line skipping, count and age pruning, unread failure counting, `Engine::history_cache` tracking, and a 1000-entry list + count benchmark completing in `< 20 ms`.

### Core Session: Streaming Redaction, Atomic Write, Single-Pass ANSI & `sessions.idx` (`rust/crates/aibox-core/src/session.rs`)

- **Streaming atomic redaction (`util/paths.rs`, `secrets/redact.rs`, `session.rs`):** Added `atomic_write_with` in `util::paths` (shared with `atomic_write_with_mode`) and `StreamingRedactor::finish_with_status` in `secrets::redact`. `redact_session_log_file` now streams 64 KiB chunks (`BufReader`/`BufWriter`) directly into a `0600` sibling temp file and atomically commits only when secrets were redacted, keeping memory constant for large logs.
- **Single-pass streaming ANSI stripper (`session.rs`):** Replaced the 4-pass regex pipeline in `strip_ansi_sequences` with `StreamingAnsiStripper`, a single-pass byte state machine handling OSC (`\x07` / `\x1b\\`), CSI, 2-byte ESC, short ESC, `\r`, and `\x07` across arbitrary chunk boundaries. `read_recorded_session_log` now tail-seeks to the 400 KiB raw budget and streams 64 KiB chunks through `StreamingAnsiStripper`.
- **Indexed retention pruning (`session.rs`):** Added a lightweight `<sessions_dir>/sessions.idx` cache (`SessionIndex` keyed by `env_name` and directory nanosecond mtime) written via `atomic_write_with_mode(..., Some(0o600))` so `prune_recorded_sessions` skips `read_dir` and per-file `stat` syscalls on unchanged environment directories.
- **Verification tests (`session.rs`):** Added unit tests for ANSI sequences split across 1/3/5/7-byte chunk boundaries, 50 MiB session log streaming redaction + tail reading, and `sessions.idx` creation, reuse, and refresh.

### Core Secrets: `SecretsError`, Unified Atomic Write, Aho-Corasick Redaction & Security Tests (`rust/crates/aibox-core/src/secrets/`)

- **Typed error (`secrets/error.rs`):** Added `SecretsError` (`thiserror`) across `store.rs`, `state.rs`, and `inject.rs`, ensuring `Display` never exposes secret values (only secret names, paths, modes, or static messages), with `From<SecretsError> for String` for boundary callers.
- **Regex-free validation & unified atomic write (`secrets/store.rs`):** Replaced per-call `Regex::new` in `is_valid_secret_name` with direct ASCII byte validation (`^[A-Z_][A-Z0-9_]*$`), and replaced custom temp-file/rename logic in `save_secrets_store` with `util::paths::atomic_write_with_mode(..., Some(0o600))` while preserving `0700` directory permissions.
- **Non-polling inject wait & zeroize (`secrets/inject.rs`, `secrets/mod.rs`, `secrets/state.rs`):** Replaced the 15 ms `try_wait` polling loop with `wait_child_with_timeout` (`child.wait_with_output()` in a worker thread + `mpsc::recv_timeout` + `SIGKILL` on timeout). Added volatile `zeroize_bytes` / `zeroize_string` helpers and applied them to transient secret buffers, JSON payloads, env-file strings, and `SecretsState::drop`.
- **Single-pass Aho-Corasick & streaming redaction (`secrets/redact.rs`):** Implemented `SecretRedactor` (leftmost-longest O(n) multi-pattern Aho-Corasick matcher) and `StreamingRedactor` (buffering `max_secret_len - 1` trailing bytes across arbitrary chunk boundaries).
- **Security & canary tests (`secrets/mod.rs`):** Added tests for `0600`/`0700` creation under permissive `umask(0o000)`, chunk-boundary streaming redaction, non-leakage in history/session/error messages, child timeout killing, buffer zeroization, multi-pattern Aho-Corasick redaction, and an end-to-end canary secret state-directory leak check.

### Core i18n: Zero-Allocation Lookup, Placeholder Validation & Catalog Lint (`rust/crates/aibox-core/src/i18n.rs`, `src/i18n/da.json`)

- **Zero-allocation catalog lookup (`i18n.rs`, `qt_translator.rs`):** Changed `Catalog` and `Entry` storage from `String` to `Box<str>` (`HashMap<Box<str>, Entry>`) and `Catalog::lookup` to return `Option<&str>`, eliminating per-lookup `String` allocations on the core side.
- **Placeholder validation (`i18n.rs`):** Added `extract_placeholders`, `placeholders_match`, `find_placeholder_mismatches`, and `PlaceholderMismatch` to verify `%n` and positional (`%1`, `%2`, ...) placeholders match between source keys and translations while allowing argument reordering.
- **Catalog lint & Danish parity (`tests/i18n_catalog_lint.rs`, `src/i18n/da.json`):** Added `i18n_catalog_lint` to extract all `qsTr("...")` literals from `src/qml/**/*.qml`, fail on missing `da.json` translations, fail on orphan keys in `da.json`/`en.json`, and run `find_placeholder_mismatches` on both catalogs. Added the 21 missing Danish translations to `src/i18n/da.json`.
- **Documentation (`README.md`):** Documented the steps to add a new translation catalog (e.g. `id.json`) and register it in `src/resources.qrc`.

### Core Theme: `Copy` `Rgba` Representation, Palette Cache & Split `palette/` (`rust/crates/aibox-core/src/theme/`)

- **`Copy` color representation (`color.rs`, `palette/mod.rs`, `icon.rs`, `qt_theme.rs`):** Added `struct Rgba(u8, u8, u8, u8)` (`Copy`, `Serialize`, `Display`) and switched `Palette` fields from `String` to `Rgba`, removing 49 `.clone()` calls in `Palette::tokens()` and formatting to `#rrggbb`/`#aarrggbb` only when exported to QML, JSON, or dumps. `icon::render` now reads `Rgba::rgb()` directly without re-parsing hex.
- **Palette cache (`palette/cache.rs`):** Added bounded `PaletteCache` keyed by deterministic FNV-1a hashes of `(ThemeColors, PaletteOptions)` and `(toml_bytes, PaletteOptions)`, wired into `derive_palette_with_options` and `load_colors_and_palette` (shared with `qt_theme.rs`) so file-watcher reloads with unchanged contents skip both parsing and palette derivation.
- **Split `palette/` (`palette/contrast.rs`, `palette/derive.rs`, `palette/cache.rs`, `palette/mod.rs`):** Separated WCAG contrast thresholds, status derivation, and `validate_palette_contrast` into `palette/contrast.rs`, pure derivation into `palette/derive.rs`, and caching into `palette/cache.rs`.
- **Tests & verification:** Added `validate_palette_contrast` coverage across all 23 Omarchy fixtures in `Auto`, `High Contrast`, `Light`, and `Dark` modes, `PaletteCache` hit/miss tests, a `< 1 ms` palette build timing test, and a golden JSON snapshot test (`tests/theme_palette_golden.rs` + `tests/golden/theme_palettes.json`).

### Core Config: Typed `ConfigError`, Schema Versioning & Split Settings (`rust/crates/aibox-core/src/config/`)

- **Typed error (`config/error.rs`):** Added `ConfigError` (`thiserror`) with `Io(#[from] IoError)`, `Parse { path, source }`, and `Invalid { field, reason }` variants, replacing `Result<_, String>` across `config/model.rs` and `config/settings/`. Boundary callers in `aibox-app` (`qt_backend*.rs`) and `golden.rs` convert `ConfigError` to `String`/`QString`.
- **Schema versioning & migration (`config/model.rs`):** Added `CURRENT_SCHEMA_VERSION = 2`, `Config::schema_version`, and sequential `migrate_v1_to_v2` during `apply_object`. Added `load_checked` and `load_from_str_checked` for structured parse/IO error reporting while `load`, `load_from_str`, and `Engine::new` fall back to defaults on broken or truncated configs.
- **No-op write avoidance (`config/model.rs`):** `save` and `save_json_str` compare formatted JSON bytes against the existing file via `write_json_if_changed` and skip `atomic_write` when unchanged.
- **Split settings (`config/settings/`):** Split `settings.rs` into `settings/mod.rs`, `settings/locations.rs`, `settings/catalog.rs`, and `settings/safety.rs`, re-exporting all public items from `config::settings`.
- **Tests:** Added unit tests for `ConfigError` formatting, broken/truncated config fallback, v1-to-v2 schema migration, and skipping disk writes when config content is unchanged.

### Core Utilities: Typed File Errors, Durable Atomic Writes & Regex-Free Path Sanitizing (`rust/crates/aibox-core/src/util/`)

- **Shared error type (`util/error.rs`):** Added `IoError` (`thiserror`), which records the failed operation, path, and `io::Error` cause, so domain error types can wrap it via `#[from]`. A `From<IoError> for String` conversion keeps existing `Result<_, String>` callers working.
- **Durable atomic writes (`util/paths.rs`):** `atomic_write` now returns `IoError` and fsyncs the parent directory after the rename. The new `atomic_write_with_mode` applies a Unix permission mode (e.g. `0o600`) to the temp file before writing, so secret files can use it.
- **Regex-free sanitizing:** `cache_base_path` replaces characters outside `[A-Za-z0-9._-]` by iterating over chars, so it no longer compiles a regex on every call. The output is unchanged.
- **Tests:** Added a randomized `sh -c printf` round-trip test for `shell_quote`, tests that atomic writes replace the file, set the requested mode, and return an error in a read-only directory, a `cache_base_path` test, and doc-tests for `shell_quote`, `shell_array_words`, and `parse_size_bytes`.

### Create Dialog Top Input Headers & Settings Modal Rounded Left Corners (`CreateDialog.qml`, `SettingsPanel.qml`)

- **Stacked input headers (`src/qml/dialogs/CreateDialog.qml`):** Restored stacked section headings (`theme.textPrimary`, `Style.fontBody`, `Font.Medium`) above the `Project / Environment Name` and `Shared Folder Location (optional)` inputs (with the `Shared at: ...` hint right-aligned on the first header row) to match the other section titles in `CreateDialog`.
- **Settings modal left corners (`src/qml/panels/SettingsPanel.qml`):** Inset the `SettingsPanel` body by `Style.hairline` inside `ModalDialog` and gave the left sidebar `radius: Math.min(Style.radiusLg, theme.radius)` (with a straight inner right edge against the divider) so the top-left and bottom-left corners follow the Omarchy window radius and preserve the modal border.

### Hide ScrollBar Indicators Across All ScrollViews (`src/qml/`)

- **Scrollbars hidden (`EnvironmentInspector.qml`, `SettingsPanel.qml`, `SecretsDialog.qml`, `CreateDialog.qml`, `StaleReportDialog.qml`, `ChangeReviewDialog.qml`, `HistoryDialog.qml`, `ComponentGallery.qml`):** Set `ScrollBar.horizontal.policy: ScrollBar.AlwaysOff` and `ScrollBar.vertical.policy: ScrollBar.AlwaysOff` on all `ScrollView`s so wheel/touchpad/keyboard scrolling works without visible scrollbar indicators.

### Secrets Inline Save & History List Surface (`SecretsDialog.qml`, `HistoryDialog.qml`)

- **Secrets inline Save (`src/qml/dialogs/SecretsDialog.qml`):** Moved the `Save` primary button onto the same `RowLayout` to the right of the secret inputs and removed the separate footer row.
- **History list surface (`src/qml/dialogs/HistoryDialog.qml`):** Switched unselected task and session list items from `theme.surfaceCard` to `theme.surfaceInput` to match the environment sidebar.

### Network Card Telemetry Grid (`NetworkModeCard.qml`, `da.json`)

- **Network telemetry summary (`src/qml/panels/NetworkModeCard.qml`, `src/i18n/da.json`):** Added a 2-column monospace telemetry grid (`Receiving`, `Sending`, `Downloaded`, `Uploaded`, `IP Address`, `Interface`) on the right half of the `Network` card (50/50 split with a vertical hairline divider) using existing `backend.selectedEnvironment` metrics, and moved click-to-copy IP from the card header into the `IP Address` telemetry value.

### Inspector Two-Column Workspace & Root Files Row & Card Surface (`EnvironmentInspector.qml`, `EnvironmentList.qml`, `Card.qml`, `ResourceMeterCard.qml`)

- **Shared Workspace & Root Files layout (`src/qml/panels/EnvironmentInspector.qml`):** Placed the `Shared Workspace` and `Root Files` cards side by side in a 2-column `GridLayout` (`Layout.fillHeight: false`) with equal widths and matching compact heights (`Math.max(sharedWorkspaceCard.implicitHeight, rootFilesCard.implicitHeight)`).
- **OS Images row alignment (`src/qml/panels/OsCatalogPanel.qml`):** Aligned the OS `TagBadge` and right-aligned `Cached` / `Not Cached` size text in fixed columns matching `OsCatalogSection.qml`, and gave `Remove Cache` / `Download OS` a uniform `minWidth` (`Style.buttonMinWidth + Style.padModal + Style.gapMd`).
- **Sidebar & card surface (`src/qml/panels/EnvironmentList.qml`, `src/qml/panels/SettingsPanel.qml`, `src/qml/panels/OsCatalogPanel.qml`, `src/qml/panels/settings/OsCatalogSection.qml`, `src/qml/components/Card.qml`, `src/qml/components/ResourceMeterCard.qml`):** Unified the environment list and settings sidebars, all inspector cards (the 3 resource cards, `Shared Workspace`, `Root Files`, `Network`, and `Btrfs Snapshots`), and OS catalog cards on `theme.surfaceInput` (with `theme.surfaceCard` for nested non-downloaded OS icon tiles).

### Disabled Primary Button Contrast & Dialog Polish (`ActionButton.qml`, `CheckRow.qml`, `SecretsDialog.qml`, `MountsDialog.qml`)

- **Disabled button contrast (`src/qml/components/ActionButton.qml`):** Disabled buttons across all variants (including `primary` Save buttons) now render with `theme.surfaceInput`, `theme.borderSubtle` border, and `theme.textDisabled` label without double-dimming via `opacityDisabled`, keeping disabled primary labels legible on both light and dark themes.
- **CheckRow wrapping (`src/qml/components/CheckRow.qml`):** Enabled `Text.WordWrap` and dynamic `implicitHeight` so long checkbox labels (such as workspace path confirmations in `WipeDialog`) wrap cleanly instead of overflowing the row border.
- **Secrets & Mounts dialog layout (`src/qml/dialogs/SecretsDialog.qml`, `src/qml/dialogs/MountsDialog.qml`, `Main.qml`):** Tightened `SecretsDialog` `cardHeight` sizing, switched list row action buttons (`Copy`, `Delete`) to `compact: true`, and removed `Show`/`Hide` buttons and reveal state; moved `MountsDialog` `Read-Only (Safe)` / `Read-Write` chips into `DialogFooter.leftActions` so they align at the same `Style.controlHeight` on the same row as `Add Mount`.

### UI Standardization Phase 7 — QA & Lint (`qml_token_lint.rs`, `qml_smoke.rs`, `theme_matrix.rs`, `Style.qml`, `src/i18n/`)

- **UI standardisation complete; token lint enforced.**
- **Token & layout lint (`rust/crates/aibox-app/tests/qml_token_lint.rs`):** Upgraded from report mode to strict error enforcement across `src/qml/`, rejecting numeric metric literals (outside explicit allowlists for `Style.qml`, `SlidersIcon.qml`, `BrandMark.qml`, and `dev/ComponentGallery.qml`), deprecated tokens, uncapped `Style.radius*` bindings, numeric `cardWidth` expressions, `Cancel` buttons alongside an active `ModalHeader` Close button, and multiple `primary` buttons in a `DialogFooter`.
- **Cleanup (`Style.qml`, `ActionButton.qml`, `src/i18n/`):** Removed all deprecated numeric/alias tokens from `Style.qml`, removed the legacy `"theme"` variant alias from `ActionButton.qml`, wrapped remaining `Style.radius*` bindings in `Math.min(..., theme.radius)` (or `width / 2` for status dots), removed hardcoded `minWidth` literals from dialog buttons, and pruned unused translation keys from `src/i18n/en.json` and `src/i18n/da.json`.
- **Automated QA (`qml_smoke.rs`, `theme_matrix.rs`, `test_helpers.cpp`):** Extended `qml_smoke` to verify Close button click, Esc, and scrim click on every modal dialog as well as `Style.controlHeight` / `Style.controlHeightCompact` on all visible interactive controls; added a 23-theme × light/dark × high-contrast `ComponentGallery` zero-warning check in `theme_matrix.rs`.

### UI Standardization Phase 6 — Settings: standardized panel, sections, and tiered Esc (`SettingsPanel.qml`, `panels/settings/`, `Main.qml`, `HelpOverlay.qml`, `FlatInput.qml`, `src/i18n/`)
* **Settings Panel (`src/qml/panels/SettingsPanel.qml`)**: Switched to `ModalDialog` `size: "lg"` with `Style.modalGutter` height margin, replaced deprecated spacing/font/radius tokens and numeric literals with semantic `Style.qml` tokens, and standardized the left navigation sidebar (`surfaceSidebar`, `surfaceSelected` + `accent` indicator, `fontCaption` uppercase group headers).
* **Settings Subpages (`src/qml/panels/settings/`)**: Rebuilt all six sections (`LocationsSection`, `StoragePoolSection`, `OsCatalogSection`, `CreateOptionsSection`, `SafetySection`, `AppearanceSection`) on `Card`, `SectionHeader`, `FormRow`, `ToggleChip`, `SelectChip`, and `MeterBar`; added `mono` support to `FlatInput.qml`; standardized `OsCatalogSection` rows to `listRowHeight` with 34 px icon tiles and `compact` `Edit`/`Remove` buttons; aligned `CreateOptionsSection` quota rows via `FormRow`. Zero `qml_token_lint` findings across `SettingsPanel.qml` and `panels/settings/`.
* **Tiered `Esc` & Inline Cancel Removal (`OsCatalogSection.qml`, `StoragePoolSection.qml`, `Main.qml`, `HelpOverlay.qml`, `README.md`)**: Removed inline `Cancel` buttons from the OS catalog editor and storage pool resize confirmation; pressing `Esc` closes the active inline form first and closes the Settings modal on the second press. Documented `Esc` in `HelpOverlay.qml` and `README.md`, and added new UI strings to `src/i18n/en.json` and `src/i18n/da.json`.

### Inspector: standardized cards, toggles, and OS catalog rows (`MainContent.qml`, `EnvironmentInspector.qml`, `NetworkModeCard.qml`, `SnapshotsCard.qml`, `OsCatalogPanel.qml`, `ResourceMeterCard.qml`)
* **Environment Inspector (`src/qml/panels/EnvironmentInspector.qml`, `src/qml/components/ResourceMeterCard.qml`)**: Consolidated header actions (`Stop OS` / `Start OS`, `More Actions`, `Enter OS Terminal` / `New from Template`) into a single row to the right of the title, updated `ResourceMeterCard` active percentage labels to use `textMuted` (switching to `warningText`/`dangerText` only at thresholds), rebuilt **Shared Workspace** on `Card` + `KeyValue` (`Host ↔ Guest`), and rebuilt **Root Files** on `Card` with a `ToggleChip` (`Enabled`) instead of an accent button.
* **Network & Snapshots Cards (`src/qml/panels/NetworkModeCard.qml`, `src/qml/panels/SnapshotsCard.qml`, `src/i18n/`)**: Rebuilt both cards on `Card` with `SectionHeader`-aligned actions, standardized `SelectChip` (`Online` / `Allowlist` / `Offline`) and `ToggleChip` (`Record`, `Auto-snapshot`, `Workspace`, `Auto-stop critical`) controls to 34 px (`Style.controlHeight`), used `compact` action buttons in snapshot rows, centered the empty state in `fontSmall` `textMuted`, and removed legacy `*: ON`/`*: OFF` strings from `en.json` and `da.json`.
* **OS Catalog & Main Content (`src/qml/panels/OsCatalogPanel.qml`, `src/qml/panels/MainContent.qml`)**: Standardized `OsCatalogPanel` rows to `listRowHeight` with 34 px icon tiles, `fontBody` names, `fontCaption` mono image IDs, `TagBadge` metadata, and `compact` action buttons, and migrated `MainContent.qml` to semantic `Style.qml` tokens. Zero `qml_token_lint` findings across all Phase 4 files.

### App Shell: standardized header, sidebar, status banner, and first-run modal (`Main.qml`, `AppHeader.qml`, `EnvironmentList.qml`, `StatusBanner.qml`, `FirstRunDialog.qml`)
* **App Header (`src/qml/panels/AppHeader.qml`)**: Migrated to semantic `Style.qml` tokens (`padSection`, `padCard`, `gap`, `fontTitle`, `controlHeight`) with a 34×34 `BrandMark`, `SegmentedTabs`, and standardized right-aligned action buttons without hardcoded widths.
* **Environment Sidebar (`src/qml/panels/EnvironmentList.qml`)**: Adopted `SectionHeader` for the "Environments" title, `Card` for the bottom Storage Pool summary, `Style.gap` list spacing, and semantic tokens for the status dot (`gapMd`/`radiusMd`), typography, and padding.
* **Status Banner (`src/qml/panels/StatusBanner.qml`)**: Standardized to tone-driven `*Surface`/`*Border`/`*Text` colors (`info`, `success`, `warning`, `danger`), `padCard` padding, `radiusMd` corners, `compact` action buttons, and renamed the task cancellation button from `"Cancel"` to `"Cancel Task"` (with translations in `src/i18n/en.json` and `src/i18n/da.json`).
* **Canvas & First-Run Dialog (`src/qml/Main.qml`, `src/qml/panels/MainContent.qml`, `src/qml/panels/EnvironmentInspector.qml`, `src/qml/dialogs/FirstRunDialog.qml`, `src/qml/components/Style.qml`)**: Removed the outer card wrapper from `EnvironmentInspector` so content cards sit directly on `surfaceCanvas` with `padSection` margins/gaps, added default window metric tokens to `Style.qml`, and extracted the inline first-run storage modal from `Main.qml` into `src/qml/dialogs/FirstRunDialog.qml` (registered in `src/resources.qrc`). Zero `qml_token_lint` findings across all Phase 3 files.

### Components: unified control sizes and new layout primitives (`src/qml/components/`, `src/qml/dev/ComponentGallery.qml`)
* **Standardized Existing Components**: Migrated all reusable controls in `src/qml/components/` (`ActionButton`, `FlatInput`, `SegmentedTabs`, `SelectChip`, `SelectCard`, `TagBadge`, `CheckRow`, `ChipInput`, `MenuRow`, `MeterBar`, `ResourceMeterCard`, `ModalHeader`, `ModalDialog`, `BrandMark`, `ThemeDebugOverlay`) to semantic `Style.qml` tokens with zero deprecated tokens or numeric metric literals (aside from `SlidersIcon` geometry).
* **Unified `ActionButton` & `ModalDialog` APIs**: Removed duplicate boolean variant props (`primary`, `danger`, `success`, `accent`) in favor of `variant` (`default`, `primary`, `danger`, `accent`), added `compact` mode and `buttonMinWidth` default (square `34×34` for icon-only buttons), and added `size` (`"sm" | "md" | "lg"`) to `ModalDialog`. Updated existing boolean `ActionButton` callers across panels and dialogs to use `variant`.
* **New Layout & Control Primitives**: Added `Card.qml` (also used as the base for `ResourceMeterCard.qml`), `SectionHeader.qml`, `ToggleChip.qml` (with `ON`/`OFF` translations in `en.json` and `da.json`), `DialogFooter.qml`, `FormRow.qml`, and `KeyValue.qml`, registered in `src/resources.qrc` and showcased in `src/qml/dev/ComponentGallery.qml`.

### Design tokens: semantic scale introduced (`Style.qml`, `palette.rs`, `qml_token_lint.rs`, `ComponentGallery.qml`)
* **Semantic Design Tokens (`src/qml/components/Style.qml`)**: Introduced semantic typography (`fontCaption`, `fontSmall`, `fontBody`, `fontTitle`, `fontHeading`, `fontDisplay`), spacing (`gapXs`, `gapSm`, `gapMd`, `gap`, `padCard`, `padSection`, `padModal`), corner radius (`radiusSm`, `radiusMd`, `radiusLg`), control/button (`controlHeightCompact`, `buttonMinWidth`), and modal width (`modalWidthSm`, `modalWidthMd`, `modalWidthLg`) tokens. Existing numeric tokens retain their values and are marked `// deprecated, remove in phase 7` so visual appearance stays unchanged during incremental migration.
* **Muted Text Contrast Verification (`rust/crates/aibox-core/src/theme/palette.rs`)**: Added `text_muted_meets_contrast_against_card_and_sidebar_across_all_fixtures` verifying `textMuted` >= 4.5:1 against both `surfaceCard` and `surfaceSidebar` across all 23 Omarchy theme fixtures.
* **Report-Mode QML Token Lint (`rust/crates/aibox-app/tests/qml_token_lint.rs`)**: Added `qml_token_lint` integration test in report mode logging deprecated `Style.*` token usages and numeric metric literals per QML file without failing the build.
* **Component Gallery Token Scale (`src/qml/dev/ComponentGallery.qml`)**: Added a **Token Scale** page displaying the new typography, spacing, and radius tokens.

### Build Linker Selection Without Deprecated `ld.gold` Warning (`rust/crates/aibox-app/build.rs`, `pkgbuild/PKGBUILD`)
* Updated `aibox-app/build.rs` to prefer `lld` or `mold` when installed and fall back to standard GNU `ld` (`bfd`) instead of allowing `qt-build-utils` to inject `-fuse-ld=gold`, eliminating the deprecated gold linker compiler warning on systems without `lld`. Added `lld` to `makedepends` in `pkgbuild/PKGBUILD`.

### UI Standardization Phase 5 — Dialogs: single Close action, Cancel removed (`src/qml/dialogs/`, `rust/crates/aibox-app/cpp/shim/test_helpers.cpp`, `src/i18n/`)
* **Single Modal Pattern (`src/qml/dialogs/*.qml`)**: Standardized all 17 modal dialogs to use `ModalDialog.size` (`sm`, `md`, `lg`) instead of numeric `cardWidth` expressions, replaced all deprecated `Style.*` tokens and numeric metric literals with semantic `Style.*` tokens (zero `qml_token_lint` findings under `dialogs/`), and adopted `DialogFooter`, `FormRow`, `CheckRow`, `SelectChip`, and `ToggleChip`.
* **Cancel Removal**: Removed redundant `Cancel` buttons from `CloneDialog`, `WipeDialog`, `RestoreDialog`, `EditQuotasDialog`, and the inline confirmation bar in `StaleReportDialog` (whose `onClosed`/`onDismissed` handlers also reset `staleConfirmAction`), keeping `ModalHeader` Close, `Escape`, and scrim click as the unified close mechanism and preserving `Cancel Creation` in `CreateDialog` while a task is running.
* **Modal Dismiss Verification (`rust/crates/aibox-app/cpp/shim/test_helpers.cpp`, `src/i18n/{en,da}.json`)**: Extended `qml_smoke` to verify that both `Escape` and scrim clicks close every modal dialog with zero QML warnings, and added `Add Port`, `Add Mount`, and `Include Workspace` translations to `en.json` and `da.json`.

### Settings Sidebar UI Polish (`src/qml/panels/SettingsPanel.qml`, `src/i18n/`)
* Modernized the Settings modal sidebar with subtle category headers (`System`, `Environments`, `Interface`), hover feedback (`theme.surfaceRaised`), a left accent indicator pill on the active item (`theme.accent` + `theme.accentText`), `Up`/`Down` keyboard navigation, and a compact footer showing the active polarity and navigation hints.

### Adaptive Theme Polish — Surface Contrast for Default `ActionButton` and `ResourceMeterCard` (`src/qml/components/`)
* Updated default `ActionButton` (e.g. `More Actions`) and `ResourceMeterCard` (`Disk Usage`, `Memory Usage`, `CPU Usage`) resting fill from `theme.surfaceCard` to `theme.surfaceInput` so they visually separate from the surrounding `EnvironmentInspector` `theme.surfaceCard` surface in both light and dark modes.

### Adaptive Theme M9 — Appearance Preferences & Polish (`aibox-core`, `aibox-app`, `src/qml/`, `src/i18n/`)
* **Theme Mode Override & High Contrast (`theme/palette.rs`, `config/{model,settings}.rs`)**: Added `ModeOverride` (`auto`, `light`, `dark`) and `PaletteOptions { mode_override, high_contrast }` with `derive_palette_with_options` / `load_palette_with_options`. When forced opposite to the active Omarchy theme polarity, surfaces are derived from the opposite pole while keeping accent/status hues contrast-guarded. High-contrast mode raises text thresholds to 7:1 (WCAG AAA) and border thresholds to 3:1.
* **Chart Hue Tokens (`theme/palette.rs`, `qt_theme.rs`)**: Exposed `chart1`..`chart4` (`accent`, `orange`, `magenta`, `cyan`) on `Palette` and `Theme` QObject, contrast-guarded at >= 3:1 against `surfaceCard`.
* **Appearance Settings (`qt_backend*.rs`, `SettingsPanel.qml`, `AppearanceSection.qml`)**: Added `themeModeOverride`, `highContrast`, and `reduceMotion` config fields, `Backend::saveAppearanceSettings`, `Theme::setPreferences`, and the new **Appearance** section in Settings with `en.json` and `da.json` translations.
* **Smooth Theme Transitions & Debug Overlay (`Main.qml`, `EnvironmentList.qml`, `EnvironmentInspector.qml`, `ThemeDebugOverlay.qml`, `HelpOverlay.qml`)**: Added 150 ms `ColorAnimation` transitions on the three primary surfaces (window canvas, sidebar, inspector card) gated by `!theme.reduceMotion`, plus a `Ctrl+Shift+T` theme token debug overlay showing the matching `theme.<token>` name and hex value under the cursor.

### Adaptive Theme M8 — QA: Color Lint, Contrast Checks, & Screenshot Matrix (`aibox-core`, `aibox-app`, `cpp/shim/test_helpers.{h,cpp}`)
* **Actionable Contrast Diagnostics (`rust/crates/aibox-core/src/theme/palette.rs`)**: Enhanced `all_23_omarchy_fixtures_satisfy_contrast_contracts` with `assert_contrast` so any failing contrast pair reports the theme fixture name, token pair, actual WCAG ratio, minimum threshold, and hex colors.
* **Strict QML Color Lint (`rust/crates/aibox-app/tests/qml_color_lint.rs`)**: Added an automated integration test scanning all `src/qml/**/*.qml` files in strict mode and failing on hardcoded hex literals (`#rgb`..`#rrggbbaa`), CSS named color literals (allowing `"transparent"`), QML color derivations (`Qt.rgba(`, `Qt.lighter(`, `Qt.darker(`), deprecated `theme.*` raw tokens, and legacy `Style.*` color aliases.
* **Dark-to-Light Live Switch Test (`rust/crates/aibox-app/tests/backend_qobject.rs`)**: Added `test_theme_qobject_live_switch_dark_to_light_emits_changed_once` verifying that overwriting a dark `colors.toml` (`tokyo-night`) with a light fixture (`catppuccin-latte`) emits `Theme::changed` exactly once, flips `isDark` to `false` (`mode == "light"`), and updates semantic surface/text/accent/border tokens.
* **Offscreen Screenshot Matrix (`rust/crates/aibox-app/tests/theme_matrix.rs`, `cpp/shim/test_helpers.{h,cpp}`)**: Added `aibox_test_render_theme_matrix` and an opt-in `#[ignore]` test (`cargo test --test theme_matrix -- --ignored`) that renders `main.png`, `settings.png`, `create.png`, `wipe.png`, `gallery.png`, and `icon.svg` across 7 reference themes (`tokyo-night`, `catppuccin-latte`, `flexoki-light`, `white`, `rose-pine`, `vantablack`, `gruvbox`) into `rust/target/theme-matrix/` with an `index.html` review grid.

### Adaptive Theme M7 — Adaptive Desktop Icon & BrandMark (`pkgbuild/aibox.svg.tpl`, `rust/crates/aibox-core/src/theme/icon.rs`, `rust/crates/aibox-core/src/cli/`, `rust/crates/aibox-app/`, `bin/install`, `bin/uninstall`)
* **SVG Template & Renderer (`pkgbuild/aibox.svg.tpl`, `aibox-core::theme::icon`)**: Added an embedded SVG template (`aibox.svg.tpl`, keeping `pkgbuild/aibox.svg` as the static fallback) and `icon::render(&Palette)` to derive contrast-guarded dark/light backgrounds, shadows, borders, accent-tinted container frame/chevron gradients, and terminal cursor colors while preserving monochrome themes.
* **Atomic Icon Writer & CLI (`aibox theme render-icon [--output PATH] [--theme-dir DIR]`)**: Added `icon::write_icon` with atomic write, identical-content skip to avoid launcher/watcher churn, and `hicolor` icon cache invalidation (`touch` + `gtk-update-icon-cache`), exposed headlessly via `aibox theme render-icon`.
* **Live Window Icon Retinting (`qt_theme.rs`, `qml_helpers.{h,cpp}`)**: Added `aibox_set_window_icon` C++ shim and hooked `Theme::reload()` (in GUI sessions) to re-render the user icon and call `QGuiApplication::setWindowIcon()` on theme changes.
* **Omarchy Theme Hook (`bin/install`, `bin/uninstall`)**: Updated `bin/install` to render the initial icon and install `~/.config/omarchy/hooks/theme-set.d/50-aibox-icon` so launcher icons update on `omarchy-theme-set` even when AIBox is closed; `bin/uninstall` removes the hook cleanly.

### Adaptive Theme M6 — Dialogs, Settings, & Legacy Token Removal (`src/qml/dialogs/`, `src/qml/panels/SettingsPanel.qml`, `src/qml/panels/settings/`, `src/qml/components/Style.qml`, `rust/crates/aibox-app/src/qt_theme.rs`)
* **Settings Migration (`SettingsPanel.qml`, `settings/{Locations,StoragePool,OsCatalog,CreateOptions,Safety}Section.qml`)**: Migrated the Settings sidebar, notice banner, and all five settings sections onto semantic `theme.*` tokens (`surfaceSidebar`, `surfaceInput`, `surfaceCard`, `surfaceSelected`, `surfaceTrack`, `borderSubtle`, `accentSurface`, `accentBorder`, `accentText`, `danger*`, `success*`, `warning*`, `textPrimary`, `textSecondary`, `textMuted`).
* **Dialogs Migration (`dialogs/*.qml`)**: Migrated all modal dialogs (`CreateDialog`, `ChangeReviewDialog`, `EditQuotasDialog`, `CloneDialog`, `MountsDialog`, `PortsDialog`, `EgressDialog`, `HistoryDialog`, `StaleReportDialog`, `BackupsDialog`, `RestoreDialog`, `SecretsDialog`, `HelpOverlay`, `WipeDialog`) to semantic `theme.*` tokens, replacing the remaining `"black"` literal in `WipeDialog` with `theme.onDanger` and preserving non-color status symbols (`+`, `-`, `~`, `✓`) for monochrome themes.
* **Legacy Cleanup (`Style.qml`, `qt_theme.rs`)**: Removed all temporary `Style.*` color aliases from `Style.qml` (leaving only non-color metrics) and removed the deprecated raw color properties (`accentForeground`, `background`, `darkBackground`, `lighterBackground`, `foreground`, `muted`, `green`, `red`, `yellow`) from `Theme` in `qt_theme.rs`.

### Adaptive Theme M5 — Main Panels & Layout (`src/qml/Main.qml`, `src/qml/panels/`)
* **Semantic Token Migration (`Main.qml`, `AppHeader`, `StatusBanner`, `MainContent`, `EnvironmentList`, `EnvironmentInspector`, `NetworkModeCard`, `SnapshotsCard`, `OsCatalogPanel`)**: Migrated the window shell, first-run storage modal, and all main layout panels off legacy `Style.*` color aliases and raw `theme.{foreground,muted,red,green,yellow,darkBackground}` tokens onto contrast-guarded semantic `theme.*` tokens (`surfaceCanvas`, `surfaceSidebar`, `surfaceCard`, `surfaceInput`, `surfaceRaised`, `surfaceSelected`, `surfaceTrack`, `borderSubtle`, `borderStrong`, `textPrimary`, `textSecondary`, `textMuted`, `accentText`, `accentBorder`, `danger*`, `success*`, `warning*`, `scrimStrong`).
* **Elevation & Hierarchy**: Applied `surfaceSidebar` to `EnvironmentList` with hover (`surfaceRaised`/`borderStrong`) and selection (`surfaceSelected`/`accentBorder`) states, `surfaceCanvas` to `AppHeader`, `warning*` semantic tokens to the Offline network mode indicator in `NetworkModeCard`, and `textSecondary`/`textPrimary` hierarchy for headings and primary values (reserving `textMuted` for metadata/hints).

### Adaptive Theme M4 — Reusable Components (`src/qml/components/`, `src/qml/dev/ComponentGallery.qml`)
* **Semantic Token Migration (`src/qml/components/*.qml`)**: Migrated all 15 reusable components (`ActionButton`, `TagBadge`, `ResourceMeterCard`, `ChipInput`, `FlatInput`, `SelectChip`, `SelectCard`, `SegmentedTabs`, `MenuRow`, `CheckRow`, `ModalDialog`, `ModalHeader`, `MeterBar`, `BrandMark`, `SlidersIcon`) off legacy `Style.*` color aliases, raw `theme.{foreground,muted,red,green,yellow,accentForeground,lighterBackground}`, and `Qt.rgba` tinting onto contrast-guarded semantic `theme.*` tokens (`surface*`, `border*`, `text*`, `accent*`, `danger*`, `success*`, `warning*`, `selection*`, `scrim`).
* **Consistent Interaction States**: Replaced hover opacity dimming (`Style.opacityHover`) with `surfaceRaised` / `borderStrong` hover transitions, added keyboard focus borders (`borderFocus`) on `ActionButton`, `FlatInput`, and `ChipInput`, and preserved `Style.opacityDisabled` + `textDisabled` for disabled controls.
* **Component Gallery (`src/qml/dev/ComponentGallery.qml`)**: Added a dev-only gallery loaded via `AIBOX_GALLERY=1` (`rust/crates/aibox-app/cpp/main.cpp`, `src/resources.qrc`) showcasing every reusable component across tones and states.

### Adaptive Theme M3 — `Style.qml` Token Aliases (`src/qml/components/Style.qml`)
* **Semantic Token Aliasing (`src/qml/components/Style.qml`)**: Replaced all 20 hardcoded hex color literals (`surfaceCard`, `surfaceInput`, `surfaceSelected`, `surfaceSidebar`, `surfaceTrack`, `borderSubtle`, `scrim`, `scrimStrong`, `dangerSurface*`, `dangerTint*`, `successSurface*`, `successBorder`, `warning`, `warningSurface*`) with live bindings to the corresponding `theme.*` semantic properties (`theme.surface*`, `theme.borderSubtle`, `theme.scrim*`, `theme.dangerSurface`, `theme.successSurface`, `theme.successBorder`, `theme.warning`, `theme.warningSurface`) so existing `Style.*` call sites adapt immediately to light and dark Omarchy themes ahead of the M4–M6 direct-token migration.

### Adaptive Theme M2 — Qt Theme Bridge & Material Controls (`aibox-app`, `Main.qml`)
* **Semantic `Theme` QObject Properties (`rust/crates/aibox-app/src/qt_theme.rs`)**: Exposed `isDark`, `mode`, and all contrast-guarded semantic `Palette` tokens (`surface*`, `border*`, `text*`, `accent*`/`onAccent`, `danger*`/`onDanger`, `success*`/`onSuccess`, `warning*`/`onWarning`, `info*`/`onInfo`, `scrim`, `scrimStrong`, `selection`, `selectionText`) on `Theme` with `NOTIFY = changed`, while keeping legacy raw color properties marked deprecated through M6.
* **Single-Signal Reload & `theme.name` Watch (`qt_theme.rs`)**: Updated `Theme::reload()` to derive both `ThemeColors` and `Palette`, compare for changes, and emit a single `changed` signal per theme switch. Added `theme.name` and `colors.toml` to `rearm_theme_watches`.
* **Adaptive Material Controls (`src/qml/Main.qml`)**: Bound `ApplicationWindow` `color` to `theme.surfaceCanvas`, `Material.theme` to `theme.isDark ? Material.Dark : Material.Light`, `Material.background` to `theme.surfaceCanvas`, `Material.foreground` to `theme.textPrimary`, and `Material.primary`/`Material.accent` to `theme.accent`.
* **QObject & QML Smoke Tests (`rust/crates/aibox-app/tests/`, `cpp/shim/test_helpers.{h,cpp}`)**: Added `theme_qobject_loads_light_fixture_and_emits_changed_once` in `backend_qobject.rs` and updated `qml_smoke.rs` to verify both dark (`tokyo-night`) and light (`catppuccin-latte`) fixtures with zero QML warnings.

### Adaptive Theme M1 — Core Palette & Color Math (`aibox-core`)
* **Theme Module Split (`rust/crates/aibox-core/src/theme/`)**: Replaced `theme.rs` with `theme/{mod.rs, color.rs, parse.rs, palette.rs}` while preserving all existing `ThemeColors` and `parse_colors` behavior.
* **Color Math & Contrast Guard (`theme/color.rs`)**: Added `Rgb`, `Oklab`, WCAG 2.x `relative_luminance` and `contrast_ratio`, perceptual `to_oklab` / `from_oklab`, `mix`, `oklab_delta_e`, `is_near_gray`, and binary-search `ensure_contrast`.
* **Extended Omarchy Parsing (`theme/parse.rs`)**: Added `read_string_key` for `mode = "light"|"dark"` (with luminance fallback), light-mode defaults (`ThemeColors::default_light`), and parsing for `darker_background`, `light_foreground`, `bright_foreground`, `dark_foreground`, `selection`, `muted`, `orange`, `cyan`, `blue`, and `magenta`.
* **Semantic Palette Derivation (`theme/palette.rs`)**: Added `MixRatios`, `Palette`, `derive_palette`, `load_palette`, `Palette::tokens`, and `Palette::format_dump` for surfaces, borders, text, accent/status families (`accent`, `danger`, `success`, `warning`, `info`), and overlays/selection.
* **CLI Debug Command (`rust/crates/aibox-core/src/cli/`)**: Added `aibox theme dump [path] [--json]` to print derived tokens and WCAG contrast ratios.
* **Fixtures & Tests (`rust/crates/aibox-core/tests/fixtures/themes/`)**: Copied all 23 Omarchy `colors.toml` themes (MIT) and added unit, contrast-contract property, and Tokyo Night OKLab parity tests.

### Rust Migration P19 — Cleanup, Documentation, and Release (`0.3.0`)
* **Architecture Decision**: Core rewritten in Rust (`aibox-core`); QML unchanged (`src/qml/`); `cxx-qt` binding (`aibox-app`) with tiny C++ shims (`rust/crates/aibox-app/cpp/shim/`).
* **Dead Code & FFI Removal (`rust/crates/aibox-ffi`, `src/cpp/`)**: Removed `rust/crates/aibox-ffi`, `src/cpp/rust_bridge.h`, and leftover C++ files (`cli.{h,cpp}`, `theme.{h,cpp}`, `translator.{h,cpp}`). Moved `main.cpp` and `shim/` into `rust/crates/aibox-app/cpp/`, passing `version` and `project_dir` directly from `aibox_app::run_main()` to `aibox_gui_main()`.
* **Version Bump & Docs (`rust/Cargo.toml`, `pkgbuild/PKGBUILD`, `AGENTS.md`, `README.md`, `CATALOG.md`)**: Bumped workspace and `PKGBUILD` version to `0.3.0`. Rewrote `AGENTS.md` for the Rust + `cxx-qt` + Cargo workflow, updated `README.md` build requirements and source layout, and updated `CATALOG.md` file inventory.
* **Verification**: `./bin/install`, `./bin/test`, CLI checks, offscreen GUI grabs, and `git grep` for legacy `qmake`/`.pro`/`src/cpp` references all pass.

### Rust Migration P18 — Rust Test Suite & QML Smoke Test
* **QObject & QML Smoke Integration Tests (`rust/crates/aibox-app/Cargo.toml`, `src/lib.rs`, `src/main.rs`, `src/cpp/shim/test_helpers.{h,cpp}`, `tests/backend_qobject.rs`, `tests/qml_smoke.rs`)**: Exposed `aibox-app` as a library crate (`ensure_cxx_qt_linked`) alongside the `aibox` binary. Ported the remaining 3 `Backend` QObject tests (`primary_action_counts`, `enable_file_access_requires_known_running_environment`, `enter_environment_returns_without_blocking`) to `tests/backend_qobject.rs` and added `tests/qml_smoke.rs` (`qml_smoke_all_dialogs_and_settings_zero_warnings`) to load `qrc:/Main.qml` offscreen in demo mode, open all 5 settings sections and all 17 modal dialogs, and fail on any Qt/QML warning.
* **Legacy Test Harness Removal & Fixture Relocation (`bin/test`, `rust/crates/aibox-core/tests/golden/`, `tests/`, `bin/golden-capture`)**: Moved `tests/golden/*.jsonl` to `rust/crates/aibox-core/tests/golden/` (updating `golden.rs`), removed `tests/aibox_tests.cpp`, `tests/aibox_tests.pro`, `tests/golden_capture/`, and `bin/golden-capture`, and switched `bin/test` to `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --workspace --release --locked` with `QT_QPA_PLATFORM=offscreen`.
* **Verification**: `./bin/install`, `./bin/test` (109 `aibox-core` unit + 1 golden replay + 1 `aibox-app` unit + 3 `backend_qobject` + 1 `qml_smoke` = 115 Rust tests), `aibox --help`, `aibox list`, and offscreen GUI grab (`/tmp/p18-demo.png`) all pass with zero warnings.

### Rust Migration P17c — Task Runner, Async Enter Pipeline, Watchdog/Idle Timers, and C++ `Backend` Removal
* **Task Runner & Enter Flow (`rust/crates/aibox-app/src/qt_backend_task.rs`, `qt_backend.rs`, `aibox-core::util::time::now_epoch_millis`, `src/cpp/shim/qml_helpers.{h,cpp}`)**: Implemented `runShellTask`, `attachExistingTask`, `checkBackgroundTask` (250 ms worker-thread tailing of `task.log` via `CxxQtThread`), `cancelTask`, the non-blocking `enterEnvironment` pipeline (allowlist DNS resolution via `SystemResolver`, prepare script, `incus file push` secret injection, and terminal launch), `evaluateAllWatchdogs`, async `pgrep`-backed `idleAutoStops`, and `notify-send` desktop notifications gated on `aibox_is_gui_session()`. Removed `#![allow(dead_code)]` from `qt_backend.rs`.
* **C++ `Backend` & Unused FFI Removal (`src/cpp/backend*`, `rust/crates/aibox-ffi`)**: Deleted `src/cpp/backend.h`, `src/cpp/backend_helpers.h`, all `src/cpp/backend*.cpp` files, unused callback bridge headers (`command_runner.h`, `host_resolver.h`, `port_predicate.h`), and the 17 unused `aibox-ffi` bridges (retaining only `cli.rs` and `meta.rs` for `main.cpp` until P19). Gated the legacy C++ Qt test harness out of `bin/test` until P18 replaces it.
* **Verification**: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `./bin/install`, `./bin/test` (109 `aibox-core` + 1 `aibox-app` + 1 golden replay), CLI checks (`aibox --help`, `aibox list`), and offscreen QML grabs (`/tmp/p17c-*.png` for main window, create dialog, settings, OS editor) all pass with zero QML warnings.

### Rust Migration P17b — `Backend` QObject Invokables & Clipboard Shim (Branch `rust-qobject`)
* **Module Invokables (`rust/crates/aibox-app/src/qt_backend_{config,secrets,snapshot,workspace,network,backup,health,provision,sessions}.rs`)**: Ported all 92 non-runner `Q_INVOKABLE` methods on `Backend` to `aibox-core` delegates (including `copyText`, `restoreSnapshot`, `addExtraMount`, `setNetworkMode`, `importEnvironment`, `deleteBackup`, `exportAndWipeEnvironment`, `setEnvironmentIdleStop`, `createEnvironment`, and 2-arg/9-arg `cloneEnvironment` overloads), leaving only `runShellTask`/`cancelTask`/`enterEnvironment` and timers/notifications for P17c.
* **Clipboard & Process Helpers (`src/cpp/shim/clipboard_shim.{h,cpp}`, `qt_backend.rs`)**: Added `aibox_clipboard_set_text` and `aibox_clipboard_image_png` for clipboard text and `pasteImageToWorkspace`, plus `spawn_detached` (`setsid` via `libc`) and `launch_command_in_terminal`.
* **Verification**: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `./bin/build`, `./bin/test` (109 Rust + 1 golden + 74/74 Qt), and offscreen demo QML grab (`/tmp/p17b-demo.png`) all pass with zero QML warnings.

### Rust Migration P17a — `Backend` QObject State, Properties, and Async Refresh (Branch `rust-qobject`)
* **Variant Converter (`rust/crates/aibox-app/src/variant.rs`)**: Added `serde_json::Value` to `QVariant` / `QList<QVariant>` / `QMap<QString, QVariant>` / `QStringList` converters preserving `i32` and `i64` integers directly without Stage 1 JSON round-tripping.
* **Rust `Backend` QObject (`rust/crates/aibox-app/src/qt_backend.rs`, `build.rs`, `main.rs`, `src/cpp/main.cpp`)**: Implemented the `#[cxx_qt::bridge]` `Backend` QObject wrapping `aibox_core::engine::Engine` and GUI-only state, exposing all 68 `Q_PROPERTY` declarations and 31 signals, `configure` (`ProjectDir`/`WorkspaceDir` + `AIBOX_SELECT_INDEX` + `AIBOX_DEMO_MODE`), `setSelectedIndex`, non-blocking worker-thread `refresh` + 4s polling / 250ms task-watch loop via `CxxQtThread`, and P17b/P17c invokable stubs. Removed `backend*.cpp` from `aibox-app/build.rs` while keeping the C++ facade in `tests/aibox_tests.pro` until P18.
* **Verification**: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `./bin/build`, `./bin/test` (111 Rust + 74/74 Qt), and offscreen QML grabs (`AIBOX_DEMO_MODE=1` + live mode) all pass with zero QML warnings.

### Rust Migration P16 — `Theme` and `TranslatorState` QObjects in Rust
* **Rust `cxx-qt` QObjects (`rust/crates/aibox-app/src/qt_theme.rs`, `qt_translator.rs`)**: Replaced the C++ `Theme` and `Translator` in the `aibox` binary with `#[cxx_qt::bridge]` QObjects (`Theme` with all 11 QML properties, `changed` signal, `configure` invokable, `notify`-based 80ms debounced filesystem watching, and background `hyprctl` rounding polling; `TranslatorState` with `language` property, `changed` signal, `configure` invokable, and `notify`-based language file watching).
* **Tiny C++ Shims (`src/cpp/shim/translator_shim.{h,cpp}`, `qml_helpers.{h,cpp}`, `src/cpp/main.cpp`)**: Added `TranslatorShim` (`QTranslator` subclass forwarding `isEmpty()` and `translate()` to Rust `TranslatorState`) and `aibox_set_context_property` / `aibox_apply_locale` / `aibox_read_qt_resource` helpers; updated `main.cpp` and `aibox-app/build.rs` while keeping `src/cpp/theme.{h,cpp}` and `translator.{h,cpp}` only in `tests/aibox_tests.pro` until P18.
* **Verification**: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `./bin/golden-capture --check`, `./bin/install`, `./bin/test` (109 Rust + 74/74 Qt), CLI smoke checks, and offscreen QML checks (`QT_LOGGING_RULES="qt.qml*=true"`) with custom `AIBOX_THEME_DIR` all pass with zero QML warnings.

### Rust Migration P15 — Build Flip to Cargo & `cxx-qt-build`
* **Binary Crate (`rust/crates/aibox-app`)**: Added the `aibox` binary crate driven by `cxx-qt-build` (`0.10.0`), compiling and moc'ing the C++ `QObject` facade (`backend.h`, `theme.h`, `translator.h`, and `src/cpp/*.cpp`), linking Qt6 modules (`Core`, `Gui`, `Qml`, `Quick`, `QuickControls2`, `DBus`, `Network`), and embedding `src/resources.qrc`.
* **Rust Entry Point (`rust/crates/aibox-app/src/main.rs`, `src/cpp/main.cpp`)**: Dispatches `--redact-session` (`aibox_core::session::redact_session_main`) and CLI invocations (`aibox_core::cli::run`) directly in Rust, delegating GUI launches to `extern "C" int aibox_gui_main(int, char**)`.
* **Build & Packaging (`bin/build`, `bin/install`, `pkgbuild/PKGBUILD`, `aibox.pro`, `AGENTS.md`)**: Switched `bin/build`, `bin/install`, and `pkgbuild/PKGBUILD` to build and install `rust/target/release/aibox`, removed `aibox.pro` (keeping `tests/aibox_tests.pro` for the Qt test suite until P18), and updated `AGENTS.md` to reference `rust/crates/aibox-app/build.rs`.

### Rust Migration P14 — Headless CLI in Rust
* **Pure Rust Core (`aibox-core::cli`)**: Ported the hand-written CLI argument parser (`parse.rs`: `parse_command_name`, `parse_args`, `make_usage_error`, `argv_without_program`, `is_cli_invocation`), verbatim usage/help text (`help.rs`: `help_text`), and all subcommand executors (`commands.rs`: `run_list`, `run_check`, `run_enter`, `run_exec`, `run_start`, `run_stop`, `run_snapshot`, `run_snapshots`, `run_restore`, `run_diff`, `require_environment`, `run_pre_steps_for_exec`, `run_script_with_task_lock`) behind a testable `CliIo` trait (`StdCliIo` with `CommandExt::exec` for `enter` and inherited-stdio `Command` for `exec` / `script`) and `QtPrettyFormatter` (`to_json_qt_indented`). Also updated `Engine::new` to initialize `SecretsState` via `set_secrets_store_path("", false)` and `default_secrets_store_path()` to honor `AIBOX_SECRETS_PATH`.
* **FFI & Delegation (`aibox-ffi::cli`)**: Bridged `cli_is_invocation`, `cli_parse_args`, `cli_help_text`, `cli_execute`, and `cli_run` with `CliParsedArgsFfi`; delegated `src/cpp/cli.cpp` (preserving `cli.h` signatures) and updated `src/cpp/main.cpp` to invoke `aibox::ffi::cli_run` directly without constructing a `QCoreApplication`.
* **Verification**: Added 4 Rust CLI unit tests and 72 `"cli"` golden cases (`tests/golden/cli.jsonl`); `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (109 unit tests + golden replay), `./bin/golden-capture --check`, `./bin/install`, `./bin/test` (74/74), `aibox help`/`list`/`check`, and offscreen demo grab all pass.

### Rust Migration P13 — Task Runtime and Headless Engine
* **Pure Rust Core (`aibox-core::task`, `aibox-core::engine`)**: Ported task state file helpers and `task.pid`/`task.meta`/`task.log`/`task.sh` format specification (`task/files.rs`: `read_task_pid`, `write_task_pid`, `read_task_meta`, `write_task_meta`, `clear_task_files`, `admin_fix_command`), task lock management (`task/lock.rs`: `is_pid_alive`, `is_task_lock_active`, `acquire_cli_task_lock`, `release_cli_task_lock`), PTY output progress/stage/exit parsing and attach/check/cancel decisions (`task/progress.rs`: `parse_process_output_chunk`, `feed_process_output_streaming`, `evaluate_attach_existing_task`, `evaluate_check_background_task`, `cancel_running_task`), detached shell task wrapper/launcher (`task/runner.rs`: `prepare_shell_task`), and the synchronous headless `Engine` (`engine.rs`: `Engine::new`, `refresh`, `refresh_sync`, `run_script_blocking`, `selected_environment`).
* **FFI & Delegation (`aibox-ffi::task`)**: Bridged task lock, output parsing, attach/check/cancel decisions, shell task preparation, and `engine_refresh_sync` via `cxx`; delegated `readTaskPid`, `isTaskLockActive`, `acquireCliTaskLock`, `releaseCliTaskLock`, `refreshSync`, `clearTaskFiles`, `handleProcessOutput`, `attachExistingTask`, `checkBackgroundTask`, `cancelTask`, `runShellTask`, and `adminFixCommand` in `src/cpp/backend.cpp` while keeping all `Backend` signatures and Qt timer/process wiring unchanged.
* **Verification**: Added 7 Rust unit tests (including byte-by-byte streaming, attach completion restoration, lock lifecycle, and `Engine` refresh/blocking run) and 12 `"task"` golden cases (`tests/golden/task.jsonl`); `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (105 unit tests + golden replay), `./bin/golden-capture --check`, `./bin/install`, `./bin/test` (74/74), offscreen demo grab, and `aibox list` all pass.

### Rust Migration P12 — Incus List Parsing, OS Catalog, and Demo Data
* **Pure Rust Core (`aibox-core::incus`)**: Ported Incus JSON list parsing, CPU/network counter delta tracking (`CounterState`), `/proc/stat` host core weight distribution, `parse_cpu_count`, `format_percent`, `build_cpu_core_percents`, `environment_by_name`, and `templates` (`list.rs`), OS catalog cache detection (`catalog.rs`: `catalog_for_entries`, `build_os_catalog`), and demo mode state generation (`demo.rs`: `build_demo_state`, `build_demo_state_now`).
* **FFI & Delegation (`aibox-ffi::incus`)**: Bridged `CounterStateHandle`, `parse_incus_list_with_state`, `parse_incus_list_stateless`, `catalog_for_entries_json`, `build_os_catalog_json`, and `build_demo_state_ffi` via `cxx`; delegated `Backend::parseIncusListJson` (`src/cpp/backend_env.cpp`), `Backend::refresh` counter state (`src/cpp/backend.{h,cpp}`), `Backend::catalogForEntries` / `Backend::buildOsCatalog` (`src/cpp/backend.cpp`), and `Backend::loadDemoData` (`src/cpp/backend_demo.cpp`).
* **Verification**: Added 9 Rust unit tests (including a QML key inventory assertion) and 5 `"incus"` golden cases (`tests/golden/incus.jsonl`); `cargo test` (98 unit tests + golden replay), `./bin/golden-capture --check`, `./bin/install`, `./bin/test` (74/74), offscreen demo grab, and `aibox list` all pass.

### Rust Migration P11 — Provisioning, Lifecycle, Enter/Exec, and Resource Scripts
* **Pure Rust Core (`aibox-core::provision`)**: Ported environment creation script and validation/planning (`create.rs`: `create_environment_script`, `prepare_create_environment`), cloning script and validation/planning (`clone.rs`: `clone_environment_script`, `prepare_clone_environment`), lifecycle and enter/exec builders (`lifecycle.rs`: `build_prepare_script`, `start_environment_script`, `stop_environment_script`, `enter_incus_exec_args`, `exec_incus_command_args`, `build_enter_command`, `ai_exec_command_text`, `prepare_toggle_start_stop`, `set_environment_template_script`), and live resource / OS image scripts (`resources.rs`: `update_resources_script`, `validate_and_prepare_update_resources`, `download_os_image_script`, `remove_os_image_script`).
* **FFI & Delegation (`aibox-ffi::provision`)**: Bridged provisioning and lifecycle functions via `cxx` and delegated `src/cpp/backend_provision.cpp` and the script/argv/validation paths in `src/cpp/backend_env.cpp` while keeping the async enter pipeline, `openWorkspaceFolder`, `copyAiCommand`, `runShellTask` dispatch, and all `Backend` signatures unchanged.
* **Verification**: Added 6 Rust unit tests and 25 `"provision"` golden cases (`tests/golden/provision.jsonl`); `cargo test` (89 unit tests + golden replay), `./bin/golden-capture --check`, `./bin/install`, and `./bin/test` (74/74) all pass.

### Rust Migration P10 — Health Checks, Storage Pool, Watchdog, and Idle Auto-Stop
* **Pure Rust Core (`aibox-core::health`)**: Ported host health checks and `CommandRunner` / `SystemRunner` (`checks.rs`: `run_health_checks`, `evaluate_pool_capacity_health`), storage pool parsing, overcommit math, and resize validation/scripts (`pool.rs`: `parse_incus_storage_info`, `sum_root_disk_quotas_bytes`, `evaluate_pool_overcommit_warning`, `pool_warning_for_create`, `pool_warning_for_quota_edit`, `parse_pool_size_spec`, `resize_storage_pool_script`, `validate_storage_pool_resize`, `StoragePoolInfo::to_json`), watchdog hysteresis and batch evaluation (`watchdog.rs`: `evaluate_watchdog`, `evaluate_all_watchdogs`, `watchdog_auto_stop_script`), idle auto-stop overrides, decisions, and policy scripts (`idle.rs`: `parse_idle_stop_override`, `effective_idle_stop_minutes`, `evaluate_idle_decision`, `set_environment_auto_stop_script`, `set_environment_idle_stop_script`), and process/IO limit validators (`limits.rs`: `is_valid_process_limit`, `is_valid_io_limit`).
* **FFI & Delegation (`aibox-ffi::health`, `src/cpp/command_runner.h`)**: Bridged health, pool, watchdog, idle, and limit functions via `cxx` (with `CommandRunnerBridge` adapter) and delegated `src/cpp/backend_health.cpp` and `poolInfoToVariantMap` in `src/cpp/backend_helpers.h` while keeping `evaluateIdleAutoStops` `pgrep`/timer/notification wiring, `setPoolStateForTest`, `runShellTask`, and all `Backend` signatures unchanged.
* **Verification**: Added 10 Rust unit tests and 91 `"health"` golden cases (`tests/golden/health.jsonl`); `cargo test` (83 unit tests + golden replay), `./bin/golden-capture --check`, `./bin/install`, `./bin/test` (74/74), and `aibox check` diff comparison all pass.

### Rust Migration P09 — Backup Export/Import, Stale Report, and Orphan Cleanup
* **Pure Rust Core (`aibox-core::backup`, `aibox-core::health::idle`)**: Ported disk space checks (`has_sufficient_disk_space`, `directory_size_bytes` without following symlinks, `libc::statvfs`-based `available_disk_bytes`, `check_export_space`), archive scanning (`backups_dir_path`, `scan_backup_archives`), export/export-and-wipe/import script builders (`scripts.rs`), staleness classification and stale report generation (`stale.rs`), orphan detection, path-traversal/symlink-escape validation, and delete/admin-delete script builders (`orphans.rs`), plus `parse_active_incus_exec_envs` moved to `health::idle`.
* **FFI & Delegation (`aibox-ffi::backup`)**: Bridged backup, stale, orphan, and idle-exec-env functions via `cxx` and delegated `src/cpp/backend_backup.cpp` while keeping `refreshBackups`, `refreshStaleReport`, `openOrphanFolder`, demo-mode UI state, `runShellTask`, and all `Backend` signatures unchanged.
* **Verification**: Added 7 Rust unit tests (including a stub-`incus` export/import round-trip and hostile orphan-path tests) and 45 `"backup"` golden cases (`tests/golden/backup.jsonl`); `cargo test`, `./bin/golden-capture --check`, `./bin/install`, and `./bin/test` (74/74) all pass.

### Rust Migration P08 — Network Control, Allowlist, Egress Parsing, and Port Forwards
* **Pure Rust Core (`aibox-core::network`)**: Ported allowlist parsing and DNS-rebinding protection (`allowlist.rs`), Incus ACL snippet and network control script builders (`acl.rs`), `journalctl -k` egress log parsing (`egress.rs`), and localhost port-forward validation/scripts (`ports.rs`).
* **FFI & Delegation (`aibox-ffi::network`, `src/cpp/host_resolver.h`)**: Bridged `Backend::HostResolver` via `HostResolverBridge` and delegated `src/cpp/backend_network.cpp`, `aclApplyShellSnippet` in `src/cpp/backend_helpers.h`, and hostname extraction in `src/cpp/backend_env.cpp` (`resolveEnterAllowlistHosts`).
* **Verification**: Added 6 Rust unit tests and 24 `"network"` golden cases (`tests/golden/network.jsonl`); `cargo test`, `./bin/golden-capture --check`, `./bin/install`, and `./bin/test` (74/74) all pass.

### Rust Migration P07b — File Access, Extra Mounts, and Pasted Images
- **Rust core (`rust/crates/aibox-core/src/workspace/{file_access,mounts,paste}.rs`)**: ported localhost SFTP file access state/log/dir path helpers, `/proc/<pid>/cmdline` + `libc::kill` process liveness and stop helpers, `/proc/net/tcp` listening check, port selection (`choose_file_access_port`, `is_host_port_available`), state reconciliation (`apply_file_access_state`), enable validation and script/state builders; extra mount path validation (`validate_extra_mount_path`), device naming (`extra_mount_device_name`), mount/unmount script builders, and `prepare_add_extra_mount`; and pasted image path generation, stale pruning, and container path formatting (`prepare_pasted_image_path`, `prune_stale_pasted_images`, `pasted_image_container_path`), with 4 new Rust unit tests.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/workspace_workflow.rs`, `src/cpp/port_predicate.h`, `src/cpp/backend_workspace.cpp`, `aibox.pro`)**: bridged file access, extra mount, and paste workflow functions via `cxx` (with `PortPredicate` callback wrapper) and delegated `backend_workspace.cpp` while keeping `QImage`/`QClipboard`, `QProcess::startDetached`, `QDesktopServices`/`xdg-open`, `QTimer` SIGKILL/status-clear timers, and all `Backend` signatures unchanged.
- **Golden fixtures (`tests/golden/workspace.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured 31 workspace workflow golden cases from C++ and enabled `"workspace"` in `golden.rs`.

### Rust Migration P07a — Workspace Change Review (rsync diff)
- **Rust core (`rust/crates/aibox-core/src/workspace/diff.rs`)**: ported workspace diff excludes (`default_diff_excludes`, `parse_diff_excludes`, `build_rsync_exclude_args`), rsync diff argument building (`build_workspace_diff_args`), rsync `--itemize-changes` parsing and workspace enrichment (`parse_rsync_itemize`, `process_workspace_diff_output`), path-traversal guard (`is_safe_relative_path`), binary detection (`is_likely_binary_data`), diff line capping (`cap_diff_lines`), file diff pre-checks/shaping (`prepare_file_diff`, `shape_file_diff_output`), and single-file restore (`restore_single_file`), with 5 new Rust unit tests.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/workspace_diff.rs`, `src/cpp/backend_workspace.cpp`)**: bridged workspace diff functions via `cxx` and delegated `backend_workspace.cpp` diff/restore logic to Rust while keeping `QProcess` async execution, `m_diffTimeoutTimer`, demo mode, and all `Backend` signatures unchanged.
- **Golden fixtures (`tests/golden/diff.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured 32 diff golden cases from C++ and enabled `"diff"` in `golden.rs`.

### User-Local Passwordless Installer (`./bin/install`)
- **Installer (`bin/install`, `bin/uninstall`, `bin/setup-system`)**: `./bin/install` now checks required packages via `pacman -T` and `cargo` (including `~/.cargo/bin/cargo`) without root, invoking `sudo pacman -S --needed` only if a dependency is actually missing; it then builds `build/aibox` via `./bin/build` and installs the binary, `.desktop` launcher entry (`Exec=$HOME/.local/bin/aibox %f`), SVG icon, and license directly under `~/.local/` (`XDG_BIN_HOME` / `XDG_DATA_HOME`) without `sudo`. Passing `--system` preserves the `makepkg -fsic --noconfirm` Arch package path when needed. `./bin/uninstall` removes the `~/.local/` files as well as any legacy system package, and `./bin/setup-system` now includes all build/runtime packages.
- **Docs (`AGENTS.md`, `README.md`, `CATALOG.md`)**: updated installation workflow documentation to reflect user-local passwordless installation.

### Rust Migration P06 — Snapshot Logic, Btrfs Workspace Snapshots, and Scripts
- **Rust core (`rust/crates/aibox-core/src/snapshot/`)**: ported auto-snapshot naming, timestamp parsing, interval checks, pruning, and decision logic (`auto.rs`), workspace Btrfs paths, `statfs`/inode-256 checks, snapshot listing, orphan detection, and Btrfs/migration snippets (`workspace.rs`), snapshot/wipe script builders (`scripts.rs`), and Incus/`du` snapshot size parsing and cache merging (`mod.rs`), with 7 new Rust unit tests and `libc` `statfs` support.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/snapshot.rs`, `src/cpp/backend_snapshot.cpp`)**: bridged snapshot functions via `cxx` and delegated `backend_snapshot.cpp` to Rust while keeping QML-invokable `runShellTask`/`QProcess` wrappers (`refreshSelectedSnapshotSizes`, `setEnvironmentAutoSnapshot`, `setEnvironmentWorkspaceSnapshot`, `convertWorkspaceToSubvolume`, `deletePreSubvolBackup`, `createSnapshot`, `restoreSnapshot`, `deleteSnapshot`, `wipeEnvironment`) and all `Backend` signatures unchanged.
- **Golden fixtures (`tests/golden/snapshot.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured 61 snapshot golden cases from C++ and enabled `"snapshot"` in `golden.rs`.

### Rust Migration P05 — Session Recording, Operation History, and `--redact-session`
- **Rust core (`rust/crates/aibox-core/src/session.rs`, `rust/crates/aibox-core/src/history.rs`)**: ported operation history persistence, unread-failure counting, redaction, pruning, and log reading (`history_dir_path`, `history_seen_marker_path`, `load_history_seen_marker`, `recent_failed_history_count`, `load_operation_history`, `record_operation_history`, `read_operation_log`, `clear_operation_history`, `acknowledge_operation_history`), plus session recording path preparation, wrap command builder, ANSI sequence stripping, 200 KB log formatting, 0600-preserving atomic log redaction, per-env/global retention pruning, session scanning, replay command builder, deletion guard, and `--redact-session` entry point (`redact_session_main`), with 6 new Rust unit tests.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/{history,session}.rs`, `src/cpp/backend_session.cpp`, `src/cpp/main.cpp`)**: bridged history and session functions via `cxx`, delegated `backend_session.cpp` to Rust while keeping `setEnvironmentRecordSessions` (`runShellTask`) and `Backend` signatures unchanged, and delegated `--redact-session` in `main.cpp` directly to `aibox::ffi::redact_session_main` without creating a `QCoreApplication`.
- **Golden fixtures (`tests/golden/session.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured session recording golden cases from C++ and enabled `"session"` in `golden.rs`.

### Rust Migration P04 — Secrets Store, Injection, and Redaction
- **Rust core (`rust/crates/aibox-core/src/secrets/`)**: ported secret name/filename validation (`is_valid_secret_name`, `is_safe_environment_file_name`, `parse_env_secret_names`), path helpers (`default_secrets_store_path`, `instance_secrets_dir_path`, `environment_secrets_store_path`), 0600-enforced atomic store IO (`load_secrets_store`, `load_secret_name_list`, `save_secrets_store`), longest-first redaction (`redact_secrets`, `redact_secrets_bytes`), env-file/temp-file/Incus-push injection (`build_secret_env_file_content`, `create_host_temp_secret_file`, `push_environment_secrets_to_container`), and `SecretsState` + script builders, with 5 unit tests covering all Qt secret test suites.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/secrets.rs`, `src/cpp/backend_secret.cpp`)**: bridged secrets store, redaction, injection, and state operations via `cxx` and delegated `backend_secret.cpp` to Rust while keeping `QClipboard` copy helpers, signal emission, and all `Backend` signatures unchanged.
- **Golden fixtures (`tests/golden/secrets.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured synthetic secrets golden cases (`sk-test-*`) from C++ and enabled `"secrets"` in `golden.rs`.

### Rust Migration P03 — Theme and Translator Logic
- **Rust core (`rust/crates/aibox-core/src/theme.rs`, `rust/crates/aibox-core/src/i18n.rs`)**: ported Omarchy `colors.toml` parsing (`read_key`, `read_accent`, `parse_colors`, `parse_colors_file`), WCAG contrast calculation (`accent_foreground`), Hyprland rounding JSON parsing (`parse_rounding`), language file reading (`read_language`), CLDR cardinal plural rules (`plural_category`), Omarchy `formatLocale` lookup (`format_locale_name`), and layered translation catalog (`Catalog`), with 7 unit tests and real Omarchy theme fixtures under `rust/crates/aibox-core/tests/fixtures/themes/`.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/theme.rs`, `rust/crates/aibox-ffi/src/i18n.rs`, `src/cpp/theme.cpp`, `src/cpp/translator.{h,cpp}`)**: bridged theme and i18n functions (with opaque `Box<CatalogHandle>`) via `cxx` and delegated `Theme` and `Translator` logic to Rust while keeping QObject/QTranslator/QFileSystemWatcher/QProcess and all public signatures unchanged.
- **Golden fixtures (`tests/golden/theme.jsonl`, `tests/golden/i18n.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured theme and i18n golden cases from C++ and enabled `"theme"` and `"i18n"` in `golden.rs`.

### Rust Migration P02b — Settings Mutators and Validation
- **Rust core (`rust/crates/aibox-core/src/config/settings.rs`)**: ported all 15 settings mutators and validators (`complete_first_run`, `save_settings`, `save_os_entry`, `remove_os_entry`, `reset_os_catalog`, `save_create_options`, `save_preset`, `reset_create_options`, `save_auto_snapshot_settings`, `save_watchdog_settings`, `stale_day_options`, `save_idle_stop_settings`, `save_stale_settings`, `save_session_recording_settings`, `parse_diff_excludes`, `save_diff_excludes`) with unit tests covering all Qt settings test assertions.
- **FFI bridge & C++ facade (`rust/crates/aibox-ffi/src/settings.rs`, `src/cpp/backend_config.cpp`, `src/cpp/backend.{h,cpp}`)**: bridged settings mutators via `cxx` and delegated all `backend_config.cpp` methods to Rust while keeping signal emission and `Backend` signatures unchanged.
- **Golden fixtures (`tests/golden/settings.jsonl`, `tests/golden_capture/main.cpp`, `rust/crates/aibox-core/tests/golden.rs`)**: captured 44 settings golden cases from C++ and enabled `"settings"` in `golden.rs`.

### Rust Migration P02a — Config Model, Defaults, and Path Resolution
- **Rust core (`rust/crates/aibox-core/src/util/paths.rs`, `rust/crates/aibox-core/src/config/`)**: added path resolution (`default_system_path`, `default_location_file_path`, `configured_system_path`, `save_location_file`, `resolve_project_aibox_dir`, `default_workspace_path`, `default_os_storage_path`, `normalized_path`, `resolve_workspace_path`, `cache_base_path`, `workspace_path_for`, `atomic_write`), defaults (`default_os_entries`, `default_presets`, `default_disk_options`, `default_ram_options`, `default_cpu_options`, `default_diff_excludes`), and `Config` load/save/normalize with `extra` unknown-key preservation.
- **FFI & C++ delegates (`rust/crates/aibox-ffi/src/config.rs`, `src/cpp/backend.cpp`)**: bridged path, default, and config operations via `cxx` and delegated the `Backend` implementations while keeping all signatures unchanged.
- **Verification**: added 50 golden cases in `tests/golden/config.jsonl` and 3 unit tests in `aibox-core`; `cargo fmt`, `cargo clippy`, `cargo test` (15 unit + golden replay), `./bin/golden-capture --check`, `./bin/build`, and `./bin/test` (74 Qt tests) all pass.

### Rust Migration P01 — Shared Utility Helpers in `aibox-core::util`
- **Rust core (`rust/crates/aibox-core/src/util/`)**: implemented `format` (`format_bytes`, `format_byte_rate`, `format_byte_total`), `size` (`parse_size_bytes`, `validated_size_options`, `validated_cpu_options`, `validated_cpu_options_json`), `shell` (`shell_quote`, `shell_array_words`), `csv` (`parse_csv`), `names` (`sanitize_name`), `bytes` (`truncate_log_tail`), `json` (Qt-compatible `Indented`/`Compact` writers), `paths` (`clean_path`, `home_dir`, `xdg_config_dir`, `expand_tilde`), and `time` (`Qt::ISODate` formatters), with 12 unit tests and 95 golden replay cases in `tests/golden/util.jsonl`.
- **FFI & C++ delegates (`rust/crates/aibox-ffi/src/util.rs`, `src/cpp/backend_helpers.h`, `src/cpp/backend.cpp`, `src/cpp/backend_session.cpp`)**: bridged all `util` helpers via `cxx` and delegated the C++ implementations while keeping all signatures unchanged.
- **Verification**: `cargo fmt`, `cargo clippy`, `cargo test`, `./bin/golden-capture --check`, `./bin/build`, and `./bin/test` (74 Qt tests) all pass.

### Rust Migration P00 — Toolchain, Cargo Workspace, FFI Skeleton, and Golden Harness
- **Rust workspace (`rust/Cargo.toml`, `rust/crates/aibox-core/`, `rust/crates/aibox-ffi/`)**: added the `aibox-core` pure Rust library and `aibox-ffi` `cxx` staticlib bridge with `aibox::ffi::core_version()` returning `0.2.0`.
- **C++/qmake integration (`src/cpp/rust_bridge.h`, `aibox.pro`, `tests/aibox_tests.pro`, `src/cpp/main.cpp`)**: added Qt <-> `cxx` conversion helpers, linked `libaibox_ffi.a`, and wired `core_version()` into `app.setApplicationVersion(...)`.
- **Build, test, and golden harness (`bin/build`, `bin/test`, `bin/golden-capture`, `tests/golden_capture/`, `tests/golden/util.jsonl`, `pkgbuild/PKGBUILD`)**: integrated `cargo build`/`cargo test` into the build and test scripts, added `cargo` to `PKGBUILD` `makedepends`, and seeded the golden fixture harness with `util` cases.

### Iteration 56 — CPU Card Expands Per-Core Usage
- **CPU resource card (`src/qml/components/ResourceMeterCard.qml`, `src/qml/panels/EnvironmentInspector.qml`)**: the card gained optional interaction: a pointer cursor, an accent border on hover, a click signal, a tooltip, and an expansion state. The CPU Usage card uses these so a click expands the card in place and a second click collapses it. The card keeps its grid column and only grows taller. The Disk and Memory cards bind their preferred height to the CPU card height, so all three match without stretching to the window height. No new modal is added.
- **Two-column core grid (`src/qml/panels/EnvironmentInspector.qml`)**: the card stays in its own column and only grows in height. The expanded area renders one cell per allocated core in two columns, matching `cpuCores` and the `cpuCorePercents` samples from the backend. Each cell shows `Core N`, its percentage, and a usage bar; values at or above 85% use the alert colour. The card height follows the row count, and stopped environments show zero load.
- **Selection handling (`src/qml/panels/EnvironmentInspector.qml`)**: the expanded environment name is stored instead of a plain flag, so changing the selected environment collapses the card automatically while periodic refreshes leave it open.
- **Localization (`src/i18n/en.json`, `src/i18n/da.json`)**: added the expand and collapse tooltips and the core label.
- **Docs (`README.md`)**: the resource card bullet now mentions the expanding per-core CPU view.
- **Tests (`tests/aibox_tests.cpp`)**: no behaviour change; `./bin/test` passes 74 tests.

### Iteration 55 — Wipe OS Moves into More Actions
- **Environment inspector (`src/qml/panels/EnvironmentInspector.qml`)**: removed the standalone red **Wipe OS** button. The secondary action bar now holds only **Start OS** / **Stop OS** and **More Actions**.
- **Environment Actions dialog (`src/qml/dialogs/EnvironmentActionsDialog.qml`)**: added **Wipe OS** as the last row, marked `danger` so the label, hover surface, and hover border use `theme.red`. Opening it closes the menu and shows the existing wipe confirmation with `deleteWorkspaceOnWipe` reset to false.
- **Localization (`src/i18n/en.json`, `src/i18n/da.json`)**: added the new row detail string.
- **Docs (`README.md`)**: updated the **More Actions** summary.
- **Tests (`tests/aibox_tests.cpp`)**: no behaviour change expected; the wipe flow and the `Delete` shortcut are unchanged.

### Iteration 54 — Remove Provisioning Presets and Duplicate Cancel
- **Create dialog (`src/qml/dialogs/CreateDialog.qml`)**: removed the optional **Provisioning Presets** block and its `Cancel` footer button. The header **Close** action remains the single dismissal control, and **Create Environment** stays right-aligned.
- **Backend (`src/cpp/backend.h`, `backend_env.cpp`, `backend_provision.cpp`, `backend.cpp`, `backend_config.cpp`)**: removed `provisionBundles`, `provisionDirPath`, all provisioning bundle helpers, the create-time provisioning snippet, and the script seeding calls. Create environments no longer run package installation presets after boot.
- **Window state (`src/qml/Main.qml`)**: removed `newEnvProvisionBundles` and `toggleProvisionBundle`.
- **Tests (`tests/aibox_tests.cpp`)**: removed the provisioning bundle test and adjusted the create-script signature. `./bin/test` now runs 74 tests.
- **Docs and translations**: removed provisioning references from `README.md` and unused provisioning strings from `src/i18n/da.json`.

### Iteration 53 — Create Options Layout Polish
- **Create Options (`src/qml/panels/settings/CreateOptionsSection.qml`)**: preset titles and subtitles now share one card instead of three nested boxes. A compact column header aligns **Preset**, **Title**, and **Subtitle**, each preset id renders as an accent badge, rows are separated by hairlines, and every **Save** button aligns with its inputs. The quota card keeps the 120 px label column and moves **Save Options** to the page footer beside **Restore Create Defaults**, so the primary action matches the other settings sections.
- **Chip input (`src/qml/components/ChipInput.qml`)**: values render as `amount + unit + ×` instead of a leading `×`, with slightly taller chips and a trailing remove mark. The capacity limit now appears as a quiet `TagBadge` (for example `4 / 4`) instead of a floating text fragment at the end of the field.
- **Translations (`src/i18n/en.json`, `src/i18n/da.json`)**: added the `Preset` / `Forudindstilling` column label.
- **Tests (`tests/aibox_tests.cpp`)**: no behaviour change; `./bin/test` passes 75 tests.

### Iteration 52 — Backup Export Row Alignment
- **Environment Backups (`src/qml/dialogs/BackupsDialog.qml`)**: the **Include Workspace** toggle and **Export Backup** button now sit on the right edge of the export card. A Qt Quick Layouts quirk kept the row at its implicit width when the fill-width child was a nested `ColumnLayout`, so the row stayed narrow and the buttons floated mid-card. An explicit fill-width spacer, plus elision on the title and size lines, keeps the actions right-aligned at every window size and stops long environment names from pushing them.
- **Tests (`tests/aibox_tests.cpp`)**: no behaviour change; `./bin/test` passes 75 tests.

### Iteration 51 — Global and Environment Secrets
- **Secrets model (`src/cpp/backend_secret.cpp`, `src/cpp/backend.h`)**: `~/.config/aibox/secrets.json` remains the global store managed from **Tools → Secrets**. Each environment can now own secrets in `~/.config/aibox/secrets.d/<env>.json` with the same `0700` directory and `0600` file rules. Global secrets carry a `hiddenInInstances` name list: checked secrets appear in environment dialogs, unchecked ones stay hidden and are not injected. Hiding a global secret also removes its name from every environment's `user.aibox.secrets` binding in one task, so re-enabling never restores a stale invisible assignment. Global names cannot be redefined or deleted from an environment view. New `Backend` members: `reloadEnvironmentSecrets`, `saveEnvironmentSecret`, `deleteEnvironmentSecret`, `copyEnvironmentSecret`, `setEnvironmentLocalSecretEnabled`, `setGlobalSecretInstanceVisible`, and the `environmentSecrets` model.
- **Injection & redaction**: `resolveEnvironmentSecrets` injects assigned global secrets plus every enabled environment-only secret for that environment. Environment-only values join the redaction set, so they never appear in task logs, operation history, or recorded sessions. Wipe and export-and-wipe scripts delete the environment's secret file so secrets do not outlive the environment. Environment-only secrets store a `disabled` name list in the same `0600` file; the checkbox toggles it.
- **UI (`src/qml/dialogs/SecretsDialog.qml`, `EnvironmentActionsDialog.qml`, `EnvironmentInspector.qml`, `ToolsDialog.qml`, `Main.qml`)**: the inspector **Secrets (N)** button moved into **More Actions** as the first row. **Tools → Secrets** manages global secrets and each secret's checkbox controls whether it appears in environment dialogs. **More Actions → Secrets** opens a compact dialog with two sections. There the global checkbox controls injection into that environment, independent of the Tools visibility checkbox; environment-only rows toggle their own enabled state. Environment-only secrets can be deleted; global secrets cannot. The dialog height follows the row count instead of leaving empty space.
- **Localization (`src/i18n/en.json`, `src/i18n/da.json`)**: added strings for the new scopes, read-only notes, and validation errors.
- **Tests (`tests/aibox_tests.cpp`)**: added `environmentSecretsAreScopedAndGlobalSecretsAreReadOnly` (store path and permissions, scopes, global-name rejection, delete protection, resolve isolation, redaction, visibility independence, local enable toggle, wipe cleanup) and `hidingGlobalSecretClearsEnvironmentAssignmentsInDemo` (hiding a global secret removes the environment binding). `./bin/test` passes 75 tests.

### Iteration 50 — Privacy Cleanup of Local Username
- **Repository Metadata (`LICENSE`)**: the copyright holder is now `Muhamad Syaifullah`, replacing the local device username.
- **Documentation (`CATALOG.md`)**: absolute `file:///home/<user>/...` links became repository-relative links, so the file no longer records the author's home directory. The host setup table now refers to the current user instead of a fixed username.
- **Health Checks (`src/cpp/backend_health.cpp`)**: the implicit user fallback no longer hardcodes a personal account. It reads `USER`, then `LOGNAME`, and otherwise reports that the account could not be inspected.
- **Demo Data & Tests (`src/cpp/backend_demo.cpp`, `tests/aibox_tests.cpp`)**: example home paths and fixture users are now generic (`/home/user`, `testuser`). `./bin/test` passes all 73 tests.

### Iteration 49 — UI Simplification & Consolidation
- **Header (`src/qml/panels/AppHeader.qml`, `src/qml/dialogs/ToolsDialog.qml`)**: Secrets, Backups, History, and Stale & Orphans now open from one **Tools** button. The direct `A`, `B`, `H`, and `U` shortcuts keep working, and the help overlay still lists them. The long product subtitle was removed and the second tab is now **OS Images**.
- **Environment inspector (`src/qml/panels/EnvironmentInspector.qml`, `src/qml/dialogs/EnvironmentActionsDialog.qml`)**: only Enter, Start/Stop, More Actions, and Wipe stay on the panel. Clone, Quotas & Limits, Template, Copy AI Command, and Paste Image moved into the shared **Environment Actions** dialog. The RUNNING badge was removed from the title because the list already shows state. When secrets are assigned, a **Secrets (N)** action button sits in the action row next to More Actions; the title shows only the environment name and OS line.
- **Snapshots (`src/qml/panels/SnapshotsCard.qml`)**: the auto-snapshot, workspace snapshot, and critical auto-stop controls are compact chips. Per-environment idle auto-stop and session recording rows were removed; both policies remain in **Settings → Safety** and still honour existing `user.aibox.*` overrides.
- **Removed surfaces**: the Network Monitor card and its 10-second in-container probe, the per-core CPU grid, and the Virtual Display / Run Headless row. The environment list now shows the IP address, and the network card shows a click-to-copy address without a separate monitor card.
- **Standardization**: added `Style.menuRowHeight`, `Style.listRowHeight`, `Style.rowHeight`, and `Style.iconTile`; introduced `MenuRow` for action lists; all modal width expressions follow `Math.min(parent.width - Style.modalGutter, width)`; History uses `ModalHeader`; the settings sidebar dropped step numbers and the config-file footer. The storage-pool footer now has a labelled usage meter and separate used/allocated values, and the environment-row hover tooltip was removed. The base window fits at its 1080×720 default and at 960 px without horizontal clipping.
- **Backend cleanup**: removed the unused network probe (`networkStats`, `refreshNetworkStats`, `parseNetworkProbeOutput`, `networkStatsFromEnvironment`, probe timer/process fields) and `runHeadlessCommand`. Incus counter parsing and rates stay because the environment model still exposes them. `./bin/test` passes 73 tests.

### Iteration 48 — QML Design Tokens & Shared Components
- **Design Tokens (`src/qml/components/Style.qml`)**: every application-owned visual value now lives in one QML singleton: surface and feedback colours, spacing, type scale, font families, corner radii, control heights, badge metrics and modal metrics. The singleton is registered through `src/qml/components/qmldir`; no QML file outside `Style.qml` hardcodes a hex colour, font family or font size. Live Omarchy colours (`theme.*`) and Hyprland rounding still come from the C++ `Theme` object.
- **Shared Modal Shell (`src/qml/components/ModalDialog.qml`)**: all 16 overlays (14 dialogs, Settings, first-run) now declare only their content, card width/height, border tone and dismiss handler. Backdrop, centred card, padding, spacing and click-through blocking live in the shell, so dialogs can no longer drift apart.
- **Shared Controls**: added `TagBadge` (status/count chips), `MeterBar` (progress and usage tracks), `SegmentedTabs` (main tabs and history switcher), `SelectChip`, `SelectCard`, `CheckRow`, `CopyValueRow`, `ResourceMeterCard` and `BrandMark`. `ActionButton`, `FlatInput`, `ModalHeader`, `SlidersIcon` and `ChipInput` now read tokens directly and no longer require an `app` object just to reach colours or fonts.
- **Panel Split**: `MainContent.qml` drops from 2,116 to 118 lines and is composed of `EnvironmentList`, `EnvironmentInspector`, `NetworkModeCard`, `NetworkMonitorCard`, `SnapshotsCard` and `OsCatalogPanel`. `SettingsPanel.qml` drops from 1,831 to 300 lines, with the five sections moved to `panels/settings/`. Every QML file is now below 1,100 lines.
- **No Visual Change**: offscreen screenshots of the main window, create dialog, all five settings sections, the OS editor, first run, a template inspector and all 14 dialogs (Create through its preview flag) were compared before and after. Output is pixel-identical; only transient one-frame capture noise was observed. `./bin/test` passes all 76 tests.

### Iteration 47 — Maintainable Project Structure
- **Repository Layout (`src/`)**: sources are grouped by language: `src/cpp/` for C++ and `src/qml/` for QML, with `src/i18n/` and `src/resources.qrc` unchanged. Build files, tests, and archives were updated to the new paths.
- **Backend Modules (`src/cpp/backend*.cpp`)**: the 9,214-line `backend.cpp` is split into feature translation units (`backend_env`, `backend_config`, `backend_network`, `backend_snapshot`, `backend_secret`, `backend_session`, `backend_backup`, `backend_workspace`, `backend_health`, `backend_provision`, `backend_demo`) that all implement the single `Backend` class. Shared helpers live in `backend_helpers.h`; the largest module is now ~1,370 lines.
- **QML Split (`src/qml/`)**: `Main.qml` drops from 9,607 to about 1,120 lines. Reusable controls moved to `src/qml/components/`, modal overlays to `src/qml/dialogs/`, and layout sections to `src/qml/panels/`. Every dialog and window state was verified pixel-identical against the previous build.
- **Contributor Guide (`AGENTS.md`)**: rewritten in English without emoji, with the repository map, mandatory `./bin/install` and `./bin/test` workflow, code and Omarchy style rules, and file-size guidance.
- **Docs (`CATALOG.md`, `docs/ROADMAP.md`)**: file inventory and path references updated to the new layout.

### Iteration 46 — Copy Port URL from Port Forwarding
- **Copy Action (`src/qml/Main.qml`)**: each port row in the **Port Forwarding** modal now has a **Copy** button next to **Open** and **Remove**. It puts `http://127.0.0.1:<hostPort>` on the host clipboard and shows a status message, so the forwarded address can be pasted into a browser, chat, or config file.
- **Localization (`src/i18n/da.json`)**: added the Danish `Port URL` label.

### Iteration 45 — Clipboard Image Paste Bridge
- **Paste Image (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**: new **Paste Image** action (`I`) reads an image from the host clipboard, writes it as PNG to `<workspace>/.aibox-paste/paste-<timestamp>.png`, and puts the container path (for example `/home/workspace/.aibox-paste/paste-20261117-105500.png`) on the clipboard. The shared workspace mount delivers the file to the environment, so an agent inside a headless container can read the image after a normal terminal paste.
- **Cleanup & Diff Noise**: pasted images older than seven days are pruned automatically, and `.aibox-paste/` is added to the default diff excludes so change review stays clean.
- **Errors**: empty clipboard, unknown environment, or failed writes report a clear message instead of failing silently.
- **Tests (`tests/aibox_tests.cpp`)**: new `pastedImagesAreStoredInsideWorkspaceAndExcludedFromDiff` test covers PNG storage, unique file names, empty-image rejection, and the new diff exclude.

### Iteration 44 — Non-Blocking Enter OS Terminal
- **Enter Terminal (`src/cpp/backend.{h,cpp}`)**: `Backend::enterEnvironment()` no longer runs the preparation script, secret injection, or allowlist DNS lookups on the GUI thread. Preparation now runs as an asynchronous `QProcess`, hostnames resolve through `QHostInfo::lookupHost`, and the terminal opens from the finished callbacks. The window stays responsive, so the desktop no longer shows the "Application Not Responding" dialog while a stopped container starts or an auto-snapshot runs.
- **Status Bar (`src/cpp/backend.cpp`)**: entering an environment shows `Preparing environment '<name>'...` until the terminal launches, then clears the message or shows the failure reason.
- **Tests (`tests/aibox_tests.cpp`)**: new `enterEnvironmentReturnsWithoutBlocking` test uses a stub `incus` that delays `info`, asserts the call returns in under 500 ms, and verifies the terminal command launches afterwards.

### Iteration 43 — Create Dialog Fits Its Content
- **Create Dialog (`src/qml/Main.qml`)**: the modal height now follows the form instead of a fixed height, so template mode no longer leaves a large empty area below the quota rows. The form still scrolls when fresh-OS creation needs more room than the window offers.
- **Quota Chips (`src/qml/Main.qml`)**: disk, RAM, CPU, process, and I/O chips now share the row width equally and elide long labels, so narrow windows no longer squeeze or clip the chip rows.

### Iteration 42 — Inline Secret Injection Checkbox
- **Secrets Manager (`src/qml/Main.qml`)**: the separate **Inject into '<environment>'** chip panel is removed. Every row in **Global Secrets** now carries the injection checkbox on its left, so one list shows both the stored secrets and their per-environment bindings.
- **Behavior**: the checkbox only appears when an environment is selected; toggling it still calls `Backend::setEnvironmentSecrets`. The "No secrets configured yet" hint stays at the top of the empty list.

### Iteration 42 — Stop Confirmation Dialog
- **Stop Confirmation (`src/qml/dialogs/StopDialog.qml`, `src/qml/DialogHost.qml`)**: clicking **Stop OS** or pressing `S` on a running environment now opens a confirmation dialog instead of starting the stop task immediately. The dialog names the environment, warns that running processes end and unsaved work may be lost, and keeps the environment and workspace.
- **Start/Stop Routing (`src/qml/AppState.qml`, `src/qml/panels/EnvironmentInspector.qml`, `src/qml/ShortcutMap.qml`)**: new `requestStartStop()` starts stopped environments directly and routes running environments through the confirmation dialog. Escape and the backdrop dismiss the dialog.
- **Documentation & Localization (`README.md`, `src/qml/dialogs/HelpOverlay.qml`, `src/i18n/en.json`, `src/i18n/da.json`)**: updated the `S` shortcut description and added English and Danish strings for the confirmation dialog.

### Iteration 41 — Copy Admin Fix Command from Error Banner
- **Error Banner (`src/qml/Main.qml`)**: when an operation fails because container-written files are root-owned, the banner now shows **Copy Fix** next to **Dismiss** and copies the exact `sudo` command to the clipboard.
- **Command Extraction (`src/cpp/backend.{h,cpp}`)**: new `Backend::adminFixCommand()` reads the `Fix (admin): ...` or `run: sudo ...` line from an error message, so paths with spaces stay quoted.
- **Tests (`tests/aibox_tests.cpp`)**: `orphanDeleteScriptsHandleRootOwnedFiles` now covers fix extraction for both message forms and ignores errors without a command.

### Iteration 40 — Custom Shared Location & Workspace-Based Extra Mounts
- **Create Dialog (`src/qml/Main.qml`)**: the form is now scrollable and includes an optional **Shared Folder Location** field with **Browse...** and **Default** actions. The default stays `<workspaceBase>/<name>`; a custom parent produces `<custom>/<name>` and the **Shared at** preview follows the selection.
- **Workspace Resolution (`src/cpp/backend.{h,cpp}`)**: new `Backend::resolveWorkspacePath()` expands `~`, requires an absolute custom parent, rejects system paths, the filesystem root, and the home directory itself, and appends the environment name. `createEnvironment()` and `cloneEnvironment()` accept the optional custom parent.
- **Extra Mounts (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**: extra host folders from the **Extra Mounts** dialog now mount under `/home/workspace/<name>` instead of `/mnt/<name>`, matching the primary workspace mount.
- **Tests (`tests/aibox_tests.cpp`)**: added `resolveWorkspacePathHandlesCustomBaseAndValidation` for default and custom parents plus invalid-path rejection.
- **Docs & Localization (`README.md`, `docs/ROADMAP.md`, `src/i18n/da.json`)**: updated mount paths, custom shared-location behavior, and Danish UI strings.

### Iteration 39 — Copy Secret Action
- **Secrets Manager (`src/qml/Main.qml`)**: the per-secret **Edit** button is replaced by **Copy**, which copies the stored value to the clipboard. Values can still be changed through the **Add or Update Secret** form at the bottom of the dialog.
- **Clipboard Copy (`src/cpp/backend.{h,cpp}`)**: new `Backend::copySecret` copies a named secret without loading it into the form and reports only the secret name, so the value never appears in the status bar or an operation log.
- **Localization (`src/i18n/da.json`)**: added Danish entries for the copy action and its failure message.

### Iteration 38 — Restore Sidebar Storage Pool Card
- **Storage Pool Card (`src/qml/Main.qml`)**: the environment list again shows the storage pool card (**Pool** usage, **Alloc** quota total, and **Manage**) above the **Stale & Orphans Report** button. Clicking the card opens Configuration → Storage Pool.
- **Disk Usage Card (`src/qml/Main.qml`)**: the pool percentage line is removed from the selected environment **Disk Usage** monitor card, which now reports only that environment's usage against its quota.

### Iteration 37 — Orphan Delete Workspace Cleanup Fix
- **Root-Owned Files (`src/cpp/backend.cpp`)**: orphan workspace cleanup no longer fails silently on container-written files. The delete script reports the exact blocked reason, retries through `sudo -n` when passwordless admin rights exist, and prints a copyable `Fix (admin): sudo rm -rf <path>` hint otherwise.
- **Delete as Admin (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**: new **Delete as admin** action in the stale-report confirmation bar writes a root cleanup script to `<state>/admin-delete.sh` and opens it through `sudo` in the default terminal, so nested Btrfs subvolumes and root-owned directories are removed with the password prompt visible.
- **ACL Defaults (`src/cpp/backend.cpp`)**: create, clone, convert, and import workspace ACL steps now set the default ACL mask to `rwx`, so directories written later inside the container stay deletable by the host user.
- **Tests (`tests/aibox_tests.cpp`)**: added `orphanDeleteScriptsHandleRootOwnedFiles` covering the sudo fallback, admin hint, nested-subvolume cleanup script, and path validation (73 tests total).
- **Localization (`src/i18n/da.json`)**: added Danish entries for the admin delete action and error messages.

### Iteration 36 — Shared Workspace Mounted in `/home/workspace`
- **Container Mount Path (`src/cpp/backend.{h,cpp}`)**: new environments, clones, and imported backups mount their shared host workspace at `/home/workspace` instead of `/workspace`; the path is exposed through the read-only `containerWorkspacePath` property.
- **Legacy Migration (`src/cpp/backend.cpp`)**: `prepareEnvironmentScript()` and `startEnvironmentScript()` call `workspaceMountMigrationScript()`, which moves an existing `workspace` device from `/workspace` to `/home/workspace` while the environment is stopped; running environments keep their current mount until the next start.
- **Live Path Resolution (`src/cpp/backend.cpp`)**: `enterIncusExecArgs()`, `execIncusCommandArgs()`, the GUI Enter command, and the headless GUI runner read the actual workspace mount path (`incus config device get <env> workspace path`) so both legacy and migrated environments open in the correct directory. `aibox exec` command hints use the parsed `workspaceMountPath`.
- **UI & CLI (`src/qml/Main.qml`, `src/cpp/cli.cpp`)**: workspace labels, snapshot restore descriptions, shortcut help, and CLI usage now render `/home/workspace` from `backend.containerWorkspacePath`.
- **Tests (`tests/aibox_tests.cpp`)**: added `workspaceMountUsesHomePathAndMigratesLegacyEnvironments` covering the create script, migration snippet, and pre-step scripts; updated clone and CLI `--cwd` expectations.
- **Localization (`src/i18n/da.json`)**: updated Danish keys to the `%1` placeholder form.

### Iteration 35 — Root Files in Your File Manager
- **Root File Access (`src/qml/Main.qml`)**: added a **Root Files** row directly below **Shared Workspace** in the environment inspector. When the environment is running, **Enable** starts a localhost-only SFTP listener and the row shows a copyable `sftp://root@127.0.0.1:<port>/` URL (click the URL or use **Open** to hand it to the default file manager). **Disable** stops the listener and restores the off state. The row follows the Omarchy accent/radius conventions, warns on hover about the passwordless localhost-only access, and disables the toggle for templates, stopped environments, and busy tasks.
- **Backend (`src/cpp/backend.{h,cpp}`)**:
  - Added `enableFileAccess()`, `disableFileAccess()`, and `openFileAccess()` plus `fileAccessUrl()` and `chooseFileAccessPort()` helpers. The listener runs detached via `incus file mount <env> --listen 127.0.0.1:<port> --no-auth` (ports 2222–2299, skipping reserved/occupied ports), waits for the socket to reach `LISTEN` before reporting success, and surfaces bind errors from the listener log.
  - Persists `pid`/`port` in `~/aibox/state/file-access/<env>.json`, verifies the process cmdline on every refresh to avoid PID reuse, restores active listeners after an AIBox restart, prunes dead/renamed state, and stops the listener when the environment stops, is wiped, or is export-wiped.
- **Tests (`tests/aibox_tests.cpp`)**: added URL/port-selection coverage and file-access validation for unknown environments (71 tests total).
- **Localization (`src/i18n/da.json`)**: added Danish entries for the Root Files row, security tooltip, SFTP labels, and backend validation/error messages.

### Iteration 34 — Refreshed Environment Rows & Leaner Sidebar
- **Environment Sidebar (`src/qml/Main.qml`)**:
  - Rebuilt the environment row (`68px`) around two aligned lines: the status dot, name, `TEMPLATE`/`RUNNING` badges on top, then a labelled metric line — `DISK`, `RAM`, and the network endpoint — that no longer clips. The left pane grew from `330px` to `352px` to give names and quotas room.
  - Added `compactSize()` / `sizePair()` helpers that collapse `8.2 GiB` / `100GiB` into `8.2G` / `100G`, so disk, memory and IP fit side by side; the IP right-aligns and elides as a single flexible field instead of overlapping its neighbours.
  - Disk usage now warns in colour: the value turns yellow at ≥75% of the quota and red at ≥90% (computed from `diskUsageBytes` / `diskQuotaBytes`). Hovering a row shows a tooltip with the full, un-compacted disk/memory/network values.
  - `NET OFF` stays red and allowlisted rows keep the `ACL · <ip>` prefix; the network label is now a single `networkLabel` property shared by the row and its tooltip.
  - Removed the redundant `POOL` card from the sidebar bottom (live pool usage, allocation and growth stay in **Settings → Storage Pool**) along with the now-unused `openPoolSettings()` helper.
- **Localization (`src/i18n/da.json`)**: added Danish entries for `DISK`, `RAM`, and the row tooltip string.

### Iteration 33 — Aligned Network Monitor & Click-to-Copy IP
- **Resource Cards (`src/qml/Main.qml`)**:
  - Removed the **IPv4 Address** card (with its `ONLINE`/`OFFLINE`/`ALLOWLIST` badge and connection bar) from the task-manager row; the row is now three equal cards (**Disk Usage**, **Memory Usage**, **CPU Usage**, `columns: 3`), so IP status lives only in the **Network Monitor**.
- **Network Monitor (`src/qml/Main.qml`)**:
  - Replaced the `GridLayout` of eight alternating rows with two equal-width `ColumnLayout`s (`Layout.fillWidth` + `Layout.preferredWidth: 0`) so labels and values line up in true left/right pairs: *Ping / Packet Loss*, *Receiving / Sending*, *Downloaded / Uploaded*, *IP Address / Gateway*.
  - **IP Address** and **Gateway** values are now clickable: a `HoverHandler` shows a pointing cursor plus a monochrome copy glyph (two overlapping outlined rectangles, no emoji) and a `TapHandler` copies the value via the new `backend.copyText(text, label)`; the value momentarily renders `Copied` in the theme accent and the status bar reports the copy.
- **Backend (`src/cpp/backend.{h,cpp}`)**:
  - Added `Q_INVOKABLE bool copyText(const QString &text, const QString &label = QString())` — a generic clipboard helper that ignores empty/`—` values, sets `statusMessage` (auto-cleared after 3 s) and returns whether the copy happened.

### Iteration 32 — Chip-Based Create Option Editor
- **Create Options Editor (`src/qml/Main.qml`)**:
  - Replaced the three comma-separated text fields (disk quota, RAM limit, CPU cores) with a new `ChipInput` component: type a number and press `Enter` to store it as a removable chip, capped at **4 choices** per list.
  - Units are appended automatically (`20` → `20GiB`); RAM and disk share the `GiB` suffix, while CPU cores stay plain numbers. Each chip renders the amount in mono text with a muted unit, and `×` removes it.
  - Edits persist immediately through `backend.saveCreateOptions()` (chips are sorted numerically and duplicates, non-numeric input, zero, and over-limit values are rejected with the existing config notice). At least one choice per list is kept, and `Backspace` on an empty input removes the last chip.
  - Added per-field placeholders (e.g. *Type a size, then Enter*) plus a `4 / 4` counter that turns into *Limit 4 — remove one first* on hover, and compacted the card so `Save Options` stays visible at the default window height.
  - Added `diskChoiceDraft`, `ramChoiceDraft`, `cpuChoiceDraft`, `syncCreateChoiceDrafts()`, `sortedChoices()`, and `updateCreateChoices()` helpers; `Restore Create Defaults` now re-syncs the chip drafts.
- **Localization (`src/i18n/da.json`)**:
  - Added Danish entries for the new chip placeholders, limit counter, and validation notices.

### Iteration 33 — Remove Unused Roadmap Docs
- **Documentation (`docs/ROADMAP.md`, `AGENTS.md`)**:
  - Deleted the `docs/` directory because the roadmap duplicate is no longer used; shipped and planned work lives in `CATALOG.md`.
  - Removed the roadmap maintenance step and the `docs/` entry from the repository layout in `AGENTS.md`.

### Iteration 32 — Remove Visible Shortcut Hint Badges
- **Action Controls (`src/qml/components/ActionButton.qml`, `src/qml/components/MenuRow.qml`, `src/qml/components/ModalHeader.qml`)**:
  - Removed the `shortcutHint` property and the badge chip that rendered the key letter next to labels, so buttons and menu rows no longer show `N`, `R`, `Esc`, `Space`, `Del`, and the other key hints.
  - Keyboard shortcuts keep working unchanged; the `?` help overlay and the README shortcut table remain the single place that documents them.

### Iteration 32 — Live Container Swap Usage
- **Swap Metrics (`rust/crates/aibox-core/src/incus/list/parse.rs`, `model.rs`)**:
  - `RawMemoryState` now reads `swap_usage` from the Incus instance state; `Environment` gained `swapUsage` and `swapPercent`, omitted from JSON when swap is unused so existing golden fixtures stay stable.
  - The percentage denominator is the explicit `limits.memory.swap` size, or the host swap total from `/proc/swaps` when the limit follows the Incus default (`Host`). Virtual machines keep empty swap usage because guest swap is not exposed by Incus.
- **UI (`src/qml/panels/EnvironmentInspector.qml`)**:
  - The **Swap Memory** card now shows an **Usage** row (`used / allowance`) and a usage meter for running containers; stopped containers show `—` and VMs keep the `Guest-managed` label.
  - Added `Usage` to `src/i18n/en.json` and `src/i18n/da.json`.
- **Tests (`rust/crates/aibox-core/src/incus/list/mod.rs`)**:
  - Added `parse_incus_json_reads_container_swap_usage` covering an explicit limit, an idle container, and a VM, and refreshed the demo golden fixture with sample swap values.

### Iteration 31 — Compact Environment List Card
- **Environment Sidebar (`src/qml/Main.qml`)**:
  - Removed the secondary description line (`<osName> · <preset>`) under the environment name; everything else (status dot, name, `TEMPLATE`/`RUNNING` badges, disk/memory quotas, and network/IP) is unchanged.
  - Card height reduced from `78px` to `64px` and column spacing raised to `8px` so the title row and quota row stay balanced now that only two lines remain, showing more environments per screen.

### Iteration 30 — Split Locations & Storage Pool Settings
- **Configuration Sidebar (`src/qml/Main.qml`)**:
  - Split the former combined **Storage & Locations** page into two responsibility-focused pages: **01 Locations** (system root, workspace folder, OS image storage + `Save Locations`) and **02 Storage Pool** (Incus pool usage, allocated quotas, and loop-file growth).
  - Shifted the remaining pages to **03 OS Catalog**, **04 Create Options**, and **05 Safety**; `settingsSection` indices were renumbered accordingly (`AIBOX_SETTINGS_SECTION` now maps `0` = Locations, `1` = Storage Pool, `2` = OS Catalog, `3` = Create Options, `4` = Safety).
  - Added a **Pool details unavailable** fallback card with a `Refresh` action when `poolInfo.valid` is false, so the new page never renders blank.
- **Localization (`src/i18n/da.json`)**:
  - Added Danish entries for `Locations`, `Storage Pool`, `Storage Locations`, `Incus Storage Pool`, `Incus capacity & growth`, and the new pool page subtitle/fallback strings.

### Iteration 29 — Viewed History Acknowledgement
- **Unread-Only Badge (`src/cpp/backend.{h,cpp}`)**:
  - Added `acknowledgeOperationHistory()` plus a persisted `history-seen` marker (`<stateDir>/history-seen`) that stores the newest viewed history id. `recentFailedHistoryCount` now counts only failed entries newer than that marker, so the red `History (N!)` badge clears once the viewer is opened instead of requiring `Clear History`.
  - The marker is loaded on startup and after a settings/location change, survives restarts, is reset by `clearOperationHistory`, and new failures recorded afterwards raise the badge again.
- **History Dialog (`src/qml/Main.qml`)**:
  - `openHistoryDialog()` now calls `backend.acknowledgeOperationHistory()`, so opening History via `H`/the toolbar clears the notification while all entries and logs stay intact.
- **Tests**:
  - Extended `operationHistoryTruncationAndPersistence` to assert the counter drops to 0 after acknowledgement, history size stays intact across a restart, and a newer failed entry raises the count again (69 passed, 0 failed).

### Iteration 28 — Live Network Monitor Card
- **Network Metrics (`src/cpp/backend.{h,cpp}`)**:
  - `parseIncusListJson` now sums per-interface Incus `state.network.*.counters` (`bytes_received` / `bytes_sent`) and computes sampling-window rates from a `QHash<QString, QPair<qint64,qint64>>` snapshot, exposing `netRxBytes`, `netTxBytes`, `netRxRate`, `netTxRate`, `netRxRateText`, `netTxRateText`, `netRxTotalText`, and `netTxTotalText` per environment (zero extra processes).
  - Added `parseNetworkProbeOutput` (gateway from `ip route`, `/proc/net/route` little-endian hex fallback, `ping` packet-loss and `rtt` avg) and `networkStatsFromEnvironment`; a 10s `refreshNetworkStats` probe runs `incus exec <env> -- sh -c` for the selected running environment and exposes a `networkStats` property (ping, loss, rates, totals, IP, gateway, `active`).
  - Probes are cancelled when the environment stops, goes offline, or the selection changes; the process is guarded against overlap and killed after 9s, and the timer is skipped in demo mode.
- **Network Monitor Card (`src/qml/Main.qml`)**:
  - Added a simple flat panel under the Network Control bar with a live/idle dot, a manual `Probe` button, and a two-column eight-metric grid (Ping, Packet Loss, Receiving, Sending, Downloaded, Uploaded, IP Address, Gateway) using mono values, muted labels, and green/accent traffic accents.
- **Demo & Tests**:
  - Demo environments now carry sample network counters/probe values so the card renders in `AIBOX_DEMO_MODE`.
  - Added `parseNetworkProbeOutputReadsPingGatewayAndLoss`, `parseNetworkProbeOutputHandlesBlockedNetworkAndHexGateway`, `networkCountersProduceRatesAndTotals`, and `networkStatsFollowEnvironmentState` (69 passed, 0 failed).

### Iteration 27 — In-App Storage Pool Growth & Binary Size Labels
- **Grow Loop-Backed Pools (`src/cpp/backend.{h,cpp}`)**:
  - Extended `StoragePoolInfo` with `sizeText` / `resizable`; `refresh()` now also reads `incus storage get default size` (NUL-separated 4th part, failure-tolerant) so AIBox knows whether the pool is a loop file (`30GiB`) or a directory/subvolume pool that follows host free space.
  - Added `parsePoolSizeSpec` (bare numbers mean GiB, accepts `GiB`/`TiB`/`MiB` with `,` or `.` decimals), `validateStoragePoolResize` (grow-only, rejects garbage/unchanged/shrinking sizes, verifies host free space via `availableDiskBytes("/var/lib/incus")`, blocks during running tasks) and `resizeStoragePool` → `resizeStoragePoolScript` running `incus storage set <pool> size=<new>` (Incus truncates the loop file, refreshes the loop device, and runs `btrfs filesystem resize max` itself).
  - Exposed `resizable` / `sizeText` in `poolInfo` so QML can hide growth controls for non-resizable pools.
- **Settings → Storage Pool Card (`src/qml/Main.qml`)**:
  - Added an amber/red-aware **Incus storage pool** card under Settings → **Storage** with usage bar, `used / total`, driver + loop-file size (or directory-backed note), allocated quota sum with unbounded count, and a `Grow pool` row (`FlatInput` + button) that validates first and requires an inline confirmation noting running environments and that pools cannot shrink.
  - Made the sidebar pool footer clickable (`Manage`) to jump straight to the pool card, and reset the resize draft/confirmation whenever the settings modal opens.
- **Binary Size Units (`src/cpp/backend.cpp`, `src/qml/Main.qml`)**:
  - `formatBytes()` now reports `KiB` / `MiB` / `GiB` to match its 1024-based math and the `GiB` quotas shown by Incus, so the Disk Usage card no longer mixes `25.2 GB` with `100GiB` next to a `30.0 GB` pool.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `poolResizeSpecValidationAndScript` covering spec parsing (bare GiB, `TiB`/`MiB`, invalid/negative/zero), grow-only validation, non-resizable pools, quoted script generation, and refusal without starting a task; updated size assertions to binary units (65 passed, 0 failed).

### Iteration 26 — Minimal Dark Application Icon Refresh
- **Application Icon (`pkgbuild/aibox.svg`)**:
  - Replaced the bright yellow icon with a dark slate squircle (`512x512` viewBox), subtle rim highlight, and a minimalist blue-accented container frame holding the `>_` prompt to match AIBox and Omarchy's visual style.

### Iteration 25 — Default `~/aibox` System Storage, First-Run Location Setup & Modal UI Consistency
- **System Storage Location (`src/cpp/backend.{h,cpp}`, `src/cpp/cli.cpp`)**:
  - Changed the default system storage root from `.aibox/` to `~/aibox/` (`workspaces/`, `os-images/`, `state/`, `config.json`) without creating `~/aibox` prematurely before first-run confirmation.
  - Added `~/.config/aibox/location.json` (overridable via `AIBOX_LOCATION_FILE`) to persist the user's chosen system storage root across launches, while keeping `--project <dir>` resolution (`<dir>/aibox/`, with legacy fallback to `<dir>/.aibox/` if already present).
- **First-Run Custom Storage Dialog (`src/qml/Main.qml`)**:
  - Updated the initial setup dialog (`firstRunOverlay`) to let users enter or browse (`Browse...` / `Default`) a custom system storage directory before clicking **Continue**, showing a live preview of `Workspaces`, `OS Images`, and `State & Cfg` paths.
- **UI Spacing & Modal Header Unification (`src/qml/Main.qml`)**:
  - Added a reusable `ModalHeader` component with uniform top-right `Close [Esc]` buttons, standardized `FlatInput` height (`34px`) and `10px` action row gaps, and unified margins (`24px`, `22px` in `createOverlay`) and corner radii across modals and inspector bars.
  - Fixed horizontal overflow and alignment issues in Clone Environment (`Shared at:` path elision), Environment Backups (`Browse...` / `Import Backup` alignment and archive name elision), Operation History (`Close [Esc]` button), Settings (removed duplicate close buttons and added System Root card), and the `Shared Workspace` bar.

### Iteration 24 — Roadmap Phase 6: H3 Session Recording (Opt-in)
- **Session Recording Config & Per-Environment Override (`src/cpp/backend.{h,cpp}`)**:
  - Added global `recordSessions` (`false` default) in `config.json` and `Backend::saveSessionRecordingSettings`.
  - Added per-environment Incus config key `user.aibox.record` (`inherit`/`1`/`0`), parsed into `recordOverride` / `recordEnabled` in `parseIncusListJson` and updated via `Backend::setEnvironmentRecordSessions`.
  - Refactored terminal launch via `launchCommandInTerminal` and added `Backend::buildSessionWrapCommand` wrapping interactive Enter shells with `script -q -f --log-out <log> --log-timing <timing> -c <cmd>` (util-linux) with automatic unrecorded fallback when `script` is unavailable.
- **Post-Session Secret Redaction, Retention Pruning & Wipe Cleanup (`src/cpp/main.cpp`, `src/cpp/cli.cpp`, `src/cpp/backend.{h,cpp}`)**:
  - Added fast internal CLI path `aibox --redact-session <logPath> [sessionsDir]` in `src/cpp/main.cpp` and `Backend::redactSessionLogFile` so exited sessions scrub S3 secrets from `secrets.json` without placing secret values on shell scripts or argv (`0600` permissions preserved).
  - Updated CLI `runEnter` (`src/cpp/cli.cpp`) to also wrap interactive shells via `fork()` + `execvp("script", ...)` when enabled and redact/prune immediately on exit.
  - Added `Backend::pruneRecordedSessions` (retaining last 20 sessions per environment and 200 MB total under `<stateDir>/sessions/<env>/<epoch>.{log,timing}`), invoked on GUI startup and after session completion.
  - Updated `wipeEnvironmentScript` and `exportAndWipeEnvironmentScript` (plus sync calls) to remove `<stateDir>/sessions/<env>` on wipe.
- **Sessions Viewer, Terminal Replay & i18n (`src/qml/Main.qml`, `src/i18n/da.json`)**:
  - Added **Session Recording (Opt-in)** toggle in Settings → **Safety** and per-environment `Inherit` / `On` / `Off` pills in the Guardrails card.
  - Added **Tasks** / **Sessions** segmented tabs inside **Operation History (`H`)** (`MODAL 6`) showing ANSI-stripped logs (`Backend::stripAnsiSequences`, `Backend::formatRecordedSessionText` capped at 200 KB), per-session delete, and **Replay in terminal** (`scriptreplay -t <timing> -O <log>`).
  - Added Danish translations in `src/i18n/da.json`.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `sessionRecordingConfigOverridesAndWrapBuilder` and `sessionRecordingRetentionAnsiAndRedaction` covering `recordSessions` persistence, `user.aibox.record` overrides, `buildSessionWrapCommand` quoting and missing-`script` fallback, ANSI CSI/OSC/cr/backspace stripping, 200 KB truncation, `redactSessionLogFile`, and count/byte retention pruning (64 passed, 0 failed).

### Iteration 23 — Roadmap Phase 6: H4 Stale Environment Report (`U`)
- **Last-Used Tracking & Staleness Classifier (`src/cpp/backend.{h,cpp}`)**:
  - Recorded Unix epoch timestamps into `user.aibox.lastused` across GUI Enter (`prepareEnvironmentScript`), GUI headless execution (`runHeadlessCommand`), CLI `enter` / `exec` (`prepareEnvironmentScript`), and environment Start (`startEnvironmentScript`).
  - Added global `staleDays` in `config.json` (`30` default, valid `1..3650`, presets `7/14/30/60/90/180`) and `Backend::saveStaleSettings`.
  - Parsed `lastUsedEpoch` and `snapshotTotalBytes` in `Backend::parseIncusListJson` and implemented `Backend::classifyEnvironmentStaleness` (`Fresh`, `Stale`, `Unknown`, `Template`).
- **Orphan Scanner, Verified Export & Wipe, & Safe Cleanup (`src/cpp/backend.{h,cpp}`)**:
  - Added `Backend::detectOrphans` and `Backend::buildStaleReport` listing unused (`>= staleDays`) and unknown-age non-template environments (with disk usage, snapshot count/size, and workspace size) alongside orphan workspace folders, orphan `.snapshots/<env>` directories, and unpaired `-workspace.tar.gz` backup archives.
  - Added `Backend::exportAndWipeEnvironment` / `exportAndWipeEnvironmentScript` chaining `export` with an explicit `[ -s <archive> ]` verification gate so `wipe` aborts automatically if export fails or produces a 0-byte archive.
  - Added `Backend::openOrphanFolder` and path-validated `Backend::deleteOrphan` / `deleteOrphanScript` supporting Btrfs subvolume cleanup for orphaned snapshot dirs.
- **UI & i18n (`src/qml/Main.qml`, `src/i18n/da.json`)**:
  - Added `U` shortcut, `?` Help overlay entry, Sidebar/Empty-state **Stale & Orphans Report (`U`)** buttons, Settings → **Safety** `staleDays` selector, and **MODAL 11** listing stale/unknown environments (**Export & Wipe**, **Wipe**) and orphans (**Open folder**, **Delete** with size confirmation).
  - Added Danish translations in `src/i18n/da.json`.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `staleClassificationAndConfigPersistence` and `staleOrphanDetectionAndExportWipeSafety` covering `staleDays` persistence, JSON parsing, `user.aibox.lastused` snippets, fixture tree orphan detection, path-safety guards, and Export & Wipe abort behavior on failed or 0-byte exports (62 passed, 0 failed).

### Iteration 22 — Roadmap Phase 6: H1 Idle Auto-Stop (Opt-in)
- **Global & Per-Environment Idle Policy (`src/cpp/backend.{h,cpp}`)**:
  - Added global `idleStopMinutes` (`0` = Off default, options `0/15/30/60/120`, clamped `0..1440`) in `config.json` and `Backend::saveIdleStopSettings`.
  - Added per-environment Incus keys `user.aibox.idlestop` (`inherit`, `off`, or minutes) and `user.aibox.idlestop_ports` (`1`/`0`), parsed in `parseIncusListJson` and updated via `Backend::setEnvironmentIdleStop`.
- **Idle Evaluator, Blockers & Auto-Snapshot Stop (`src/cpp/backend.{h,cpp}`)**:
  - Added static pure evaluator `Backend::evaluateIdleDecision` plus `parseIdleStopOverride`, `effectiveIdleStopMinutes`, and `parseActiveIncusExecEnvs` (parses `pgrep -u $USER -af "incus exec"` while skipping value-taking Incus flags such as `--cwd`, `--env`, `--user`, `--group`, `--mode`, `--project`, `--target`).
  - Integrated `evaluateIdleAutoStops()` inside `Backend::refresh()` so running non-template, non-busy environments require average CPU `< 3%` over the full window, no active user `incus exec` session, and no port forwards (unless `user.aibox.idlestop_ports` permits it).
  - Sends a 1-minute advance `notify-send` warning before executing a normal stop (`stopEnvironmentScript(name, true)` prepending `buildAutoSnapshotIfNeeded` when enabled, without `--force`), and records the reason `"idle"` in `operation_history.json` (`reason` field propagated through `runShellTask`, detached `task.meta`, and `recordOperationHistory`).
- **UI & i18n (`src/qml/Main.qml`, `src/i18n/da.json`)**:
  - Added **Idle Auto-Stop (Opt-in)** selector card (`Off` / `15m` / `30m` / `60m` / `120m`) in Settings → **Safety** with explicit notice that it works only while the AIBox GUI is running (no background daemon).
  - Added per-environment `Idle Auto-Stop:` override pills (`Inherit`, `Off`, `15m`, `30m`, `60m`) and `Ignore ports: ON/OFF` toggle in the Snapshots & Guardrails card, plus amber `IDLE` pill in Operation History (`H`).
  - Added Danish translations in `src/i18n/da.json`.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `idleStopOverridesAndConfigPersistence` and `idleDecisionSyntheticSamplesAndBlockers` covering config defaults/persistence, override precedence, CPU spike reset, 1-minute advance warning, active `incus exec` flag/session parsing, port forward blocking/override, template skipping, and normal auto-snapshot stop script generation (60 passed, 0 failed).

### Iteration 21 — Roadmap Phase 6: H2 Storage Pool Overcommit Guard
- **Pool Capacity & Quota Sum Diagnostics (`src/cpp/backend.{h,cpp}`, `src/cpp/cli.cpp`)**:
  - Added `Backend::parseIncusStorageInfo` supporting `incus storage info default --bytes` (quoted byte counts), human-readable YAML (`1.24GiB` / `30.00GiB`), and JSON fixtures while ignoring `used by:` entries.
  - Added `Backend::sumRootDiskQuotasBytes` reading `expanded_devices.root` (falling back to direct `devices.root`) across instances on pool `default`, excluding a target environment during quota edits and counting unquoted/`Shared` environments; saved `diskQuotaBytes` in `parseIncusListJson`.
  - Refreshed `poolInfo` automatically inside `Backend::refresh()` and added `poolWarningForCreate` / `poolWarningForQuotaEdit` via `evaluatePoolOvercommitWarning` (warns when projected quotas exceed pool capacity or pool usage exceeds 85%).
  - Added `pool_capacity` (`evaluatePoolCapacityHealth`) as check #8 in `Backend::runHealthChecks` and `aibox check [--json]` (`[WARN]` above 85% pool usage, `[FAIL]` above 95% with bytes, percentages, allocated quota sum, and `[OVERCOMMITTED]` indicator in `detail`).
- **UI & i18n (`src/qml/Main.qml`, `src/i18n/da.json`)**:
  - Displayed live `Pool <name>: used / total (pct%)` and `Alloc` in the sidebar storage footer and inside the **Disk Usage** resource card, plus non-blocking amber warning banners in **Create Environment** and **Edit Quotas (`E`)** when overcommitted or >85% full; also fixed `win.borderHover` QML color warning in Secrets checkbox.
  - Added Danish translations in `src/i18n/da.json`.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `poolStorageInfoParsingRealFixtures` (using real host `incus storage info default [--bytes]` outputs), `poolOvercommitMathAndUnboundedQuotas`, and `poolCapacityHealthCheckThresholds`, and updated health check count assertions to 8 (58 passed, 0 failed).

### Iteration 20 — Roadmap Phase 5: S3 Secrets Injection (`A`)
- **Secrets Store & Runtime-Only Injection (`src/cpp/backend.{h,cpp}`, `src/cpp/cli.cpp`)**:
  - Added global secret storage at `~/.config/aibox/secrets.json` (overridable via `AIBOX_SECRETS_PATH`), enforcing `0700` directory and `0600` file permissions (refusing group/world-readable files on load and fixing permissions to `0600` on save).
  - Enforced environment variable name validation (`^[A-Z_][A-Z0-9_]*$`) and stored only comma-separated key **names** per environment in `user.aibox.secrets` (never secret values).
  - Documented injection variant: `incus exec --help` selects interactive TTY mode only when both stdin and stdout are terminals, so stdin redirection breaks interactive shells; implemented the `/dev/shm` `tmpfs` fallback across GUI Enter (`Space`), `runHeadlessCommand`, and CLI `enter` / `exec` (`0600` host file in `$XDG_RUNTIME_DIR` -> `incus file push --mode 0400` to `/dev/shm/aibox-<uuid>.env` -> immediate host unlink -> `set -a; . "$AIBOX_ENV"; set +a; rm -f "$AIBOX_ENV"` via positional parameter `$1` inside container).
  - Added `Backend::redactSecrets` / `redactSecretsBytes` (longest-first replacement with `[REDACTED]`) across live task output streaming, detached task logs (`task.log`), and Operation History persistence; updated `aiExecCommandText` (`C`) to refer to `aibox exec <name> -- bash` instead of embedding values.
- **UI & i18n (`src/qml/Main.qml`, `src/i18n/da.json`)**:
  - Added `secretsVisible` modal (`A` shortcut, header **Secrets (A)** button, clickable **SECRETS: N** card badge, `?` overlay entry) with add/edit/delete for global secrets, masked values with per-row reveal toggle, permission error banner, and per-environment secret checkboxes.
  - Added Danish translations in `src/i18n/da.json`.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `secretsValidationQuotingAndRedaction`, `secretsFilePermissionsEnforcedAndFixed`, and `secretsExecInjectionRedactsHistoryAndNeverTouchesBackups` (verifying quoting with `/bin/sh`, longest-first redaction, `0600`/`0700` enforcement and repair, CLI `exec` injection + host cleanup, and non-exposure in export/import/clone scripts; 55 passed, 0 failed).

### Iteration 19 — Roadmap Phase 5: S4 Headless CLI
- **Headless CLI (`src/cpp/cli.{h,cpp}`, `src/cpp/main.cpp`)**:
  - Moved CLI parsing and dispatch out of `src/cpp/main.cpp` into `Cli::parseArgs`, `Cli::helpText`, `Cli::execute`, and `Cli::run`, and added `src/cpp/cli.{h,cpp}` to `aibox.pro` and `tests/aibox_tests.pro`.
  - Runs headless commands under `QCoreApplication` (with `QT_QPA_PLATFORMTHEME` unset) so CLI works in plain/SSH terminals without X11, Wayland, or GTK initialization errors.
  - Added subcommands: `enter <env>` (runs GUI pre-steps then replaces process via `execvp("incus", ...)` for clean TTY pass-through), `exec <env> -- <cmd...>` (forwards command exit code), `start <env>`, `stop <env>`, `snapshot <env> [name]`, `snapshots <env> [--json]`, `restore <env> <snap> [--system-only|--workspace-only] [--yes]`, `diff <env> [snap] [--json]`, and `help [cmd]`, alongside existing `list [--json]` and `check [--fix] [--json]`.
  - Added global `--project <dir>` option (selecting the `<dir>/.aibox` directory, matching GUI defaults) and exit code mapping (`0` ok / command exit code, `1` failure, `2` usage error, `3` `task.pid` lock active, `4` env not found or template).
- **Shared Backend Refactoring (`src/cpp/backend.{h,cpp}`)**:
  - Added `Backend::PathMode::ProjectDir` constructor and `Backend::resolveProjectAiboxDir`, `refreshSync`, `isTaskLockActive`, `acquireCliTaskLock` / `releaseCliTaskLock` (enforced in `runShellTask` too), and shared script/diff helpers (`prepareEnvironmentScript`, `startEnvironmentScript`, `stopEnvironmentScript`, `enterIncusExecArgs`, `buildWorkspaceDiffArgs`, `processWorkspaceDiffOutput`) so GUI and CLI never duplicate shell scripts.
- **Tests (`tests/aibox_tests.cpp`)**:
  - Added `cliParsesAllSubcommandsAndFlags`, `cliProjectResolutionAndLockCheck`, and `cliExecAndExitCodesWithStubIncus` (52 passed, 0 failed).

### Iteration 18 — Roadmap Phase 5: S2 Change Review (`V`)
- **Workspace Change Review (`V`)** (`src/cpp/backend.{h,cpp}`):
  - Added `diffExcludes` (persisted in `config.json`, defaulting to `.git/`, `node_modules/`, `target/`, `.venv/`, `__pycache__/`, `build/`), `diffLoading`, `diffEntries`, `diffSummary`, `selectedDiffText`, and `selectedDiffInfo`.
  - Added `loadWorkspaceDiff(envName, snapName)` running `rsync -a -n --delete --itemize-changes --out-format='%i %l %n'` asynchronously with a 30s timeout and 5000-entry cap (`truncated` flag).
  - Added `loadFileDiff(envName, snapName, relPath, status)` validating safe relative paths, skipping files over 512 KB and binary files (NUL byte in first 8192 bytes), handling symlinks, running `diff -u --label snapshot --label current`, and capping output at 2000 lines.
  - Added `restoreSingleFile(envName, snapName, relPath)` copying the selected file or symlink back from `<workspaceBase>/.snapshots/<env>/<snapName>/<relPath>`, logging `"success"` in Operation History, and refreshing the diff list.
- **UI & i18n** (`src/qml/Main.qml`, `src/i18n/da.json`):
  - Added `changeReviewVisible` modal (`V` shortcut, `?` help overlay entry, **Changes** button on workspace/paired snapshot rows, snapshot selector strip, editable exclude rules, split-pane file list + monospace unified diff viewer + **Restore this file** action).
  - Added Danish translations in `src/i18n/da.json`.
- **Tests** (`tests/aibox_tests.cpp`):
  - Added `parseRsyncItemizeHandlesFixturesAndCap`, `diffExcludesBinaryCheckAndLineCapping`, and `realRsyncDetectsAddedModifiedDeletedAndHonorsExcludes` (49 passed, 0 failed).

### Iteration 17 — Roadmap Phase 5: S0 Btrfs Spike & S1 Workspace Snapshots
* **S0 — Host Btrfs Permission Spike**:
  * Verified on `7.2.15-1-omarchy` (`/home` Btrfs without `user_subvol_rm_allowed`): `btrfs subvolume create` and `btrfs subvolume snapshot -r` succeed as unprivileged user; `btrfs subvolume delete` fails with `EPERM`, while `btrfs property set -ts <snap> ro false && rm -rf <snap>` removes subvolumes cleanly when ACLs permit (falling back to printing `sudo btrfs subvolume delete` otherwise).
  * Verified container writes under `shift=true` inherit `user:<host>:rwx` default ACLs and stopped-container workspace swaps work cleanly.
  * Added check #7 (`workspace_subvol_rm`) to `aibox check` suggesting `user_subvol_rm_allowed` when the workspace Btrfs mount lacks it.
* **S1 — Paired `/workspace` Btrfs Subvolume Snapshots (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * New, cloned, and imported environments automatically create `/workspace` as a Btrfs subvolume when hosted on Btrfs (`stat -f -c %T` == `btrfs`), falling back to plain directories on non-Btrfs filesystems.
  * Added **Convert to Subvolume** and **Delete `.pre-subvol`** actions for existing plain-directory workspaces on Btrfs.
  * Manual snapshots (`P`) and auto-snapshots before Enter/Start now take paired read-only workspace snapshots under `<workspaceBase>/.snapshots/<env>/<snapName>` (non-fatal warning logged to Operation History on failure), enforce `user.aibox.wssnap` (`WS: ON/OFF`), and prune/delete both halves together.
  * Added the **Restore Snapshot** confirmation dialog offering **Both (System + Workspace)**, **System only**, and **Workspace only**, taking an automatic `pre-restore-<epoch>` safety snapshot and stopping running environments before swapping `/workspace`.
  * Snapshot list rows show a monochrome `W` badge, combined system + workspace sizes, and a **Workspace-only snapshots** (`WS ONLY`) section for safety/orphan snapshots; wiping with workspace deletion removes `.snapshots/<env>/`.
* **Tests & Localization (`tests/aibox_tests.cpp`, `src/i18n/da.json`)**: Added 3 S1 unit test suites and updated health check tests for `workspace_subvol_rm` (46 total tests passing); added Danish translations for all new UI strings.

### Iteration 16 — Roadmap Phase 4: Resilience (Environment Export/Import & `aibox check --fix`)
* **R1 — Environment Export & Import (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added full instance archive export (`incus export <name> <file>.tar.gz --compression gzip`) and optional separate host `/workspace` archive (`tar -czf ...-workspace.tar.gz`) stored under `<osStoragePath>/backups/`.
  * Added pre-flight disk-space estimation and verification (`checkExportSpace`, `hasSufficientDiskSpace`, `QStorageInfo` with 100 MiB safety margin) before starting export tasks.
  * Added `importEnvironment` (`incus import` to a new name, automatic `user.aibox.template` unset, target workspace binding, and optional workspace tarball extraction) and `deleteBackup`.
  * Added the **Backups (`B`)** header action and modal with archive scanner, workspace inclusion toggle, size/free-space preview, external archive `FileDialog`, and progress/cancel background task execution.
* **R2 — Host Health Diagnostics & Safe Auto-Repair (`src/cpp/backend.{h,cpp}`, `src/cpp/main.cpp`)**:
  * Refactored `aibox check` into 6 modular checks (`groups`, `socket_acl`, `incus_daemon`, `bridge_incusbr0`, `ai_gui_profile`, `ufw_rules` reading `/etc/ufw/user.rules`), supporting both human-readable output and `--json` while preserving `aibox list` unchanged.
  * Added `aibox check --fix` to automatically repair non-root issues (creating `incusbr0`, creating/repairing `ai-gui` nesting/`gpu`/`kvm` devices when the Incus daemon is reachable) and print exact `sudo` remediation commands for privileged fixes.
* **Tests & Localization (`tests/aibox_tests.cpp`, `src/i18n/da.json`)**: Added 6 unit tests covering disk-space safety margins, backup archive pairing, stubbed `incus` export/import round-trip scripts with workspace archives, healthy host stub checks, non-root `--fix` repairs, and root command hints; updated Danish translations and `?` shortcuts overlay.

### Iteration 15 — Roadmap Phase 3: Daily Workflow (Ports, Extra Mounts, Live Quotas, & Provisioning)
* **W1 — Port Forwarding (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added Incus `proxy` device management bound strictly to `127.0.0.1` (`fwd-<hostPort>`), host port conflict checking via `QTcpServer` (`isHostPortAvailable`), parsed `portForwards` from `incus list --format=json`, and added the **Ports** modal with **Open** (`xdg-open http://127.0.0.1:<hostPort>`) and **Remove**.
* **W2 — Read-Only Extra Mounts (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added extra host folder mounts under `/mnt/<name>` (`mnt-<name>`, `readonly=true` by default, `shift=true` with fallback) parsed as `extraMounts` in `parseIncusListJson`.
  * Enforced `validateExtraMountPath` blocking `/`, `/etc`, `/home`, `$HOME`, system prefixes, `.ssh`, `.gnupg`, `.aws`, `.kube`, `.docker`, `.aibox`, and AIBox's config/state directories; read-write mounts require an explicit second confirmation toggle (`confirmReadWrite`).
* **W3 — Live Resource Editing (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added `updateEnvironmentResources` (`E` shortcut & **Quotas** button) to edit CPU cores, RAM limit, disk quota, container `limits.processes`, and `root` I/O bandwidth (`limits.read`/`write`) on existing environments, with a disk-shrink guard preventing resizing below current `diskUsageBytes` and a VM restart note.
* **W4 — Provisioning Presets (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added selectable **Provisioning Presets** (`Dev Essentials`, `Node.js LTS`, `Python 3`, `Rust`) in **Create Environment** for Debian/Ubuntu (`apt`) and Arch (`pacman`), executed non-fatally via `incus exec` after boot and customizable under `<configDir>/provision/`.
* **Tests & Localization (`tests/aibox_tests.cpp`, `src/i18n/da.json`)**: Added 5 unit tests covering port validation & loopback socket conflict detection, extra mount path deny-list & RW confirmation, live resource script & byte-size parsing, non-fatal provisioning bundle execution, and `parseIncusListJson` extraction of `portForwards`/`extraMounts`; updated Danish translations and `?` shortcuts overlay.

### Iteration 14 — Roadmap Phase 2: Guardrails & Visibility
* **Disk & Resource Watchdog + Snapshot Sizes (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Evaluated per-environment disk thresholds (`watchdog.diskWarn` default `90%`, `watchdog.diskCritical` default `97%`) and sustained CPU/RAM high streaks inside the 4-second `refresh()` loop with a 5-point hysteresis/debounce state machine (`evaluateWatchdog`) so `notify-send` alerts fire once per escalation.
  * Added opt-in critical disk auto-stop (`watchdog.autoStopOnCritical`, per-environment override via `user.aibox.autostop` and `Auto-stop: ON/OFF` toggle), highlighted Disk Usage cards in amber/red on warning/critical levels, and added Watchdog controls to **Configuration → Safety**.
  * Lazily fetches snapshot disk consumption via `/1.0/instances/<name>/snapshots?recursion=1` (`parseSnapshotSizesJson`) for the selected environment and displays each snapshot's size in the rollback list when available.
* **Runaway Limits (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added **Process Limit** (`limits.processes`, containers only, skipped for `--vm` presets) and **Disk I/O Limit** (`limits.read` / `limits.write` on `root`) selectors in the **Create Environment** dialog, validation helpers (`isValidProcessLimit`, `isValidIoLimit`), and Inspector limit badges (`Pids ... · I/O ...`).
* **Operation History (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Recorded every detached background task (`checkBackgroundTask`, `attachExistingTask`, `cancelTask`) as individual `<id>.json` metadata + tail-capped `200 KB` `<id>.log` files under `<stateDir>/history/` (keeping the newest 50 operations).
  * Added the **History** header button (`H` shortcut, showing failed count badge) and the **Operation History** viewer modal with `OK` / `FAILED` / `CANCELLED` badges, full scrollable task logs, and **Clear History**.
* **Egress Log (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Implemented per-environment kernel bridge ACL egress logging (`aibox-log-<name>` for online mode and `state=logged` rules for allowlist mode), **Record: ON/OFF** toggle (`user.aibox.egresslog`), and **Egress Log** viewer parsing `journalctl -k` (`parseKernelEgressLogs`) aggregated by `(dstIp, proto, port)` with hit counts, last-seen timestamps, and one-click **+ Allow**.
* **Tests & Localization (`tests/aibox_tests.cpp`, `src/i18n/da.json`)**: Added 5 unit tests covering watchdog hysteresis/auto-stop, snapshot sizes & watchdog config, container vs VM runaway limits, egress ACL scripts & kernel log parsing, and operation history truncation/persistence; updated Danish translations and shortcuts overlay (`?`).

### Iteration 13 — Roadmap Phase 1: Auto-Snapshots, Clone & Templates, & Network Control
* **Auto-Snapshots & Retention (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added automatic `auto-<timestamp>` Btrfs snapshots before **Enter OS Terminal** and **Start OS** with a 5-minute minimum interval (`shouldCreateAutoSnapshot`) and automatic pruning of older `auto-` snapshots while keeping manual snapshots intact (`autoSnapshotsToPrune`).
  * Enabled by default (keeping the last 5 auto-snapshots); configurable globally in **Configuration → Safety** (`autoSnapshotEnabled`, `autoSnapshotKeep` in `config.json`) and overridden per environment via `user.aibox.autosnap` (`Auto: ON` / `Auto: OFF` toggle).
  * Snapshot entries prefixed with `auto-` display a monochrome `AUTO` tag in the rollback list.
* **Clone & Reusable Templates (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`)**:
  * Added `cloneEnvironment` (`D` shortcut & **Clone** dialog) using `incus copy --stateless`, creating an isolated host workspace path, unsetting template flags, applying optional quotas, and isolating/copying network ACL configuration.
  * Added **Template** toggle (`T` shortcut & `user.aibox.template=true`) to mark stopped environments as reusable templates with a `TEMPLATE` badge, disabling direct start/enter actions and adding a **Fresh OS / From Template** mode selector in the **Create Environment** dialog.
* **Per-Environment Network Control (`src/cpp/backend.{h,cpp}`, `src/qml/Main.qml`, `aibox.pro`)**:
  * Added `Online`, `Allowlist`, and `Offline` modes plus a one-click **Kill Network / Restore Online** action (`K` shortcut) persisted via `user.aibox.netmode` and `user.aibox.netallow`.
  * `Offline` detaches `eth0` (`type=none`) live while keeping `/workspace` functional; `Allowlist` resolves allowed domains to public IPv4 CIDRs (filtering private/reserved DNS responses against DNS rebinding) and applies a per-instance `aibox-<name>` Incus Network ACL (`security.acls.default.egress.action=drop`), refreshing IPs on start and via **Refresh IPs**, and cleaning up the ACL on wipe.
* **Tests & Localization (`tests/aibox_tests.cpp`, `src/i18n/da.json`)**: Added 5 new unit tests covering auto-snapshot persistence, pruning/interval rules, template/network JSON parsing, clone script workspace isolation, and allowlist DNS-rebinding protection; updated Danish translations and keyboard shortcuts overlay (`?`).

### Iteration 12 — Task Manager Resource Cards, Per-Core CPU View, & Right-Aligned Actions
* **Shared Workspace & Snapshot Right-Aligned Actions (`src/qml/Main.qml`)**: Moved the **Open Shared Folder** (`F`) button into the right side of the **Shared Workspace** box beside the host ⟷ `/workspace` path, and anchored the **Snapshot label** input + **+ Save Snapshot** (`P`) button to the right edge of the Btrfs Snapshots header.
* **Task Manager Resource Monitor Cards (`src/cpp/backend.h`, `src/cpp/backend.cpp`, `src/qml/Main.qml`)**:
  * **Disk Usage**: Extracts `state.disk.root.usage` and `state.disk.root.total` (alongside the configured quota) from `incus list --format=json` to display live disk consumption (`<used> / <quota>`), usage percentage badge, and progress bar.
  * **Memory Usage**: Calculates memory usage percentage against `limits.memory` / `state.memory.total` and displays a live utilization badge and progress bar alongside `<used> / <limit>`.
  * **Per-Core CPU Usage**: Samples container/VM `state.cpu.usage` nanosecond counters across refresh intervals and `/proc/stat` core weights to render individual per-core percentage labels (`C1`, `C2`, `C3`, ...) and mini utilization bars inside the **CPU Usage** card.
  * **Network Status**: Enhances the **IPv4 Address** card with an `ONLINE` / `OFFLINE` status indicator and connection bar.
* **Unit Tests & Localization (`tests/aibox_tests.cpp`, `src/i18n/da.json`)**: Extended `parseIncusJsonExtractsSpecsAndSnapshots` to verify disk usage, memory percentage, CPU delta percentage, and `cpuCorePercents` list generation, and added translation keys for the new resource monitor labels.

### Iteration 11 — Create Environment Script Quoting Fix
* **Preset & Quota Arguments (`src/cpp/backend.cpp`, `src/cpp/backend.h`)**: The generated `task.sh` used to assign the preset flags and quota arguments unquoted (`PROFILE_FLAGS=-p default -p ai-gui`), so bash tried to run `default` as a command and the creation aborted with `line 11: default: command not found`. The script now stores both as properly quoted bash arrays (`PROFILE_ARGS=(...)`, `QUOTA_ARGS=(...)`) that are expanded as `${PROFILE_ARGS[*]}` / `${QUOTA_ARGS[*]}` when calling `incus launch`, and the quota values are no longer double-quoted into the Incus argument. The script builder was extracted into the testable `Backend::createEnvironmentScript()` plus the `shellArrayWords()` helper.
* **ACL user fallback**: `setfacl` now uses `${SUDO_USER:-${USER:-$(id -un)}}` so the workspace ACL step cannot fail under `set -u` when `$USER` is unset.
* **Regression Test (`tests/aibox_tests.cpp`)**: New `createEnvironmentScriptPassesPresetFlagsAsArguments` test runs the generated script against stub `incus`/`script`/`sleep` binaries and asserts the launch arguments arrive as separate `-p default -p ai-gui -c limits.cpu=4 -c limits.memory=6GiB -d root,size=60GiB` tokens.

### Iteration 10 — Repository Maintenance & Clean Setup/Installation
* **Repository Cleanup**: Removed unused root screenshot files (`config.png`, `first-run.png`), legacy `~/.local/bin/ai-box` helper script, and stale translation keys from `src/i18n/da.json` while adding the missing `%n OS entries` plural form to `src/i18n/en.json`.
* **Single-Pass Clean Installer (`bin/install` & `pkgbuild/PKGBUILD`)**: Removed the duplicate `./bin/build` invocation before `makepkg` in `bin/install`, added `-c` (`--clean`) to automatically clean up `pkgbuild/pkg/` and `pkgbuild/src/` after installation, and declared explicit runtime/build dependencies (`acl`, `util-linux`, `qt6-base`) in `PKGBUILD`.
* **Idempotent Host Setup & Uninstaller (`bin/setup-system` & `bin/uninstall`)**: Ensured all `incus` initialization commands in `bin/setup-system` run via `sudo` so first-time setup succeeds before user group re-login, and updated `bin/uninstall --full` to also clean up `incusbr0` UFW firewall rules.

### Iteration 9 — Project-Local Environment & Data Defaults
* **Unified Installer**: Use `./bin/install` as the standard operation to build and install the Arch package.
* **Project-Local Data**: Defaults now place workspaces, OS image copies, configuration, and detached task state under `<project>/.aibox/`, anchored to the process working directory. `.aibox/` is gitignored to prevent environment data and large OS image caches from entering version control.
* **First-Run Welcome**: Retains its focused single **Continue** button; data defaults are project-local when AIBox is launched from the project directory.

### Iteration 8 — Simplified Welcome & AIBox-Prefixed Storage Defaults
* **First-Run Welcome**: Removed the workspace-location instructions, path field, browse button, default action, and footer from the welcome screen. It now presents a single **Continue** button.
* **AIBox Storage Defaults**: At that time, new installations defaulted to `~/AIBox/workspaces` and `~/AIBox/os-images`.

### Iteration 7 — Configuration Menu, First-Run Workspace Setup, Editable OS Catalog & Create Options
* **First-Run Workspace Dialog**: On the first launch (no configuration file yet), AIBox shows a focused welcome modal to choose the shared workspace location. Leaving the field empty or pressing **Use Default & Continue** keeps the current default (`~/AIBox/workspaces`). Completion is persisted in `<project>/.aibox/config.json` by default.
* **Modern Configuration Menu (`3` / monochrome sliders button)**:
  * **Storage & Locations**: change the workspace folder and the OS image storage folder, with native folder pickers, default/reset actions, and validation. Existing environments keep their original workspace path because the actual path is read back from each Incus workspace device.
  * **OS Catalog**: add, edit, and remove distributions (ID, image alias, display name, badge, description) with duplicate/format validation and a restore-defaults action. Cached image files are preserved when an entry is removed.
  * **Create Options**: edit capability preset titles/subtitles and the comma-separated disk quota, RAM limit, and CPU core choices used by the creation dialog. Defaults automatically fall back when an edited option disappears.
* **Editable OS Image Storage**: Downloads were exported to `~/ai-os-images` (configurable) as Incus metadata/rootfs files. If the local Incus image is missing, both downloads and new environments import the saved copy instead of re-downloading.
* **Monochrome Omarchy-Style UI**: Replaced emoji iconography with a one-color QML `SlidersIcon`; the Configuration menu uses a clean sidebar, flat cards, and the active Omarchy accent.
* **Backend & Tests**: Added JSON configuration load/save with `QSaveFile`, dynamic catalog builders, 7 new offscreen tests (20 total), and new keyboard shortcut help entry.

### Iteration 6 — Mandatory System Update Rule for AI Agents & Clean Package Rebuild
* **Agent Guidelines & Permanent Rules ([AGENTS.md](AGENTS.md))**: Added workspace rules and global rules enforcing that any AI agent adding a feature, modifying the UI, or fixing bugs must build (`./bin/build`), test (`./bin/test`), build the Arch package (`makepkg -f`), and update the system (`./bin/install`) so the device is always up to date.
* **Symlink Interoperability**: Created `GEMINI.md` and `CLAUDE.md` symlinks pointing to `AGENTS.md` for cross-tool compatibility.
* **Full Rebuild & Test Verification**: Clean recompiled `build/aibox`, verified all 13 offscreen Qt tests passed, and prepared the Arch Linux package in `pkgbuild/`.

### Iteration 5 — Visual Polish, Status Alignment, Dynamic OS Theme Accent for Start OS, & Uniform Button Metrics
* **Inspector Title & Status Alignment**: Fixed layout calculation issue where the status badge squished and overlapped long environment titles. Given explicit preferred dimensions (`Layout.preferredWidth`, `Layout.preferredHeight: 22`), 12px horizontal separation, and an active status dot indicator.
* **Start OS & Stop OS Lifecycle Color System**:
  * **Start OS** now dynamically renders using the current active Omarchy theme accent (`theme.accent`), matching the exact visual style of the **Wipe OS** button (subtle tinted background using `Qt.rgba()`, 1px theme accent border, theme accent text, and tinted shortcut badge) instead of a hardcoded static green. When the desktop theme changes via `omarchy theme`, the button color adapts live.
  * **Stop OS** renders in prominent dark-red (`theme.red` tinted background and border, red text and shortcut badge) matching the **Wipe OS** button when the environment is running.
* **Top-Right Primary Action**: Positioned the **Enter OS Terminal** button in the top-right corner of the inspector pane with a flex spacer (`Item { Layout.fillWidth: true }`).
* **Strict Button Metrics & Spacing**:
  * Enforced a uniform height of `34px` across all action buttons, search/command inputs, and the segmented tab switcher.
  * Enforced uniform `10px` spacing across button rows and toolbars.
  * Added `minWidth` constraints across action button categories to eliminate visual jumping during state toggles.

### Iteration 4 — Full English Standardization
* Standardized all project documentation ([README.md](README.md), [CATALOG.md](CATALOG.md)), helper scripts ([bin/setup-system](bin/setup-system), [bin/uninstall](bin/uninstall), `~/.local/bin/ai-box`)), desktop metadata, and UI catalogs to English.

### Iteration 3 — Professional UI Refinement, Live Progress, Cancellation, & Background Persistence (Commit `4500970`)
* **Custom Flat Inputs (`FlatInput`)**: Replaced Qt Material's notched floating-label `TextField` with a sleek 1px-bordered dark input component and static labels.
* **Typography Overhaul**: Removed heavy bold text across buttons and cards; paired **`Adwaita Sans`** (`Normal` / `Medium`) for UI labels with **`JetBrainsMono Nerd Font`** for technical specs (disk/RAM quotas, IPv4 addresses, container names, and keybinding hints).
* **Refined Selector Cards**: Replaced bright solid-fill selection blocks with subtle accent-tinted dark cards (`#192136`), `1px` accent borders, and indicator dots.
* **Real-Time Progress & Log Stream**: Wrapped `incus image copy` and `incus launch` in a pseudo-terminal (`script -q -e -c`) to stream live percentage progress (`0%–100%`), stage indicators (*Step 1/4* to *Step 4/4*), and terminal output lines.
* **Task Cancellation & Concurrent Creation Lock**:
  * Added a **Cancel** button that terminates the active process group (`SIGTERM`/`SIGKILL`) and cleans up partially created containers/folders.
  * Locked all creation buttons and shortcuts while an operation is running (`backend.busy`).
* **Detached Background Execution & Auto Re-attachment**:
  * Tasks ran in an independent session (`setsid`) with state persisted in `~/.cache/aibox/`.
  * Closing the GUI window during environment creation does not interrupt the task; it sends a desktop notification (`notify-send`) when done and automatically re-attaches to the live progress bar if AIBox is reopened while still running.

### Iteration 2 — Native Omarchy GUI Application `AIBox` (Commit `80e4505`)
* Built the native C++17 & Qt Quick 6 desktop app in `~/Program/aibox`.
* Implemented master-detail environment inspector, 1-click terminal launch (`Space`), shared folder opener (`F`), 1-second Btrfs snapshots (`P`), headless Xvfb test runner, and 1-second OS wipe (`Delete`).
* Added an 8-distro OS catalog with one-tap local image caching.
* Packaged with `PKGBUILD` and installed into the Omarchy App Launcher (`Super + Space`).

### Iteration 1 — Base Incus Infrastructure & `ai-box` CLI
* Installed and configured Incus with a Btrfs storage pool and disk quotas enabled.
* Configured `incusbr0` bridge networking and UFW firewall rules.
* Created the `ai-gui` profile for Intel Iris Xe GPU (`/dev/dri`) and KVM (`/dev/kvm`) passthrough.
* Created the interactive CLI wrapper at `~/.local/bin/ai-box`.
