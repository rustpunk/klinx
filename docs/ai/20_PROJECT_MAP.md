# Project Map

## Workspace

| Path | Purpose | Important files | Dependencies | Tests/examples | Confidence |
| --- | --- | --- | --- | --- | --- |
| `Cargo.toml` | Rust workspace root and shared dependency pins | workspace members, release profile, Clinker git deps | Rust 1.91 via `rust-toolchain.toml`; Dioxus `=0.7.4`; Clinker rev `cc691ea37` | CI commands use workspace | High |
| `crates/klinx` | Dioxus desktop IDE binary | `src/main.rs`, `src/app.rs`, `src/state.rs`, `src/workspace.rs`, `Dioxus.toml`, `assets/klinx.css` | Dioxus desktop, Clinker crates, `klinx-git`, `tokio`, `notify`, `serde`, `petgraph`, `rfd` | many in-file unit tests; `tests/fixtures/large_pipeline.yaml` | High |
| `crates/klinx-git` | Git/VCS abstraction library | `src/lib.rs`, `src/ops.rs`, `src/gix_backend.rs`, `src/provider.rs`, `src/types.rs` | `tokio` declared; runtime `git` and `gh` CLI tools | unit tests in backend/provider modules | High |
| `crates/klinx-core` | Portable pipeline views, field lineage, layout, diagnostics and YAML patching | `src/pipeline_view.rs`, `src/sync.rs`, `src/yaml_patch.rs` | `clinker-plan`, `cxl`, `petgraph` | in-file tests, `tests/` | High |
| `crates/klinx-api` | Compile messages and workspace contracts | `src/lib.rs`, `src/compile.rs`, `src/v1.rs` | `serde` | `tests/` | High |
| `crates/klinx-server` | Linux workspace server | `src/linux.rs`, `src/compile.rs`, `src/service.rs`, `src/storage.rs`, `src/crypto.rs` | `axum`, `reqwest`, `graviola`, `rustix`, Clinker crates | in-file and `src/service/tests.rs` | High |
| `web` | Browser client | `src/Workbench.tsx`, `src/pipeline.ts`, `src/yaml.ts`, `src/edits.ts`, `src/useRuns.ts` | React, CodeMirror, Vite | `tests/` (Playwright against the real server) | High |
| `deploy/demo` | Public demo: start page, Pages worker, service units | `start.mjs`, `worker.js`, `build.sh`, `release.sh` | Pages, systemd | none; see [../server.md](../server.md#public-demo) | Medium |
| `examples/pipelines` | Sample Clinker workspace | `kiln.toml`, `*.yaml`, `compositions`, `channels`, `data`, `retract-demo` | parsed by app/engine | parse-checked from `template.rs` tests | High |
| `.github/workflows/ci.yml` | CI gate | Linux `check` job (fmt, both clippy passes, test) and `deny` on every PR/push; manual `desktop` job (Linux/macOS/Windows clippy, test, Dioxus CLI install, desktop bundle) | Linux WebKitGTK/GTK/xdo packages | desktop coverage only on manual runs while the browser UI is built | High |
| `docs/perf.md` | Manual performance measurement guide | large fixture, `perf-trace` workflow | `perf-trace` feature | fixture path in `crates/klinx/tests/fixtures` | High |
| `docs/research` | Research/planning notes | field lineage and route visualization notes | source facts may need revalidation | planning evidence, not always current | Medium |

## `crates/klinx` Source Areas

| Area | Purpose | Important modules/files | Internal dependencies | Tests/examples | Confidence |
| --- | --- | --- | --- | --- | --- |
| App shell/state | Own Dioxus signals, tabs, navigation, layouts, overlays | `main.rs`, `app.rs`, `state.rs`, `tab.rs` | components, hooks, workspace, sync | app behavior mostly covered indirectly | High |
| Workspace/session | Workspace manifests, state persistence, restore, channel discovery | `workspace.rs` | `dirs`, `toml`, `serde_json`, tab/state types | examples workspace, session paths | High |
| Sync/parsing | YAML parse routing, composition detection, partial views, node YAML ranges/splicing | `sync.rs`, `klinx-core/src/{sync,parse_diagnostics}.rs` | Clinker plan/yaml, pipeline view | composition, range/splice, and parse diagnostic tests | High |
| Pipeline view | Canvas model, current layout, future port-aware layout model, route ports, composition views, field lineage integration | `pipeline_view/mod.rs` over `klinx-core/src/pipeline_view.rs` and `klinx-core/src/pipeline_view/{field_lineage,layout_model}.rs` | Clinker plan/exec/schema, CXL, petgraph | extensive in-file tests | High |
| YAML patching | Preserve document structure when inspector edits parsed model | `klinx-core/src/yaml_patch.rs` | Clinker YAML serializer/parser | preservation and refusal tests | High |
| Components | Dioxus rendering for all UI surfaces | `components/**`, `components/inspector/model.rs`, `assets/klinx.css` | app/state contexts, pipeline models, git, schema/search/template helpers | component-adjacent helper tests | High |
| Hooks | Side effects for channels, git, pipeline sync, schema index, session persistence | `hooks/**` | state/workspace/git/schema/sync | mostly behavior comments and indirect coverage | Medium |
| Templates/examples | Bundled template metadata and example loading | `template.rs`, `klinx-core/src/templates/*.yaml` | Clinker parser, filesystem examples | template and vendored example parse tests | High |
| Search | Text and structural search over YAML files | `search.rs`, `components/search_panel/**` | regex, workspace paths, Clinker parse helpers | search unit tests | High |
| Autodoc/schematics | Generated stage docs and CXL statement summaries | `autodoc.rs`, `components/schematics/**`, `components/inspector/drawer_docs.rs` | Clinker config, heuristic CXL parsing | autodoc tests | High |
| Debug/run state | Data models for run/debug views | `debug_state.rs`, `components/run_log/**` | Dioxus contexts | extensive `debug_state.rs` tests | High |

## `crates/klinx-git` Modules

| Module | Purpose | Important APIs | Tests | Confidence |
| --- | --- | --- | --- | --- |
| `lib.rs` | Public exports and crate purpose | reexports `GitCliOps`, `GitOps`, types, provider helpers | doctest target exists | High |
| `ops.rs` | Git operation trait and error type | `GitOps`, `GitError`; branch switch, stash and conflict methods for the desktop; private checkout methods (`pipeline_*`, `yaml_*`, hosted clone, fetch and push) for the Linux server | consumed by desktop and server | High |
| `gix_backend.rs` | CLI-backed git implementation | `GitCliOps::{discover, discover_with_binary, root}` | parse/status/discover/log/blame tests | High |
| `gix_backend/pipeline.rs`, `gix_backend/pipeline/` | Reviewed single-file commit, branch switch and fast-forward on private Linux checkouts | reached through `GitOps` | in-file tests | High |
| `gix_backend/hosted.rs` | Authenticated clone, fetch and push for GitHub and Tangled | reached through `GitOps` | in-file tests | High |
| `gix_backend/limited.rs` | Deadline, output cap and process group shutdown for private Git commands | crate-internal | `limited/tests.rs` | High |
| `provider.rs` | Remote/provider parsing and PR creation | `detect_provider`, `parse_remote_url`, `create_pr` | provider URL tests | High |
| `types.rs` | Status, branch, log, blame, stash, conflict and private checkout DTOs | `RepoStatus`, `FileStatus`, `StatusKind`, `CommitInfo`, `StashEntry`, `ConflictEntry`, `PipelineStatus`, `Incoming`, `YamlRevision` | used in desktop and server | High |

## Architecturally Important External Dependencies

- `dioxus =0.7.4`: desktop UI framework.
- `cxl`, `clinker-plan`, `clinker-exec`, `clinker-core-types`, `clinker-record`, `clinker-schema`, `clinker-channel`, `clinker-lineage`: engine surface from Clinker git rev `cc691ea37`.
- `serde-saphyr` and `saphyr-parser-bw`: YAML parsing and span/token support.
- `petgraph`: compiled composition body views.
- `notify`: filesystem watching.
- `rfd`: native file dialogs.
- `klinx-git`: local git abstraction crate.
- Runtime tools: `git`, `gh`, Dioxus CLI `dx`.

## Evidence

Evidence sources include `Cargo.toml`, `crates/klinx/Cargo.toml`, `crates/klinx-git/Cargo.toml`, `README.md`, `CLAUDE.md`, `.github/workflows/ci.yml`, `docs/perf.md`, `examples/README.md`, module declarations in `main.rs`, component exports in `components/mod.rs`, hook exports in `hooks/mod.rs`, and in-file test names found under `crates/**/src`.
