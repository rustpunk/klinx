# Architecture

## Project Overview

**Verified.** Klinx is a Rust 2024 workspace containing a server, a browser client and an older native Dioxus 0.7 desktop IDE for Clinker YAML pipelines. The desktop IDE runs as a `wry` webview desktop app and consumes Clinker engine crates through git-pinned workspace dependencies at rev `1f8f14b99`.

## Major Subsystems

- **Desktop app crate (`crates/klinx`)**: Dioxus shell, app state, tabs, workspace/session persistence, pipeline parsing, canvas model, UI components, search, templates, debug/run data models.
- **Shared libraries (`crates/klinx-core`, `crates/klinx-api`)**: `klinx-core` owns graph derivation, field lineage, layout, strict parsing, diagnostics and YAML patching, with no UI or filesystem dependency. `klinx-api` defines the compile messages and the `WorkspaceBackend` contract. The desktop implements it in `local_backend.rs`.
- **Workspace server (`crates/klinx-server`)**: Linux Axum host that binds a session to a checkout before storage access, compiles in a separate limited process and owns sign-in, repository links and Git actions. With the `debugger` feature it also runs drafts on test data and answers questions about each stage. See [../server.md](../server.md).
- **Browser client (`web`)**: React and TypeScript. Shows what each stage did to its records and edits the pipeline through steps, forms or YAML. See [../../web/README.md](../../web/README.md).
- **Git abstraction crate (`crates/klinx-git`)**: CLI-backed `GitOps` trait implementation plus provider helpers for remote parsing and GitHub PR creation.
- **Examples (`examples/pipelines`)**: ready-to-open Clinker workspace with pipelines, compositions, channel overlays, CSV data, and retraction demo.
- **Tooling and CI**: cargo fmt, two clippy passes, cargo test, and cargo deny on Linux for every PR/push; macOS/Windows coverage and the Dioxus desktop bundle build run only on manual CI runs while the browser UI is built.

## Data And Control Flow

