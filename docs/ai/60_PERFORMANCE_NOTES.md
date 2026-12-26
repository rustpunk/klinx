# Performance Notes

Do not optimize from this document alone. Use `docs/perf.md`, targeted profiling, and user-visible measurements.

## YAML Editing Path

- **Area/module:** `app.rs`, `sync.rs`, `components/yaml_sidebar/**`, `docs/perf.md`.
- **Why sensitive:** Typing latency depends on parse frequency, tokenization, and rendered line count.
- **Existing choices:** Parse debounce around 150ms; visible error settle around 500ms; YAML tokenization/rendering uses memoization and virtualization; `perf-trace` prints tokenize and parse timings.
- **Avoid:** Parsing on every re-render, removing debounce, changing textarea/highlight alignment casually.
- **Hooks:** `dx serve --package klinx --features perf-trace`; large fixture `crates/klinx/tests/fixtures/large_pipeline.yaml`.
- **Confidence:** High.
- **Evidence:** `docs/perf.md`, `app.rs` comments, YAML sidebar component/tokenizer reports.

## Canvas Layout And Field Lineage

- **Area/module:** `pipeline_view.rs`, `pipeline_view/field_lineage.rs`, `components/canvas/**`.
- **Why sensitive:** Large pipelines and wide schemas stress graph derivation, field edge computation, hover/pin filtering, and SVG connector rendering.
- **Existing choices:** Progressive field-lineage disclosure rather than drawing all field edges; hover is one-hop, click is transitive; canvas drag uses non-reactive state; wide-schema and adaptive display-mode nodes project their field rows through panel-owned mode/filter/load-more state before connector anchor resolution, so visible rows and field anchors stay derived from the same displayed row set.
- **Avoid:** Globally rendering all field edges, doing graph derivation inside components, adding pointer-move signal churn, or slicing/collapsing field rows only in `CanvasNode` after the panel has already resolved anchors.
- **Hooks:** `cargo test -p klinx-core pipeline_view`, `cargo test -p klinx-core field_lineage`, manual canvas review.
- **Confidence:** High.
- **Evidence:** `pipeline_view` tests, field lineage docs/research, component report.

## The 3D View Of The Browser Client

- **Area/module:** `web/src/scene.ts`, `web/src/Holo.tsx`.
- **Why sensitive:** It draws again for every movement of a finger, also on phones.
- **Existing choices:** Drawing only while something moves; coarse bars for the glow and the floor; fewer pixels on small screens and when frames take long; names placed only when the picture rests; React not involved in a frame.
- **Avoid:** React state per frame, measuring elements in a pointer event, a second canvas of full size.
- **Hooks:** Chrome's CPU throttling. With 18 steps at phone size, slowed six times, the script of a frame took 2.5 ms (median) while dragging. The time a phone's graphics chip needs has not been measured.
- **Confidence:** Medium.
- **Evidence:** measured on 2026-12-26 in headless Chrome, which draws in software.

## Startup And First Paint

- **Area/module:** `main.rs`, `assets/klinx.css`, `docs/perf.md`.
- **Why sensitive:** Desktop webview startup and CSS loading affect time-to-content.
- **Existing choices:** CSS is inlined into the head; window starts hidden and is revealed after first mounted frame; Linux DMABUF renderer is disabled unless explicitly set.
- **Avoid:** Reintroducing late CSS asset loading or visible unstyled window startup without measuring.
- **Hooks:** manual cold-start measurement in `docs/perf.md`; `scripts/shot.sh` for render capture.
- **Confidence:** High.
- **Evidence:** `main.rs` comments and `docs/perf.md`.

## File Explorer And Search

- **Area/module:** `components/file_explorer/**`, `search.rs`.
- **Why sensitive:** Filesystem walks and YAML scans can block UI for large workspaces.
- **Existing choices:** File explorer build/flatten is split and memoized; search has focused matching helpers.
- **Avoid:** Rewalking disk on expand/collapse; making search broader or recursive without checking UI responsiveness.
- **Hooks:** `cargo test -p klinx file_explorer`, `cargo test -p klinx search`.
- **Confidence:** Medium.
- **Evidence:** component explorer report, search tests.

## Git Operations

- **Area/module:** `crates/klinx-git`, `components/version_mode/**`, `hooks/git_state.rs`.
- **Why sensitive:** Current implementation shells out repeatedly to `git`; log, blame, status, and provider commands can be slow.
- **Existing choices:** Git operations are behind `GitOps`; current implementation favors CLI/credential-helper reliability. Private checkout commands stop after 10 seconds or 8 MiB of output, and hosted network transfers stop after 120 seconds. Git gets a termination signal and 500 ms to remove its lock files before it is killed.
- **Avoid:** Adding ad hoc git shellouts in UI components; running expensive git commands in render paths.
- **Hooks:** `cargo test -p klinx-git`; manual repo workflows.
- **Confidence:** Medium-High.
- **Evidence:** `klinx-git` explorer report, `GitOps`, git UI call sites.

## Debug/Run Data Display

- **Area/module:** `debug_state.rs`, `components/run_log/**`.
- **Why sensitive:** Large nested values and row sets can be expensive to display.
- **Existing choices:** Compact cell display truncates nested values by depth.
- **Avoid:** Rendering full nested data structures by default.
- **Hooks:** `cargo test -p klinx debug_state`.
- **Confidence:** Medium.
- **Evidence:** `debug_state.rs` tests and comments.
