# AIBox — Developer and AI Agent Guidelines

AIBox is a native Qt Quick desktop application that manages isolated Linux
environments (Incus containers and virtual machines) on Omarchy and Arch Linux.
This file is the contract for every human or AI agent that changes the codebase.
`CLAUDE.md` and `GEMINI.md` are symlinks to this file, so keep one source of
truth.

## Verification workflow

AIBox uses targeted verification by default. Every feature, UI change, behaviour
change, bug fix, or test session must add or update the tests that cover the
change and run **only those tests**. The full workspace suite is run **only when
the user explicitly asks for it** (for example "run the full test suite" or
"test semuanya"); never run it automatically at the end of a session or batch.

### Default: targeted verification (every change)

1. Format and lint the touched crate(s):

   ```bash
   cargo fmt --all --check
   cargo clippy -p aibox-core --all-targets -- -D warnings
   cargo clippy -p aibox-app --all-targets -- -D warnings
   ```

   Use `--workspace` only when the change crosses crate boundaries.

2. Add or update the tests that cover the change. A feature or behaviour change
   without a related test is not finished.

3. Run only the tests that cover the change. Prefer `bin/check` so only the
   integration binaries or unit-test module selected explicitly are built,
   even when `--test NAME` is repeated to batch several targets:

   ```bash
   ./bin/check -p aibox-core --test backup_integrity
   ./bin/check -p aibox-core --lib config::manifest
   QT_QPA_PLATFORM=offscreen ./bin/check -p aibox-app --test qml_interactions

   # During editing, defer lint to the final run instead of paying for it on
   # every test iteration:
   ./bin/check -p aibox-core --test backup_integrity --no-lint
   ```

   `bin/check` runs fmt and the touched crate's clippy by default, uses nextest
   when installed, and falls back to `cargo test`. Repeating `--test NAME`
   builds all selected targets once; it never selects the whole workspace.
   Equivalent direct Cargo commands remain valid.

   Run `--test golden` only when the change affects golden output, and run the
   visual/QML matrix only when the change touches UI or theme. Do **not** run
   `./bin/test` or `./bin/install` unless the user asked for full verification.

   For coverage work, inspect an existing report before choosing targets:
   `./bin/coverage -p aibox-core --gaps --limit 20`. Add `--lines` only when
   locating exact branches. Reuse the report while editing; measure coverage
   once at the end of the session rather than after every test run.

4. Update documentation in the same change:

   - Add a changelog entry in [CATALOG.md](CATALOG.md).
   - Update [README.md](README.md) when a feature, shortcut, dependency, or
     option changes.

5. Report exactly which tests ran. If the full suite was not run (the normal
   case), say so explicitly.

### Full verification (only on explicit user request)

When the user asks for the full suite, run:

1. `./bin/install`
2. `./bin/test`
3. `./bin/test --nextest` when `cargo-nextest` is installed.
4. `./bin/coverage` (and `./bin/coverage -p aibox-app` when app Rust changed).
5. UI/theme changes: `theme_visual_diff -- --ignored`, `qml_lint`, and
   `theme_matrix`.

Fix every failure before reporting completion. If a failure is outside the
scope of the request, record it in `temp/NOTES.md` and fix it in a dedicated
change; never leave the full verification red.

`./bin/build` remains the compile-only fast loop. `./bin/install` and
`./bin/test` are on-demand verification steps, not per-change steps.

## Repository layout

```
rust/
  Cargo.toml              Cargo workspace (aibox-core, aibox-app)
  fuzz/                   Standalone nightly cargo-fuzz workspace (never a member)
  crates/
    aibox-core/           pure Rust core (logic, CLI, Engine, unit & golden tests)
    aibox-app/            cxx-qt binary crate (QObjects, cpp/ shims, QML smoke tests)
bin/                      build, check, install, test, coverage and system scripts
pkgbuild/                 PKGBUILD, desktop entry, icon for the Arch package
src/qml/                  QML user interface, Main.qml is the window shell
src/qml/components/       reusable QML controls (buttons, inputs, modal header)
src/qml/dialogs/          modal overlays (create, clone, wipe, history, secrets)
src/qml/panels/           layout sections (header, banner, content, settings)
src/i18n/                 English translation catalog (en.json)
src/resources.qrc         Qt resource manifest for QML and catalogs
```

Key entry points:

- `rust/crates/aibox-app/src/main.rs` & `lib.rs`: process entry point.
  Dispatches `--redact-session` and headless CLI invocations in Rust, and calls
  `aibox_gui_main` in `rust/crates/aibox-app/cpp/main.cpp` for the QML GUI.
- `rust/crates/aibox-core/src/`: pure Rust application logic split by domain
  (`util`, `process`, `config`, `theme`, `i18n`, `secrets`, `session`,
  `history`, `snapshot`, `workspace`, `network`, `display`, `backup`, `health`,
  `provision`, `services`, `incus`, `task`, `engine`, `cli`).