1. `main.rs` configures Dioxus desktop, parses optional `--workspace <path>`, inlines CSS, and launches `app::AppShell`.
2. `AppShell` owns top-level Dioxus signals. Per-tab editor/canvas signals are swapped into and out of `TabEntry::snapshot`.
3. Workspace restore loads `kiln.toml`, `.kiln-state.json`, last-workspace state, or CLI workspace state through `workspace.rs`.
4. YAML edits update `yaml_text` with an `EditSource`. `hooks/pipeline_sync.rs` debounces parsing and syncs parsed models back into active tab state.
5. `sync.rs` routes YAML through pipeline or composition parsing, resolves imports when a workspace root is available, and can produce partial views for invalid YAML.
6. `pipeline_view.rs` and `pipeline_view/field_lineage.rs` in `klinx-core` derive canvas-ready models, layout, connections, branch ports, and field lineage. Raw top-level pipeline views use the klinx-side schema/lineage approximation; Resolved top-level views use `CompiledPlan::output_row` as the field row/type source (a Composition node instead gets the union of its body's output-port rows) and gate lineage edges to resolved rows. Compiled composition drill-in uses `derive_body_view` over `BoundBody`; body field rows come from `BoundBody::body_rows` and missing rows degrade to node-level body connectors. `pipeline_view/layout_model.rs` provides the pure Rust port-aware layered layout path. The visible canvas requests `CanvasLayoutEngine::PortAwareSugiyama` through the layout-selection wrapper and falls back to the current barycenter view when anchors cannot be validated.
7. Components consume `AppState` and `TabManagerState` contexts to render canvas, YAML editor, inspector, schemas, search, git, and overlays. The selected-item inspector uses `components/inspector/model.rs` to derive node/field details from the current pipeline view and parsed config before RSX renders them.
8. `klinx-git` shells out to `git` and `gh` for version-control operations used by version-mode UI and git status hooks.

## Important Boundaries

- **Clinker engine boundary**: engine types and parsers are external git dependencies. Do not vendor or casually replace them.
- **Editor text boundary**: YAML text is authoritative. Parsed `PipelineConfig` is a model, not the saved document.
- **UI/model boundary**: `pipeline_view` creates UI-safe view models; components should not reimplement graph derivation.
- **Layout boundary**: `layout_model` represents ordered node, field-row, and branch ports with ranked layers and connector paths. The visible canvas requests `CanvasLayoutEngine::PortAwareSugiyama`; missing stage, branch, or field anchors fall back to the current barycenter view with `CanvasLayoutFallback` metadata. Prior research in `docs/research/2026-06-13-field-lineage-ui.md` and `docs/research/2026-06-14-route-node-visualization.md` points toward this Rust Sugiyama-style layered pass with port-aware crossing minimization and orthogonal routing.
- **Git boundary**: `klinx-git` owns repository operations; UI should avoid ad hoc shelling out.
- **Browser boundary**: `klinx-core` and `klinx-api` compile for `wasm32-unknown-unknown` and `klinx-server` hosts workspaces for the client in `web`. The client finds stages and their settings in the YAML text so that it can list and edit them, and takes every count, record, field type and error from the server. It never decides what a pipeline means. The architecture (Rust core and Axum server, React UI, workspaces as git repositories on a git host; the desktop app is retired at parity) is recorded in [decisions/0001-browser-ui-architecture.md](decisions/0001-browser-ui-architecture.md).

## Public API Surfaces Or Entry Points

- App: `app::AppShell`, `main::cli_workspace`, `state::{AppState, TabManagerState}`.
- Workspace/session: `workspace::{load_workspace, restore_session, SessionWriter, build_state_snapshot}`.
- Parsing/view: `sync::{parse_yaml, try_parse_yaml, parse_composition}`, `pipeline_view::{derive_pipeline_view, derive_resolved_pipeline_view, derive_composition_view, derive_body_view, derive_partial_pipeline_view, layout_model}`.
- YAML patching: `yaml_patch::patch_yaml_preserving_nodes`.
- Git: `klinx_git::{GitOps, GitCliOps, RepoStatus, create_pr, detect_provider}`.
- Commands: `dx serve --package klinx --platform desktop`, `cargo test --workspace`, CI commands in `.github/workflows/ci.yml`.

## Ownership, State, And Concurrency

**Verified.** `AppShell` owns all reactive signals to avoid Dioxus signal scope issues. Tabs hold plain data snapshots. Hook calls must remain unconditional and stable.

**Verified.** Parse work is debounced around editor input. Visible YAML errors settle on a longer delay than parsing to avoid flicker.

**Strong inference.** Background watchers and git refresh are intentionally conservative because Dioxus signals cannot be updated directly from arbitrary watcher threads.

## Configuration, Serialization, And Resource Loading

- Workspace config is `kiln.toml`; persisted UI/session state is `.kiln-state.json`.
- CSS is included with `include_str!("../assets/klinx.css")` and injected into the desktop webview head.
- Template YAML files are bundled in `crates/klinx-core/src/templates`.
- Example workspaces live under `examples/pipelines`.
- `saphyr-parser-bw` is directly pinned to match the span-tracking parser already used by `serde-saphyr`.

## Error Handling Strategy

**Verified.** UI-facing app helpers often return `Result<T, String>` for file and parse operations, while `klinx-git` uses a custom `GitError`. Parse diagnostics are refined in `parse_diagnostics.rs`.

**Strong inference.** Expected user-facing failures should surface as diagnostics, toasts, or result errors rather than panics. Some tests use `unwrap`/`expect` for fixtures and invariants.

## Extension Or Plugin Boundaries

No plugin system was found. The clearest extension boundaries are:

- Clinker engine dependency pin in root `Cargo.toml`.
- `GitOps` trait for future git backend replacement.
- Template YAML files and example workspaces.
- Component modules that consume shared contexts.

## Open Question Routing

Current unresolved architecture questions are tracked in `docs/ai/80_OPEN_QUESTIONS.md`. Check that registry before changing README dependency prose, placeholder UI surfaces, git status watcher refresh, or the future of the `gix_backend.rs` module.
