# AGENTS.md

## Purpose

This crate is the Klinx Dioxus desktop IDE binary. It owns the app shell, workspace/session state, tabs, YAML parse/sync, pipeline view models, the template gallery (bundled YAML lives in klinx-core), search, debug models, components, CSS, and desktop launch config.

## Responsibilities

- Launch the desktop app through `main.rs` and `app::AppShell`.
- Maintain active-tab state, global workspace/tab/git state, and session persistence.
- Parse Clinker YAML and derive canvas/inspector models.
- Preserve user-authored YAML text through editing and saving.
- Render and coordinate the IDE UI under `src/components`.

## Important Public APIs Or Entry Points

- `app::AppShell`
- `state::{AppState, TabManagerState, NavigationContext, PipelineLayoutMode}`
- `workspace::{load_workspace, restore_session, SessionWriter}`
- `sync::{try_parse_yaml, parse_composition}`
- `pipeline_view::{derive_pipeline_view, derive_composition_view, derive_partial_pipeline_view}`
- `yaml_patch::patch_yaml_preserving_nodes`

## Internal Module Map

- `main.rs`: desktop configuration, CLI workspace argument, CSS injection.
- `app.rs`: root signals, contexts, layout dispatch, parse debounce.
- `state.rs`, `tab.rs`, `workspace.rs`: state and persistence models.
- `sync.rs`, `pipeline_view/mod.rs`: desktop parse recovery on top of `klinx-core`.
- `cxl_bridge.rs`, `autodoc.rs`: CXL validation and generated documentation. Views, lineage and YAML patching live in `klinx-core/src/pipeline_view.rs` and `klinx-core/src/yaml_patch.rs`.
- CXL validation: `cxl_bridge.rs` (parser-only `validate_expr`) and `klinx-core/src/pipeline_view/field_lineage.rs` both call `cxl::parser::Parser::parse`; `components/inspector/model.rs` surfaces syntax errors as node diagnostics + CXL-section error rows.
- `components/**`: Dioxus rendering layer.
- `local_backend.rs` owns the desktop workspace API. Keep native plan resolution and diagnostics in `local_backend/native_plan.rs`. Route panel searches through `WorkspaceBackend::search`.
- Keep dialog selection in `LocalBackend` and path-aware Clinker catalog and schema operations in `local_backend/catalogs.rs`. The desktop session owns channel selection.
- `compare_json.rs` validates local comparison inputs. Keep historical reads behind `WorkspaceBackend::git` and scratch compilation in `local_backend/snapshots.rs`.
- Use `SettingsRoot` for the trusted desktop tracker directory. Session restoration must never create missing workspace directories.
- `hooks/**`: side effects for sync, git, schema, channels, and session save.

## Dependency Rules

Use root workspace dependencies and current Clinker pins from `Cargo.toml`. Do not bump Dioxus, Clinker, or add dependencies without explicit approval.

## Important Invariants

- `AppShell` owns long-lived Dioxus signals.
- Hooks must remain unconditional and stable.
- Inactive tabs store plain `TabEntry` snapshots.
- `EditSource` guards parse/sync loops.
- YAML text is authoritative for saves.
- Use node-preserving YAML patching for inspector-driven edits.

## Common Mistakes To Avoid

- Serializing `PipelineConfig` for normal saves.
- Moving hooks into conditionals or event handlers.
- Updating `yaml_text` without considering `EditSource`.
- Treating README dependency prose as more current than `Cargo.toml`.
- Treating desktop UI as covered by browser automation.

## Local Commands

- `cargo test -p klinx <filter>`
- `cargo test -p klinx-core pipeline_view`
- `cargo test -p klinx sync`
- `cargo test -p klinx-core yaml_patch`
- `cargo test -p klinx template`
- `dx serve --package klinx --platform desktop`

## Documentation Updates

Update `docs/ai/10_ARCHITECTURE.md`, `20_PROJECT_MAP.md`, `30_DESIGN_RULES.md`, and `AI_CHANGELOG.md` when this crate's architecture or invariants change.

## Approval Gates

Ask before changing Clinker/Dioxus pins, YAML preservation semantics, workspace state format, or desktop runtime behavior.

## Evidence

`main.rs`, `app.rs`, `state.rs`, `workspace.rs`, `sync.rs`, `pipeline_view/mod.rs`, `klinx-core/src/yaml_patch.rs`, `docs/perf.md`, `.github/workflows/ci.yml`, and `docs/ai`.