- `rust/crates/aibox-app/src/qt_backend*.rs`: `cxx-qt` `Backend` QObject
  wrapping `Engine` and GUI state, split by feature module.
- `rust/crates/aibox-app/src/qt_theme.rs` & `qt_translator.rs`: `cxx-qt`
  `Theme` and `TranslatorState` QObjects with live file watching.
- `rust/crates/aibox-app/cpp/shim/`: tiny C++ shims that `cxx-qt` cannot
  express directly (`TranslatorShim`, clipboard, QML context helpers, offscreen
  test helpers).
- `src/qml/Main.qml`: application window, state properties, shortcuts, and the
  composition of the extracted QML files.
- `src/qml/components/`, `src/qml/dialogs/`, `src/qml/panels/`: reusable
  controls, modal overlays, and layout sections. Extracted files receive the
  window with an `app` property instead of referencing the `win` id.
- `rust/crates/aibox-core/tests/golden.rs` & `rust/crates/aibox-app/tests/`:
  golden replay, `Backend` QObject integration tests, and the offscreen QML
  smoke test, run by `./bin/test`.

When you add a Rust source file, declare it with `mod` in its crate, and
register any new `#[cxx_qt::bridge]` file in `rust/crates/aibox-app/build.rs`.
When you add or move a QML file, register it in `src/resources.qrc` with an
alias that matches its import path.

## Architecture notes

- Framework: Rust (edition 2021, MSRV 1.100) + `cxx-qt` + Qt Quick 6, built
  with Cargo. No qmake and no CMake.
- Isolation: Incus system containers and VMs, Btrfs quotas, KVM
  (`/dev/kvm`), and Intel Iris Xe GPU passthrough (`/dev/dri`).
- Progress streaming: long operations run under a pseudo-terminal
  (`script -q -e -c`) and report staged progress to QML.
- Background tasks: detached sessions (`setsid`) with a PID/task lock, so the
  GUI can restart and reattach to a running operation.
- Configuration and state live under the project `.aibox/` directory or the
  configured system path, never inside the repository history.
- Secrets are stored on the host (`~/.config/aibox/secrets.json`, mode `0600`)
  and injected only at execution time. Never write secret values to logs,
  workspaces, snapshots, or fixtures.

## Code style

- Rust: `rustfmt` defaults (`cargo fmt`), `cargo clippy --all-targets -- -D warnings`,
  no `unwrap()` or `expect()` on external input (files, processes, user input),
  `thiserror` for typed errors. Comments explain why, not what.
- QML: 4-space indent, one property per line, `id` first, bindings over
  assignments. Reusable controls belong in `src/qml/components`. Never hardcode
  colours, font families, font sizes, spacing, radii or control heights: use
  `Style.qml`, the design-token singleton. Dialogs build on `ModalDialog` and
  only declare their own content. Pass the window reference only when a control
  needs window functions, not just colours or fonts.
- Every new user-visible string uses `qsTr()` and is added to
  `src/i18n/en.json`.
- Comments explain why, not what. Keep them short and in English.

### Naming, prefixes, and domain glossary

- **Rust casing**: `snake_case` for files, modules, functions, and variables;
  `UpperCamelCase` for types and enum variants; `SCREAMING_SNAKE_CASE` for
  constants. Acronyms in types use single-word casing (`Url`, `Vm`, `Os`, `Io`,
  `Dbus`, `Ssh`, `Acl`).
- **QML casing**: `PascalCase` for component filenames; `camelCase` for `id`,
  properties, and functions.
- **No unclear abbreviations**: avoid `_s` suffixes (`name_s`), `ws`, `bdir`,
  `res`, `val`, `cfg`, `proc`, `tmpl`/`tpl`, `cur`, `hist`, `sess`. Idiomatic
  short names (`i`, `err`, `id`) are fine.
- **Booleans, collections, and units**: internal booleans start with `is_`,
  `has_`, `can_`, or `should_`. Collections use plural nouns. Numeric values
  with units include the unit suffix (`_bytes`, `_secs`, `_ms`, `_minutes`,
  `_days`, `_percent`, `_count`); arbitrary size strings use `_spec` (such as
  `ram_limit_spec`, `disk_quota_spec`), not `_gib`. Replace magic numbers and
  strings with named constants.
- **Preserved external contracts**: when renaming internal Rust fields on
  `Serialize`/`Deserialize` types, preserve the wire key with
  `#[serde(rename = "...")]`. Never rename QML `cxx_name`, `qproperty`,
  signals, invokables, `QVariant`/JSON keys, `user.aibox.*`, `AIBOX_*`, or
  systemd unit names.
