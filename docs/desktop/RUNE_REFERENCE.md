# Rune reference for Anvil

[Foundation task](phases/00-foundation/01-cargo-workspace.md) · [Probe evidence](LESSONS.md) · [Pinned source](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/README.md)

## Reproduce the Windows dependency graph

Use Rust **1.99.1**, edition 2024 and the Windows MSVC toolchain. Pin Rune to **`aa81e3a7c68abbba6043c6735dde63c0686e14ef`** (bumped from the original `0d8a953d5716d460fbbdbcd8b301b95527eefcb5` Windows probe pin after fixing a UI-thread `Win32Window::request_inner_size` mutex deadlock during `CreateWindowExW` and retiring `vendor/winit`). Read the matching [workspace manifest](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/Cargo.toml), [Rune features](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/Cargo.toml) and [kit features](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit/Cargo.toml) before changing the pin.

| Dependency | Settings for the current build |
| --- | --- |
| `rune` | Defaults off. Enable `accessibility`, `metal-backend`, `svg`, `native-file-dialog`, `devtools`, `embedded-fonts`, `woff2` and `png` |
| `rune-kit` | Defaults off. Enable `markdown`, `syntax`, `mermaid`, `math` and `chart` |
| `[patch.crates-io]` | `wgpu`, `wgpu-hal`, `naga` and `parley_engine`. Each uses the same git URL and exact revision as both dependencies |
| Dev profile | `[profile.dev] debug = 0` and `[profile.dev.package.rune] opt-level = 2` (prevents `STATUS_STACK_OVERFLOW` `0xc00000fd` on Windows' 1 MB main-thread stack in unoptimized `dev` builds while avoiding `opt-level = 1` rustc 1.99.1 miscompile risk); `release-quick` inherits `release` with LTO off and 16 codegen units |
| Cold math rendering | Keep the [desktop manifest](../../apps/desktop/Cargo.toml) package overrides at `opt-level = 2` for Rune core, rune-kit core, Wasmi, font readers and tiny-skia. These bring the first render within the worker deadline on the reviewed Windows machine. Recheck [cold-start behavior](PROGRESS.md#phase-00-approval) after changing the profile. |
| Client additions | In 01.01 use `serde` 1 with derive and `serde_json` 1. In 01.05 use `ureq` 3.4 with default features off for local HTTP. The initial probe resolved 3.6.0 under that version range. Use explicit JSON serialization with this configuration |

The git URL is `https://github.com/anomalyco/rune`. Cargo only applies patches from the consuming workspace root. Both `apps/desktop/Cargo.toml` and `apps/desktop/Cargo.lock` pin every git source to `aa81e3a7c68abbba6043c6735dde63c0686e14ef`; recheck the resolved lockfile revision after any manifest change. Earlier `0d8a953` graphs also listed an unused `winit` entry; `aa81e3a` retired `vendor/winit` and keeps only the four active `[patch.crates-io]` entries (`wgpu`, `wgpu-hal`, `naga`, `parley_engine`) with zero unused patches. The [Win32 backend](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/Cargo.toml#L396) uses `rune-window`. Recheck the graph for other platforms and future pins. Never auto-update the revision to branch HEAD.

Why both Windows fixes matter:

1. **Pin bump (`0d8a953` → `aa81e3a`):** In `0d8a953`, `Win32Window::request_inner_size` held `MutexGuard<WindowState>` across `SetWindowPos`, synchronously re-entering `public_window_callback` on `WM_WINDOWPOSCHANGING`/`WM_NCCALCSIZE` and deadlocking thread 0. `aa81e3a` drops the lock before resizing and hardens native Win32 creation/showing.
2. **Targeted Rune optimization (`[profile.dev.package.rune] opt-level = 2`):** Unoptimized (`opt-level = 0`) Rune frames overflow Windows' default 1 MB main-thread stack during live first-frame window setup; compiling the `rune` crate at `opt-level = 2` keeps app crates at `opt-level = 0, debug = 0` with fast incremental rebuilds (`~7 s`) and reliable live launch (`< 1 s` startup).

In 00.01 use resolver 3, root package plus `crates/anvil-client` member, a root path dependency on that library, and a workspace lockfile. Declare shared Serde versions once. Allow the UI to use Serde and JSON for fixtures and preferences without adding Rune to the client. Keep any local compiler cache or linker path outside the repository.

Historical probe note: the initial `0d8a953` feasibility probe compiled cleanly with unoptimized dev dependencies (`6m 02s` cold build) before live Windows presentation and `[profile.dev.package.rune] opt-level = 2` were validated in `00.02`. Record timings before adopting further profile changes.

## API patterns verified in Anvil and the pinned source

These excerpts match `aa81e3a7c68abbba6043c6735dde63c0686e14ef`. Follow the complete [hello example](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/examples/hello/src/main.rs) for a window and keyboard/pointer tests, and [markdown_math](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit/examples/markdown_math.rs) for async Wasmi KaTeX math.

```rust
struct State {
    dark: bool,
    draft: rune::TextEdit,
    math: std::sync::Arc<rune_kit::math::Client>,
    clicked: String,
}

fn setup(s: &mut State, wake: rune::Waker) {
    s.math.set_waker(wake);
}

fn poll(s: &mut State, _t: f64, _tx: &mut rune::Tx) -> bool {
    s.math.changed()
}

let kit = crate::theme::AnvilKit::kit(s.dark);
let body = rune_kit::Markdown::new(answer)
    .streaming_motion(false)
    .on_link(|s: &mut State, url| s.clicked = url.into())
    .build(&kit);
let composer = rune_kit::TextArea::new(&s.draft)
    .rows(3)
    .placeholder("Ask a follow-up...")
    .on_edit(|s: &mut State| &mut s.draft)
    .build(&kit);
```

- **Math worker lifecycle (`setup` + `poll`):** Equations render off the UI thread inside `wasmi` with a bundled KaTeX font pack ([markdown_math](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit/examples/markdown_math.rs)). Without registering `math::Client::set_waker(wake)` in `AppSpec::setup` and polling `math::Client::changed()` in `AppSpec::poll`, both inline (`$...$`) and display/fenced (`$$...$$` / ```` ```math ````) equations remain in plain-text source fallback indefinitely after frame 0. Seed the scene before the runtime runs `setup` (`app_with_scene` uses `App::with_state`) and preserve the configured `math` client handle in scene functions so the installed waker stays attached to the live state. Frame 0 shows readable TeX source; once the worker finishes, the wake schedules a poll and `changed() == true` rebuilds the view into KaTeX output (or keeps readable source permanently when the expression is invalid).
- The [link callback](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/markdown/links.rs#L52) receives the destination. A Markdown title carrying the citation ID is invisible to this callback. Use `.link_targets(...)` plus the validated destination mapping (`anvil-cite:<n>`) from [UI conventions](UI_SPEC.md).
- For live content use `.streaming(true).streaming_motion(false)` to retain incremental parsing while the Anvil scheduler owns pacing. See [streaming switches](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/markdown/stream.rs#L518). Drop streaming mode at completion.
- `rune::text::decode_woff2` decodes WOFF2 faces; `AppSpec::fonts` + `AppSpec::families` ([AppSpec](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/src/tooling.rs)) automatically normalize WOFF2 bytes (`OpenMono-Regular`, `Bold`, `Italic`) and fall back through system sans/mono CSS family stacks when faces are absent or corrupt.
- `BarChart::new("bars").bar("Q1", 12.0).height(130.0).build(&kit)` and `LineChart::new("lines").labels(["Q1","Q2"]).series("Value",[12.0,25.0]).build(&kit)` illustrate the [bar](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/chart/bar.rs) and [line](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/chart/line.rs) builders. Each chart needs a unique key. Single-series `LineChart` omits its series legend row unless hovered or paired with `>= 2` series.
- For input tests, build with `App::with_state(initial)` before `.headless_runtime(...)` so `setup` runs on the target scene state; scroll offscreen targets into view via `rt.wheel(...)`, re-query `rt.find` / `rt.find_by_role`, send `pointer_down` and `pointer_up`, and step `rt.frame`.

## Source guides to verify when implementing

The following patterns were inspected in source. Most still need phase-level acceptance tests in Anvil beyond Phase 00.

| Need | Pinned example or API |
| --- | --- |
| Setup, background work and poll | [Fetch example](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/examples/fetch/src/lib.rs) shows setup, waker, poll, on_ready and instant hydration. Use the Anvil message queue for ordered events. Latest-wins is appropriate for replaceable lookups only |
| Deadlines | [Tx::wake_at](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/src/el/tx.rs#L494) uses an absolute clock in seconds. Schedule tool-only wakes as well as prose |
| Layout and state | [React migration guide](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/REACT.md), [regions](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/src/memo/region.rs), [virtual rows](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/src/el/virtual_rows.rs) and [shell exports](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/shell/mod.rs) |
| Composer and dialogs | [TextArea](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/controls/text_input/area.rs), [Dialog](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/overlays/dialog.rs) and [drop handlers](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/src/el/drop.rs) |
| Local storage | [AppDirs](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-core/src/dirs.rs) via `rune::dirs::AppDirs`. Isolate tests with `RUNE_DIRS_ROOT` |
| Async math | [Math renderer](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune-kit-core/src/math/mod.rs) documents inline and block forms (`$$...$$`, ```` ```math ```` / ```` ```latex ````) and requires `math::Client` `setup`/`poll` hooks |
| Snapshots | [Tooling](https://github.com/anomalyco/rune/blob/aa81e3a7c68abbba6043c6735dde63c0686e14ef/crates/rune/README.md) documents `--scene`, `--snap`, `--tree`, `--script` and `--settle`. Headless startup skips `on_ready` by default. Use scene fixtures, and use a timed run with `--at 2 --realtime` when inspecting async rendering |

Keep these source links pinned together. Record a verified replacement in [lessons](LESSONS.md) when a future revision changes an API.
