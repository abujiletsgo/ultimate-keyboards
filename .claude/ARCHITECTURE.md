# Ultimate Keyboards: architecture map

Generated: 2026-12-03 | Git: ef221bdf701660a78e1b6c02e63964f9652cc8e3 | Procedure: arch-map skill (system-dependency-and-blast-radius-map)
Regenerate: re-run the arch-map procedure; for one change's blast radius run `code-grep <symbol>` instead of rebuilding this file.
Scope: tracked files at the hash above. Excluded: native/vendor/include (pinned pqrs headers), src-tauri/icons, design/, docs/design, marketing/, archive/.

Index (load only what the task needs):
1. Quick reference: If X changes, update/rerun Y. Read before any edit.
2. Topology (Mermaid). Read for orientation or a cross-layer change.
3. Critical workflows (5). Read before touching remapping, IPC, the Build tab or device bridges.
4. Data lineage. Read before changing a generated file, a store or an on-disk state format.
5. Duplication warnings. Read before changing any IPC field, key name, constant or rule schema.
6. Import graph and fan-in seams. Read before a refactor of src/lib.

## 1. Quick reference: If X changes, update/rerun Y

| Changed | Consumers to check/update | Required command (repo-derived) | Evidence |
|---|---|---|---|
| native/engine/src/lib.rs (Profile, Rule, Engine, key_name_to_usage) | native/service/src/main.rs (validates on apply, runs one Engine per device), native/service-win/src/service.rs + proto.rs (Profile in Request), native/service-win/src/keymap.rs (every engine usage needs an output code), TS mirror src/lib/karabinerGenerator.ts (Rule type), src/lib/nativeRemapping.ts, src/components/KarabinerEditor/typingFeel.ts and tests/templatesCatalog.test.ts (restate engine checks) | `cargo test --locked --manifest-path native/engine/Cargo.toml`; `cargo test --locked --manifest-path native/service/Cargo.toml`; Windows CI `cargo test --locked --manifest-path native/service-win/Cargo.toml -- --nocapture`; `bun test`; person/agent rows HANDS-1..9, B-8, XFER-3 | native/service/Cargo.toml and native/service-win/Cargo.toml path-depend on ../engine; ci.yml native and windows jobs |
| IPC request/response shape (command names status/watch/apply/disable/restart, NativeStatus fields, protocolVersion, 1 MiB cap, newline framing) | Servers: native/service/src/main.rs, native/service-win/src/proto.rs. Clients: src-tauri/src/native_remapping/transport.rs + native_remapping.rs, src/lib/nativeRemapping.ts (checkedStatus rejects unknown states and protocolVersion != 1), src-tauri/src/layer_hud.rs (activeLayers), native/service-win/e2e/run-e2e.ps1, native/packaging/windows/stop-service.ps1 | `cargo test --manifest-path src-tauri/Cargo.toml --lib`; `cargo build --locked --manifest-path native/service/Cargo.toml` then `python3 native/service/tests/ipc_smoke.py native/service/target/debug/ultimate-keyboards-remapper`; `bun test tests/nativeRemapping.test.ts`; Windows CI service tests and e2e step | Four hand-kept copies, no shared schema crate (section 5) |
| Endpoint names: /var/run/com.ultimatekeyboards.remapper.sock, \\.\pipe\ultimatekeyboards-remapper, launchd label com.ultimatekeyboards.remapper | native/service/src/main.rs (SOCKET, lock path), src-tauri/src/native_remapping/transport.rs, native/service-win/src/win/pipe.rs (PIPE_NAME), native/packaging/postinstall, native/packaging/uninstall.sh, scripts/build-native-installer.py (plists, signing requirement), scripts/install-native-preview.sh, src-tauri/src/native_remapping/macos.rs, native/packaging/windows/stop-service.ps1, native/service-win/e2e/run-e2e.ps1 | `python3 -m unittest discover -s native/packaging/tests`; `python3 -m unittest discover -s native/packaging/windows/tests`; `cargo test --manifest-path src-tauri/Cargo.toml --lib` | rg of the literal strings |
| native/service/src/main.rs (macOS helper loop, lease, auth, persist) | native/service/bridge/native.cpp (C ABI uk_*), native/packaging/** (launchd restart), src-tauri/src/native_remapping/macos.rs | CI native job: `cargo test --locked --manifest-path native/service/Cargo.toml`, `cargo build --locked --manifest-path native/service/Cargo.toml`, `native/service/target/debug/ultimate-keyboards-remapper --self-test`, ipc_smoke.py, `python3 native/service/tests/idle_wakeups.py native/service/target/debug/ultimate-keyboards-remapper`, clippy; SLEEP-1/2/3 (`cargo test -q sleep_or_stall` and `cargo test -q -- crash_or_kill clean_exit` in native/service) | ci.yml native job; checks.yaml SLEEP-* |
| native/service/bridge/native.cpp, permission_setup.mm, device_policy.hpp, native/vendor | native/service/build.rs (cc build, c++23, frameworks), main.rs extern "C" block (symbol list must match) | as above, plus `python3 -m unittest discover -s native/service/tests` (HID descriptor fixtures) | build.rs rerun-if-changed=bridge and ../vendor |
| native/service-win/src/** (hook, pipe, guard, service, events) | src-tauri/src/native_remapping/windows.rs (finds/spawns the exe, HKCU Run key), native/packaging/windows/build-installer.sh + tauri.installer.conf.json (externalBin), installer-hooks.nsh, stop-service.ps1 | Windows CI: `cargo test --locked --manifest-path native/service-win/Cargo.toml -- --nocapture`, clippy, `native/packaging/windows/build-installer.sh`, e2e (`bun native/service-win/e2e/make-profile.ts > e2e-profile.json` then run-e2e.ps1); B-7; `scripts/check-windows-ci.sh --wait` | ci.yml windows job |
| src-tauri/src/native_remapping*.rs, src-tauri/src/platform/** | src/lib/nativeRemapping.ts (invoke names), src-tauri/src/lib.rs (generate_handler!, start_heartbeat, stop_on_exit), layer_hud.rs | `cargo check --manifest-path src-tauri/Cargo.toml`; `cargo test --manifest-path src-tauri/Cargo.toml --lib` on macOS and both Windows runners; B-9; INSTANCE-1 | lib.rs cfg module selection; windows_client_tests in lib.rs |
| src-tauri/src/lib.rs (command registry, tray, exit path) | every frontend invoke() caller (section 6), platform/*, device::close_all, layer_hud::hide_on_exit | the two cargo commands above; FRAME-CHECK `bun scripts/check-frames.ts && bun test tests/frames.test.ts`; REOPEN-1; QUIT-KEEPS-1 (`cargo test --manifest-path src-tauri/Cargo.toml --lib -q builtin_`) | lib.rs run() |
| src-tauri/src/device.rs | src/lib/device/bridge.ts (the only invoke caller), usb.ts, studio.ts, via.ts, vial.ts, writeBack.ts, snapshot.ts; src/components/Settings/PluggedIn.tsx, src/components/Keyboard/QmkBuildPanel.tsx | `cargo test --manifest-path src-tauri/Cargo.toml --lib` (DEVICE-1 narrows it to `device::tests`); `bun test tests/device-studio.test.ts tests/device-via.test.ts tests/device-writeback.test.ts` | bridge.ts invoke list |
| src-tauri/src/build.rs, newconfig.rs | src/components/Keyboard/BuildPanel.tsx, QmkBuildPanel.tsx (flash_uf2), src/components/Settings/FindKeyboard.tsx (create_zmk_config, push_initial_config) | `cargo test --manifest-path src-tauri/Cargo.toml --lib` (TOOLS-1 narrows it to `build::tests`) | invoke grep |
| src/lib/buildFlow.ts, buildJobs.ts, src/components/Keyboard/BuildPanel.tsx, KeyboardSection.tsx | each other, tests/buildFlow.test.ts, tests/buildJobs.test.ts, tests/zmkSleep.test.ts, tests/visual/build-panel.mjs + build-panel-fixture.* | `bun test tests/buildJobs.test.ts tests/buildFlow.test.ts` then `node tests/visual/build-panel.mjs` with PLAYWRIGHT_MODULE set (BUILD-TAB-1) | import graph |
| src/lib/karabinerGenerator.ts (Rule type, HOMEROW_HOLD_MS, TYPING_STREAK_MS) | 21 src importers incl. nativeRemapping.ts, nativeBinding.ts, macDefaults.ts, profileTransfer.ts, templates/*, stores/karabinerStore.ts, KarabinerEditor/*; the engine Rule serde contract | `bun run typecheck`; `bun test` (13 test files import it) | fan-in 34 |
| src/lib/nativeRemapping.ts | App.tsx (startHeartbeat), NativeRemappingPanel.tsx, NativeFixBanner.tsx, PracticeCard.tsx, Templates/index.tsx, nativeProblem.ts, templates/index.ts, native/service-win/e2e/make-profile.ts | `bun test tests/nativeRemapping.test.ts tests/nativeProblem.test.ts` (SLEEP-3, RECOVER-1); Windows CI e2e (make-profile.ts imports it) | fan-in 16 |
| src/lib/macDefaults.ts | stores/karabinerStore.ts, templates/status.ts | `bun test`; HANDS-1..9 (person, docs/qa/hands-on-typing.md) | checks.yaml affects |
| src/lib/profileTransfer.ts, ProfileTransfer.tsx | native/service-win/e2e/make-profile.ts (--import) | `bun test src/lib/profileTransfer.test.ts` (XFER-1); XFER-2/3 agent rows | checks.yaml |
| src/lib/io.ts, src/lib/platform.ts, src/lib/paths.ts | 27 / 25 / 15 src importers (section 6) | `bun run typecheck`; `bun test` | fan-in |
| vite.config.ts alias or src/lib/tauri-web-shims/** | browser builds only (alias applies when TAURI_ENV_PLATFORM is unset); tests/visual fixtures served by vite | FRAME-FIRST (vite on 5187 + tests/visual/first-frame.mjs); `bunx vite build` | vite.config.ts isTauri |
| src/lib/dt/**, src/lib/zmkParser.ts | stores/zmkStore.ts, export/svg.ts, ZMKEditor/*, Keyboard/*; scripts/build-keyboards.ts | `bun test tests/dtTrees.test.ts tests/untilStopped.test.ts` (MEMORY-1); `bun test tests/zmkParser.test.ts tests/dt.test.ts` | import graph |
| src/lib/supported.ts | docs/user/supported.md (generated) | `bun scripts/gen-supported-doc.ts` then `bun test tests/supported.test.ts` | supported.test.ts asserts equality |
| src/lib/layout/zmkDtsi.ts, matrixGrid.ts, dt/runtime.ts | scripts/build-catalogue.ts, scripts/build-keyboards.ts (regenerate the JSON catalogues) | `bun run scripts/build-catalogue.ts`, `bun run scripts/build-keyboards.ts` (both fetch zmkfirmware/zmk), then `bun test tests/catalogue.test.ts tests/registry.test.ts` | script headers |
| src/lib/license/** or scripts/license-key.ts | Settings/ProLicense.tsx, Settings.tsx | `bun test tests/license.test.ts` (PRO-LICENSE-1) | checks.yaml |
| package.json version | vite define __APP_VERSION__, scripts/build-native-installer.py VERSION, .github/workflows/release.yml (refuses 0.3+); src-tauri/tauri.conf.json and src-tauri/Cargo.toml carry their own copies | release.yml "Tag matches app version" step | section 5 |
| src-tauri/tauri.native.conf.json, scripts/build-*.py, native/packaging/** | macOS pkg/app release path | `python3 -m unittest discover -s native/packaging/tests`; `python3 -m unittest discover -s scripts/tests`; `python3 scripts/build-commercial-release.py --preflight` | ci.yml native job; release.yml |
| .github/workflows/ci.yml job names | scripts/check-windows-ci.sh (reads the Windows job names) | `scripts/check-windows-ci.sh --wait` | ci.yml comment |

Sampled check: changing src/lib/nativeRemapping.ts. The row predicts App.tsx, three KarabinerEditor components, Templates/index.tsx, nativeProblem.ts, templates/index.ts and native/service-win/e2e/make-profile.ts; the import scan at this hash shows exactly those 8 non-test importers plus 8 test files, and checks.yaml SLEEP-3, RECOVER-1 and HANDS-* list it under "affects".

## 2. Topology

```mermaid
flowchart LR
  subgraph UI["UI: React 19 + zustand (src/components)"]
    App["App.tsx"]
    KE["KarabinerEditor/*<br/>NativeRemappingPanel, NativeFixBanner"]
    KB["Keyboard/*<br/>BuildPanel, QmkBuildPanel, editors"]
    SET["Settings/*<br/>PluggedIn, FindKeyboard, AddKeyboard"]
  end
  subgraph CORE["Core TS (src/lib, src/stores)"]
    NR["lib/nativeRemapping.ts<br/>controller + 3 s heartbeat"]
    KG["lib/karabinerGenerator.ts<br/>Rule type (fan-in 34)"]
    KS["stores/karabinerStore.ts"]
    BF["lib/buildFlow.ts + buildJobs.ts"]
    DEV["lib/device/*<br/>bridge, usb, studio, via, vial"]
    ZMK["lib/zmkParser + dt/*<br/>stores/zmkStore, qmkStore"]
  end
  subgraph TAURI["Rust app backend (src-tauri/src)"]
    LIB["lib.rs<br/>generate_handler!, tray, exit path"]
    NRR["native_remapping.rs<br/>start_heartbeat 3 s + watch long-poll"]
    TR["native_remapping/transport.rs<br/>JSON-lines framing"]
    NMAC["native_remapping/macos.rs<br/>UnixSocketTransport"]
    NWIN["native_remapping/windows.rs<br/>NamedPipeTransport, spawn, Run key"]
    HUD["layer_hud.rs"]
    DRS["device.rs<br/>serial + hidapi registries"]
    BRS["build.rs + newconfig.rs<br/>git / gh / UF2"]
    PLAT["platform/{macos,windows}.rs<br/>hidutil, single instance"]
  end
  subgraph NATIVE["Native services (native/)"]
    ENG["native/engine/src/lib.rs<br/>Profile, Rule, Engine"]
    MSVC["native/service/src/main.rs<br/>root LaunchDaemon helper"]
    CPP["native/service/bridge/native.cpp<br/>IOHIDManager seize + pqrs client"]
    WSVC["native/service-win/src<br/>service.rs, win/hook.rs, win/pipe.rs, guard.rs"]
  end
  subgraph DATA["Data"]
    MST[("macOS helper state<br/>/Library/Application Support/.../Native/state")]
    WST[("Windows state<br/>%LOCALAPPDATA%/.../Native/state/profile.json")]
    TSTORE[("tauri-plugin-store<br/>registry.json, license.json")]
    FW[("keymap repo<br/>firmware/sha/*.uf2")]
    CAT[("catalogue JSON<br/>zmk-keyboards.json, zmk-layouts.json")]
  end
  GH(("GitHub<br/>git push, gh, Actions"))
  PQRS(("pqrs VirtualHIDDevice<br/>daemon + driver"))
  KBD(("Keyboard hardware<br/>serial CDC / raw HID 0xFF60"))
  WINOS(("Windows<br/>WH_KEYBOARD_LL + SendInput"))

  App --> NR
  KE --> NR
  KE --> KS --> KG
  NR -->|"invoke native_remapping_*"| LIB
  KB --> BF
  KB -->|"invoke git_*, gh_*, flash_uf2"| LIB
  SET --> DEV
  DEV -->|"invoke serial_*, hid_*, vial_definition"| LIB
  KB --> ZMK
  ZMK --> CAT
  SET --> TSTORE
  LIB --> NRR --> TR
  TR --> NMAC
  TR --> NWIN
  NRR --> HUD
  LIB --> DRS
  LIB --> BRS
  LIB --> PLAT
  NMAC -->|"Unix socket, one JSON line each way"| MSVC
  NWIN -->|"named pipe, same JSON lines"| WSVC
  MSVC --> ENG
  WSVC --> ENG
  MSVC -->|"extern C uk_*"| CPP
  CPP -->|"seize HID, post reports"| PQRS
  MSVC --> MST
  WSVC --> WST
  WSVC --> WINOS
  DRS --> KBD
  BRS --> GH
  BRS --> FW
```

Layers: 5 (UI, core TS, Rust app backend, native services, data) plus 4 external systems. The Rust app does not link native/engine: it forwards the profile as serde_json::Value and the services validate it.

## 3. Critical workflows

### W1. A key press through the macOS helper
Trigger: a physical key on a seized keyboard while remapping is enabled.
1. native/service/bridge/native.cpp: IOHIDManager devices opened with kIOHIDOptionsTypeSeizeDevice; input values queued; uk_event hands a RawEvent to Rust.
2. native/service/src/main.rs Service::tick_within: checks the lease (15 s), console uid, backend ready/fault/permission; pump(wait) runs the CFRunLoop, bounded by engine deadlines (MAX_EVENT_WAIT_MS 250).
3. Page-7 events go to a per-device Engine (native/engine) via process(); other pages pass through output(). Due hold/combo timers fire via Engine::tick.
4. outputs() -> uk_post -> pqrs virtual_hid_device_service client -> virtual keyboard report.
5. sync_layers bumps state_seq so a held "watch" request returns at once (layer HUD).
Side effects: any failure calls stop(), which releases all seized devices and persists state. Output: remapped keystrokes from the pqrs virtual keyboard. Runtime: per-key latency unknown; idle wake rate is gated by idle_wakeups.py. Commands: CI native job; SLEEP-1/2; HANDS-1..9 (person).

### W2. A key press through the Windows service
Trigger: any keyboard key while the per-user service has its hook installed.
1. native/service-win/src/win/hook.rs handle(): WH_KEYBOARD_LL callback; ignores PROBE_TAG, its own OUT_TAG and other injected input (E2E_TAG counts as physical only in --features e2e builds); keymap::usage_from_event maps vk/scan to a HID usage.
2. try_lock on the shared Service for up to LOCK_WAIT 150 ms (otherwise the key passes unchanged); Service::key runs the engine and returns Swallow or pass.
3. Output via SendInput tagged OUT_TAG (send_key). The worker thread (win/mod.rs) runs Service::tick for deadlines and flushes saves; watchdog + guard.rs probe the hook (STALL_MS 1000, PROBE_IDLE_MS 2000) and fail open.
4. events.rs: sleep, lock and user-switch notices turn remapping off.
Output: SendInput keystrokes. Runtime: the idle service measured 0 CPU cycles a second on both hosted runners on 2026-12-03 (limit 50,000 in tests/real_service_windows.rs; the polling one used 2.1 to 2.8 million); CI prints the figure and the handle count on every run. Commands: Windows CI service tests and e2e (run-e2e.ps1, required on x64; not run on ARM64, where the runner keeps Windows shell apps in front); B-7; HOOK-START-1, IDLE-2.

### W3. Apply/enable from the UI, and the heartbeat lease
Trigger: Apply in NativeRemappingPanel (also PracticeCard, NativeFixBanner).
1. src/lib/nativeRemapping.ts createNativeProfile(title, rules) (version 1, holdThresholdMs = HOMEROW_HOLD_MS, comboWindowMs 50, typingStreakMs) -> invoke('native_remapping_apply', {profile, enable: true}) on a single command lane; checkedStatus validates the reply.
2. src-tauri/src/native_remapping.rs -> os::apply -> transport::apply_request -> encode_request (newline-terminated, at most 1 MiB).
3a. macOS: macos.rs UnixSocketTransport to /var/run/com.ultimatekeyboards.remapper.sock. The helper authorizes only a signed peer in the active console session (signed_peer; UK_TEAM_ID compiled in, refuses to serve without it); Engine::new validates; start() needs a fresh lease, root, Input Monitoring and the pqrs driver; persist() writes STATE_DIR.
3b. Windows: windows.rs ensure_service_running finds or spawns ultimate-keyboards-remapper-win.exe (30 s auto-start cooldown) and syncs the HKCU Run key; NamedPipeTransport to \\.\pipe\ultimatekeyboards-remapper; pipe.rs authorizes a same-user SID; service.rs handle("apply").
4. Lease: every authorized request refreshes it; LEASE 15 s (main.rs) and LEASE_MS 15000 (service.rs). Two heartbeats keep it: the Rust thread in native_remapping::start_heartbeat (status every 3 s, immune to webview timer throttling) and nativeRemapping.startHeartbeat from App.tsx (3 s). The macOS pkg installs a LaunchAgent that starts the app with --native-background (scripts/build-native-installer.py) so the lease lives without a window.
5. While enabled, a second Rust thread long-polls "watch" (WATCH_HOLD 1200 ms) and feeds layer_hud::sync_from_status.
Side effects: lease expiry or a console change stops capture (W1 step 2). Exit path: lib.rs RunEvent::ExitRequested -> native_remapping::stop_on_exit, layer_hud::hide_on_exit, device::close_all. The laptop keyboard is switched back on at exit only when this app switched it off or that cannot be ruled out (lib.rs restore_needed, platform builtin_keyboard_muted). Commands: `cargo test --manifest-path src-tauri/Cargo.toml --lib`; `bun test tests/nativeRemapping.test.ts`; ipc_smoke.py; HANDS-1, HANDS-8 (window closed).

### W4. Firmware Build from the Build tab through git/gh to Flash
Trigger: Build in src/components/Keyboard/BuildPanel.tsx (job held in buildJobs.ts so it survives a tab switch).
1. buildFlow.buildShownConfig: saveAll -> commitPush(editedPaths(kb)) via invoke('git_commit_push') -> poll gh_run_list for that commit (POLL_MS 10 s, APPEAR_TIMEOUT_MS 3 min, FINISH_TIMEOUT_MS 30 min) -> gh_run_download.
2. src-tauri/src/build.rs: git/gh located by find_tool (Windows install paths too), run_tool with limits (LOCAL 30 s, QUERY 60 s, TRANSFER 600 s) and child reaping; artifacts land in <repo>/firmware/<sha>/; list_firmware lists only that folder.
3. Flash: invoke('flash_uf2', {path, timeoutSecs: 120}) finds the UF2 volume by INFO_UF2.TXT and copies the file.
External: GitHub Actions of the user's keymap repo (gh login required). Runtime: bounded by the timeouts above. Commands: BUILD-TAB-1 and TOOLS-1; `bun test tests/buildFlow.test.ts tests/buildJobs.test.ts`.
New config: FindKeyboard.tsx -> newconfig.rs create_zmk_config / push_initial_config (gh repo create, clone into ~/Documents).

### W5. A device connection through device.rs to the Studio/VIA client
Trigger: Settings > PluggedIn (or QmkBuildPanel) calls detectKeyboards from src/lib/device.
1. bridge.ts invoke('list_usb_keyboards') -> device.rs scan_serial + scan_hid -> merge_devices (one entry per device; ZMK VID 0x1D50 / PID 0x615E, raw HID 0xFF60/0x61, Vial serial magic).
2. usb.ts identify(): ZMK Studio probe over serial (studio.ts probeStudio -> openSerial -> invoke serial_open; device.rs streams bytes back to the page; bridgeTransport adapts to the @zmkfirmware/zmk-studio-ts-client RpcTransport); else VIA/Vial over hid_open/hid_transact (32-byte reports); the Vial definition via vial_definition (xz, capped); metadata via fetch_device_metadata (FETCH_ALLOWED allowlist, curl).
3. Paths are validated against the last scan (validate_serial_path, validate_hid_path); at most MAX_OPEN 8 handles per registry; a page reload closes all (lib.rs on_page_load -> device::close_all).
Output: keymap snapshot and write-back (snapshot.ts, writeBack.ts). Commands: `cargo test --manifest-path src-tauri/Cargo.toml --lib` (DEVICE-1 narrows it); `bun test tests/device-studio.test.ts tests/device-via.test.ts tests/device-writeback.test.ts tests/detect-any-keyboard.test.ts`.

## 4. Data lineage

| Artifact / store | Producer | Consumers | Schema owner | Rebuild / invalidation |
|---|---|---|---|---|
| macOS helper state (STATE_DIR /Library/Application Support/com.ultimatekeyboards.app/Native/state) | native/service/src/main.rs save/persist | same file via load() at start; resume intent after a clean exit | main.rs Saved + engine Profile | engine Profile change; SLEEP-2 |
| Windows state %LOCALAPPDATA%\com.ultimatekeyboards.app\Native\state\profile.json | native/service-win/src/state.rs write (atomic) | service.rs load | state.rs Saved + engine Profile | same |
| Profile JSON on the wire | src/lib/nativeRemapping.ts createNativeProfile; native/service-win/e2e/make-profile.ts (CI) | both services (Engine::new) | native/engine/src/lib.rs (serde deny_unknown_fields) | any Rule change on either side |
| registry.json, license.json (tauri-plugin-store) | src/stores/registryStore.ts, src/lib/license/store.ts | the same modules | those TS modules | none |
| <keymap repo>/firmware/<sha>/*.uf2 | build.rs gh_run_download | list_firmware, flash_uf2 | GitHub Actions artifacts | new commit |
| src/lib/layout/catalogue/zmk-layouts.json (checked in) | scripts/build-catalogue.ts (network) | src/lib/layout/catalogue.ts; scripts/build-keyboards.ts | the script | rerun the script when zmk upstream changes |
| src/lib/catalogue/zmk-keyboards.json (checked in) | scripts/build-keyboards.ts (network; reads zmk-layouts.json) | src/lib/catalogue/index.ts | the script | rerun after zmk-layouts.json |
| src/lib/templates/catalog.json | hand-edited (no producer found) | src/lib/templates/index.ts | tests/templatesCatalog.test.ts | n/a |
| docs/user/supported.md | scripts/gen-supported-doc.ts from src/lib/supported.ts | readers | src/lib/supported.ts | tests/supported.test.ts fails on drift |
| src-tauri/icons/tray-template.png + .rgba | scripts/render-tray-icon.py | lib.rs include_bytes!("../icons/tray-template.rgba") | the script | rerun the script |
| native/vendor/include (pqrs headers) | pinned copy; native/vendor/manifest.json (tag v8.6.0, sha256 per file) | native/service/build.rs (cc include) | manifest.json | re-vendor; no vendoring script found in the repo |
| native/installer/UltimateKeyboards-Native-Setup.pkg (untracked build output) | scripts/build-native-installer.py (cargo build --release of the helper with UK_TEAM_ID) | src-tauri/tauri.native.conf.json bundle resource; scripts/build-commercial-release.py | the script | helper or packaging change |
| native/packaging/windows/stage/ultimate-keyboards-remapper-win-<triple>.exe (untracked build output) | native/packaging/windows/build-installer.sh | tauri.installer.conf.json externalBin -> NSIS installer | the script | service-win change |
| verify/results.jsonl, verify/builds.jsonl | af verify tooling (outside this repo) | ledger readers | verify/checks.yaml header | per build |

## 5. Duplication warnings

Dual ownership (drift-prone, no shared source):
- NativeStatus has four copies: native/service/src/main.rs, native/service-win/src/proto.rs, src-tauri/src/native_remapping.rs (Rust, serde) and src/lib/nativeRemapping.ts (TS; omits activeLayers and stateSeq, which only the Rust app reads). The allowed state list is restated in checkedStatus.
- Request parsing: native/service/src/main.rs parse_request/read_request and native/service-win/src/proto.rs parse_request/read_request (proto.rs says it follows the contract in native/service/README.md).
- MAX_MESSAGE 1 MiB in main.rs, proto.rs and transport.rs (written there as 1_048_576).
- Lease 15 s in main.rs LEASE and service.rs LEASE_MS; the 3 s heartbeat that must stay well under it exists twice (native_remapping.rs thread and nativeRemapping.ts startHeartbeat).
- Endpoint literals: the socket path in main.rs and transport.rs; the pipe name in pipe.rs, transport.rs, run-e2e.ps1 and stop-service.ps1; the label com.ultimatekeyboards.remapper in about 8 files (section 1).
- Rule schema: engine Rule enum (serde tag "type", snake_case variants, camelCase fields) vs the TS Rule union in src/lib/karabinerGenerator.ts. Defaults of 150 ms hold and 50 ms combo live in engine default_hold/default_combo and in TS HOMEROW_HOLD_MS / createNativeProfile. Engine validation limits are restated in src/components/KarabinerEditor/typingFeel.ts and tests/templatesCatalog.test.ts. Only the Windows CI e2e (make-profile.ts -> real service) runs TS-produced JSON through the Rust engine.
- The "running" predicate: layer_hud.rs status_is_running and nativeRemapping.ts nativeIsRunning check the same six conditions.
- Key names: engine key_name_to_usage vs service-win keymap.rs TABLE (keymap.rs test checks every engine usage has an output code) vs TS key lists (macbookLayout.ts, nativeSymbols.ts; no cross-check confirmed).
- Version 0.3.0 in package.json, src-tauri/tauri.conf.json and src-tauri/Cargo.toml. release.yml checks the tag against tauri.conf.json only.

Canonical -> derived (intentional):
- src/lib/supported.ts -> docs/user/supported.md (guarded by tests/supported.test.ts).
- zmk upstream -> zmk-layouts.json -> zmk-keyboards.json (scripts; no CI drift check).
- tray glyph -> tray-template.png/.rgba (script; no check).
- pqrs upstream -> native/vendor (manifest sha256).

## 6. Import graph and fan-in seams

TS fan-in (distinct importers incl. tests, from a static scan of from/import() specifiers in src, tests and native/service-win/e2e): karabinerGenerator 34, platform 28, io 28, components/ui 26, registry/types 23, layout 20, zmkParser 17, nativeRemapping 16, paths 16, templates 14, stores/karabinerStore 14, macDefaults 12, lineEndings 11, macbookLayout 11, dirty 10.

```mermaid
flowchart LR
  KG["karabinerGenerator (34)"] --> NR["nativeRemapping (16)"]
  KG --> MD["macDefaults (12)"] --> KS["stores/karabinerStore (14)"]
  KG --> NB["nativeBinding"] --> KA["keyActions"]
  KG --> PT["profileTransfer"]
  KG --> TPL["templates (14)"]
  NR --> NP["nativeProblem"]
  IO["io (28), IS_TAURI"] --> NR
  PLAT["platform (28)"] --> NR
  RT["registry/types (23)"] --> BF["buildFlow"] --> BJ["buildJobs"]
  LAY["layout (20)"] --> RT
  DT["dt/runtime, dt/keymap"] --> ZP["zmkParser (17)"] --> ZS["stores/zmkStore"]
  BR["device/bridge"] --> STU["device/studio"]
  BR --> VIA["device/via"] --> VIAL["device/vial"]
  STU --> USB["device/usb"] --> DIDX["device/index"]
  VIA --> USB
  NR -. "invoke" .-> RLIB["src-tauri lib.rs"]
  BR -. "invoke" .-> RLIB
  BF -. "via BuildPanel invoke" .-> RLIB
  E2E["native/service-win/e2e/make-profile.ts"] --> NR
  E2E --> PT
  E2E --> TPL
```

Dynamic and implicit edges:
- Tauri invoke strings in src/** -> the generate_handler! list in src-tauri/src/lib.rs; a rename on one side compiles and fails at runtime. The event "builtin-keyboard-changed" (Settings.tsx listen) is emitted from the Rust side.
- The vite alias swaps @tauri-apps/plugin-fs, api/path and plugin-dialog for src/lib/tauri-web-shims/* when TAURI_ENV_PLATFORM is unset; vite.config.ts also serves a dev-only /__fs/write endpoint.
- lib.rs cfg selection: mouse_engine.rs on macOS, else platform/mouse_engine_unavailable.rs; native_remapping on macOS/Windows, else platform/native_remapping_stub.rs (B-9 guards the Windows choice).
- Rust crates: native/service and native/service-win path-depend on native/engine; src-tauri depends on neither. native/service/build.rs compiles bridge/native.cpp and permission_setup.mm against native/vendor/include and links CoreFoundation, IOKit, Security, SystemConfiguration, ApplicationServices and AppKit.
- Packaging edges by path string: tauri.native.conf.json -> native/installer pkg; tauri.windows.conf.json -> stop-service.ps1 and installer-hooks.nsh; native/packaging/windows/tauri.installer.conf.json -> the staged exe.

Highest-risk seam: the app <-> service IPC contract (NativeStatus, request commands, framing, lease). It is hand-copied across three Rust crates and one TS module, and lease safety depends on two 3 s heartbeats staying under two separate 15 s constants.

Not verified (stated, not guessed): per-key latency; whether the TS key-name lists match engine key_name_to_usage; the producer of src/lib/templates/catalog.json (treated as hand-edited); how native/vendor was populated (no script found).

Mapped hash: ef221bdf701660a78e1b6c02e63964f9652cc8e3. Regenerate after structural, schema (IPC, Profile/Rule, state files) or dependency changes.