- **Function prefixes (one level of abstraction, side effects visible)**:
  - `prepare_`: validates inputs and business rules and builds a ready-to-run
    plan (`Result<*Plan, *Error>`); never executes external commands.
  - `build_`: pure in-memory assembly of shell scripts, snippets, CLI args, or
    plans (`_script`, `_snippet`, `_args`, `_command`, `_plan`).
  - `render_`: pure formatting of templates or structured text (TOML, systemd).
  - `format_`: pure conversion of values/commands into display strings.
  - `parse_`: pure parsing of raw text, JSON, or command output.
  - `validate_`: pure domain/format check returning cleaned value or `Err`.
  - `sanitize_`: pure normalization without failing.
  - `detect_`: read-only host/OS observation (sockets, devices, btrfs, UID).
  - `resolve_`: read-only mapping to canonical paths, catalog entries, or DNS.
  - `load_` / `save_`: read / atomic write disk I/O.
  - `apply_`: direct in-memory mutation of a target struct.
  - `reconcile_` / `cleanup_` / `prune_`: real OS/disk state mutations.
  - `is_` / `has_` / `can_` / `should_`: pure boolean predicates.
- **Domain glossary (one concept, one term)**:
  - `Environment`: an AIBox-managed isolated system (container or VM); prefer
    `environment` over `instance`, `box`, `guest`, or `machine` in domain code.
  - `Instance` (`RawIncusInstance`): raw Incus CLI/JSON object before domain
    mapping (kept only in Incus wire/adapter code and locked keys).
  - `EnvironmentKind` (`Container` / `Vm`, `is_vm`): virtualization kind.
  - `Template` (`is_template`): stopped `Environment` marked reusable for CoW
    cloning.
  - `OsCatalogEntry` / `OsImage` (`os_id`, `image_alias`): catalog entry or
    cached image (distinct from a running `Environment`).
  - `Preset` (`preset_id`): capability and profile bundle.
  - `Workspace` (`host_workspace_path`, `container_workspace_path`): shared
    project directory mounted at `/home/workspace`.
  - `SessionBridge`: combined host-to-environment desktop, audio, appearance,
    D-Bus, and extra-device integration.
  - `LoginUser`: optional non-root default user inside an environment.
  - `GlobalSecret` / `EnvironmentSecret`: host-stored secret vs per-environment
    secret.
  - `SystemSnapshot` / `WorkspaceSnapshot`: Incus rootfs snapshot vs Btrfs
    `.snapshots/<name>` subvolume snapshot.
  - `BackupArchive`: exported `.tar.gz` bundle containing system + workspace.

## Omarchy design conventions

- No emoji and no coloured gear icons. Use simple monochrome icons that follow
  the Omarchy accent colour (`theme.accent`), such as the `SlidersIcon` QML
  component, drawn from lines and knobs. An icon must stay readable without
  colour.
- Read the accent from `theme.accent`, never hardcode a highlight colour.
- Follow the Hyprland window radius (`theme.radius`) for rounded corners.
- Use `JetBrainsMono Nerd Font` for technical text and `Adwaita Sans` for
  general UI text.
- Keep control metrics uniform: 34 px control height, 10 px gaps.
- Every keyboard shortcut must be listed in the `?` help overlay and in the
  README shortcut table.

## Maintaining the codebase

- Keep files reviewable. One file should not grow past roughly 1500 lines. When
  a file grows past that, split it by feature, not by chance.
- Extend an existing module when the feature belongs to it. Create a new module
  when a feature area has no natural home.
- Prefer one shared helper over duplicated logic. Paths, shell quoting, size
  formatting, and JSON access already exist in the backend helpers; reuse them.
- Keep `Backend` as the only source of truth for state that QML reads. Do not
  add parallel state in QML when a backend property can serve.
- After a refactor, verify behaviour, not just compilation: build, run the test
  suite, and exercise the affected screen.
- Documentation that references file paths must stay accurate. Update the path
  in the same change that moves the file.

## Privacy and personal data

- Never commit a contributor's personal identifiers: real usernames, device or
  host names, home paths (`/home/<name>`, `/Users/<name>`, `C:\Users\<name>`),
  machine-specific project paths, IP addresses, email addresses, or tokens.
- Use neutral placeholders in code, tests, fixtures, docs, and commit messages:
  `/home/user`, `/home/workspace`, `$HOME`, `example-host`, `testuser`,
  `demo`.
- Paste-safe rule: when adapting a local shell transcript or log, replace the
  account and host first; do not commit the transcript raw.
- `rust/crates/aibox-core/tests/privacy_lint.rs` fails the build when a
  non-placeholder home path appears in tracked sources or top-level docs. Extend
  its placeholder list only with clearly generic names.
- A personal identifier that already reached Git history is not removed by a
  forward fix; report it instead of rewriting shared history unasked.

## Definition of done

- The change adds or updates the tests that cover it, and those targeted tests
  pass with no new compiler warnings.
- The full suite is run only when the user explicitly asks; a normal change
  reports which targeted tests ran instead.
- No new compiler warnings and no QML warnings (binding loops, undefined
  references, type errors).
- Changelog and README are updated.
- New shortcuts appear in the help overlay.
- No secrets, local paths, or build artifacts are committed.
