# Design Rules

## Core Philosophy

- **Verified:** Keep Klinx as a desktop-first Dioxus app for Clinker YAML authoring. Evidence: `README.md`, `crates/klinx/src/main.rs`, `Dioxus.toml`.
- **Verified:** Treat current manifests as dependency source of truth. Evidence: root `Cargo.toml` pins Clinker crates to `da29b5ae4`.
- **Strong inference:** Prefer preserving user-authored YAML text and comments over regenerating documents from parsed models. Evidence: `yaml_patch.rs` tests and AppShell/tab comments.

## Dependency Direction

- **Verified:** `crates/klinx` may depend on `klinx-git`; `klinx-git` must remain independent of the Dioxus app.
- **Verified:** Engine behavior comes from git-pinned Clinker crates; do not vendor engine code.
- **Verified:** UI components should consume shared app state and view models, not independently parse or derive pipeline graphs when existing helpers exist.

## Public API Rules

- **Verified:** Use `GitOps` as the git operation boundary. The desktop uses its general operations. The Linux server uses only its private checkout operations, which check the reviewed branch, commit and file again before each change.
- **Verified:** Use `pipeline_view` APIs to derive canvas-ready data.
- **Strong inference:** Keep public app APIs small; most app internals are crate-local modules in the binary crate.
- Future git backend direction is tracked in `docs/ai/80_OPEN_QUESTIONS.md`; keep the current `GitOps` trait surface stable unless that decision changes.

## Error Handling Rules

- **Verified:** `klinx-git` returns `Result<T, GitError>`.
- **Verified:** File operations and CXL/YAML UI adapters return user-facing diagnostics or string errors.
- **Strong inference:** Expected user input failures should be displayed, not panicked.
- **Verified:** Test fixtures may use `unwrap`, `expect`, and `panic!` to assert invariants.

## State, Ownership, And Concurrency

- **Verified:** `AppShell` owns Dioxus signals; child components consume contexts.
- **Verified:** Do not move hooks into conditionals or event handlers.
- **Verified:** Per-tab state lives as plain snapshots in `TabEntry`; active tab signals are swapped through `AppShell`.
- **Verified:** `EditSource` is load-bearing for avoiding parse/sync loops.
- **Verified:** Canvas drag uses non-reactive state to avoid pointer-move re-render churn.

## YAML And Pipeline Rules

- **Verified:** YAML text is authoritative for saving.
- **Verified:** Use `patch_yaml_preserving_nodes` for inspector edits. It changes only the edited note, or refuses, including when the note uses a variable or comes from an alias; never write a stage from the parsed config, which holds variable values instead of `${NAME}` references.
- **Verified:** Composition YAML is detected by root `_compose:`.
- **Verified:** `PipelineNode` variant matches should stay exhaustive; do not add broad wildcard arms around engine variants.
- **Verified:** Field lineage should use clean CXL parses; parse errors render diagnostics/rows but should not drive inferred edges. This includes control-flow *predicates*: a `Cull` `drop_group_when` or `Route` branch condition that fails `field_lineage::predicate_support` (a parse failure) infers NO INDIRECT edges — never lineage from unparseable CXL (#147).
- **Verified:** Field edges carry an INDIRECT *influence* class alongside the DIRECT value class (#147). `FieldEdgeKind` is `Passthrough`/`Access`/`Derive` (DIRECT) plus `Filter`/`GroupBy`/`JoinKey`/`Conditional` (INDIRECT, OpenLineage subtypes). `EdgeNature` is derived purely from the kind via `FieldEdgeKind::nature()` — never stored — so an illegal Direct+JoinKey state cannot exist. INDIRECT edges connect a Cull/Route/Combine predicate's support producer to every surviving output row (deduped on the full `(from,from_field,to,to_field,kind)` tuple), derive a Combine `JoinKey` from its `where_expr` (a Merge is a streamwise row UNION — `MergeMode::Concat`/`Interleave` — that performs no join and emits NO `JoinKey`), and represent the Aggregate grain as the `GroupBy` edge. All influence kinds flow through the one `node_influence_predicates` → `predicate_support` path, so a Combine join key whose two sides differ in name (`left.k1 == right.k2`) is captured and an unrelated same-named column is not. Both lineage paths (`compute_field_lineage` and `resolved_pipeline_field_lineage`) emit them via shared helpers. Evidence: `pipeline_view` Cull/Route/Combine/Aggregate INDIRECT fixtures (including the Merge-is-a-union and where_expr-not-name-collision cases) and `field_lineage` `nature`/`predicate_support` tests.
- **Verified:** Every `FieldEdge` and `FieldRow` carries a graded `Precision` tier — `Exact`/`Approximate`/`Unknown` — orthogonal to `FieldEdgeKind` and NEVER folded into it (#148). Precision is EXCLUDED from edge identity: `FieldEdge`'s hand-written `PartialEq` and the `EdgeAccumulator` dedup key are the same 5-tuple, so a value carry and its precision annotation never split one edge. Classification is centralized in the `FieldEdge::carry`/`derive`/`influence`/`conservative_fan_in` constructors (Exact = identity carry or clean fully-resolved derive; Approximate = any INDIRECT edge, an `emit each`-fanned derive, or a CXL-less Merge fan-in; `Unknown` lives on a `FieldRow` whose node's CXL failed `parse_clean`). Row precision is the worst of the edges producing it (`derive_row_precision` folds the `to` endpoint), defaulting Exact. Both lineage paths emit through the shared `emit_group_by_edges`/`push_direct`/`push_deduped` surface. Evidence: `field_lineage` precision-constructor + `worst`/slug tests and `pipeline_view` per-tier edge+row fixtures.
- **Verified:** Invalid CXL is flagged with a message + how-to-fix at edit time. `cxl_bridge::validate_expr` (parser-only, syntax) is the validation boundary; the inspector view-model (`components/inspector/model.rs`) surfaces each parse error as a `"cxl"` node diagnostic (which flips the status chip off `ok`) and as CXL-section error rows. Evidence: `cxl_bridge.rs` and `components/inspector/model.rs` tests (#141, regressed by #139).
- **Verified:** Raw Aggregate field-lineage rows are the grouped output shape: de-duplicated `group_by` keys first, then aggregate emit targets. Aggregate `group_by` keys also render as semantic input role ports above the output fields. With clean CXL, Aggregate group keys and emits derive from their source/support fields, while unrelated input fields do not pass through. Evidence: `pipeline_view` aggregate field-lineage tests and `docs/research/2026-06-17-aggregate-field-lineage-ui.md`.
- **Verified:** Route nodes expose branch ports, including default branches, rather than generic edge labels.

## UI And CSS Rules

- **Verified:** CSS class names and data attributes are part of layout behavior: `data-theme`, `data-layout`, `data-context`, and `klinx-*`.
- **Verified:** YAML overlay text must stay byte-aligned with the textarea; update `LINE_HEIGHT` in code if CSS line height changes.
- **Verified:** Canvas geometry and CSS must stay aligned with `pipeline_view` constants, node card heights, field anchors, and SVG connectors.
- **Verified:** Canvas node display modes are panel-owned projection state. `components/canvas/panel.rs` resolves global/per-node/zoom-dependent modes, applies field ranking/caps/temporary reveal rows before connector anchor resolution, and passes the projected `StageView` to `CanvasNode`. `CanvasNode` should render the supplied rows and emit display-mode actions, not independently hide field rows after anchors and card heights have been computed.
- **Verified:** Field connector colors are CSS-class driven; do not inline strokes casually. DIRECT field cables render solid; INDIRECT influence cables (#147) render ghosted + dashed via a `--indirect` modifier (driven by `FieldEdgeKind::nature()`) plus a per-kind hue class (`--filter`/`--groupby`/`--joinkey`/`--conditional`). INDIRECT cables stay collapsed-by-default — they draw only when a field is selected, through the existing hover/pin reveal gating (no always-on overlay).
- **Verified:** The post-Aggregate group grain is represented exactly once, as the `GroupBy` INDIRECT field edge — not a `FieldRow` flag (#147 retired `FieldRow::is_aggregate_grain`). `FieldRow::is_correlation_key` remains the distinct source-CK role (source-declared drivers and carried passthrough copies). Readers that need the grain derive it from incident `GroupBy` edges: the inspector "aggregate grain" badge (`is_group_by_grain`) and the canvas preview-rank/search grain set (`FieldRankSignals::aggregate_grain_by_node`). Hidden `$ck.aggregate.*` bridge fields remain filtered from normal rows.
- **Verified:** Lineage `Precision` (#148) is surfaced, not hidden. The Inspector shows a per-field precision badge (worst of the field's row precision and its incident trace-hop precisions) and a per-hop precision badge on each trace row; the edgeless empty-state keeps the preserved "No field-level lineage edges mention this field…" message. The canvas shows a hatched node-corner (`.klinx-node-precision-corner`, `data-precision` hue, node's worst field precision) revealed ONLY on selection/hover via CSS — no always-on overlay (avoid badge fatigue). Evidence: `components/inspector/model.rs` precision/empty-state tests and `components/canvas/panel.rs` `precision_corner_css_reveals_only_on_selection_or_hover`.
- **Verified:** The visible canvas requests `CanvasLayoutEngine::PortAwareSugiyama` and falls back to the current barycenter view when stage, branch, or field anchors cannot be validated. The port-aware ranker keeps every edge left-to-right while placing sources immediately before their earliest consumers instead of forcing a source-only column; same-rank ordering uses bounded predecessor/successor sweeps with semantic port scores.
- **Verified:** `PipelineView::connection_paths`, `PipelineView::field_edge_paths`, and `PipelineView::role_edge_paths` are optional, renderer-ready routes parallel to the edge vectors. They are empty for barycenter fallback views and populated by the port-aware layout path; individual empty entries fall back to endpoint-derived routing. The visible canvas intentionally repopulates lane X positions from the currently visible connector set so filtered/active subsets stay centered and do not reserve lanes for hidden edges.
- **Verified:** Visible connector channels are populated from the connector set currently being rendered, not every possible field edge. A one-connector set occupies the clean channel center; larger visible sets fan outward from that center. Node-level connector pipes use the uniform transform-orange stroke, then reserve independent visible lanes across overlapping connector groups so unrelated pipes do not visually stack. Skip-rank connectors must route every segment around rendered node rectangles; when the preferred lane would send a horizontal leg through an intermediate card, the connector adds a bounded orthogonal detour above or below that card. Unrelated independent connectors must not reuse full polyline segments; shared segments are reserved for connectors with a real shared endpoint/trunk. Connector overlays stay pointer-passive and below opaque node cards so nodes remain readable and clickable.
- **Strong inference:** Desktop UI changes need manual/headless visual review when layout or interaction changes.

## Testing Rules

- **Verified:** Run both clippy passes when claiming CI parity. The first omits `--all-targets` intentionally for dead-code coverage.
- **Verified:** The browser client has Playwright tests in `web/tests`, which CI runs. The desktop app has no automated UI tests.
- **Verified:** Use focused cargo tests for changed modules when possible, then broader workspace tests for higher-risk changes.
- **Strong inference:** Example pipelines are regression fixtures for engine compatibility.

## Performance Rules

- **Verified:** YAML parse/tokenize paths are typing-latency sensitive.
- **Verified:** `perf-trace` is the opt-in timing feature for parse/tokenize tracing.
- **Verified:** Do not remove parse debounce or visible error settle behavior without measuring.
- **Strong inference:** Avoid adding filesystem or git CLI work to hot render paths.

## Documentation Rules

- **Verified:** Update `docs/ai` when architecture, commands, invariants, or open questions change.
- **Strong inference:** Keep root and local `AGENTS.md` concise; move detailed reasoning to `docs/ai`.
- **Verified:** Do not invent past decisions. Mark weak claims as Hypothesis or Open question.

## Never Do This Unless Explicitly Approved

- Add dependencies or edit lockfiles.
- Bump Dioxus or Clinker git pins.
- Vendor Clinker engine code.
- Replace node-preserving YAML patching with full serialization for normal editor saves.
- Remove either CI clippy pass.
- Assume a browser automation UI test exists.
- Push or commit without explicit user approval.

## Ask The Human Before Changing These Areas

- Workspace dependency pins, especially Clinker and Dioxus.
- Dependency policy in `deny.toml`.
- Git backend strategy or replacement of CLI behavior.
- YAML document preservation semantics.
- Desktop platform support or Dioxus runtime configuration.
- Large visual redesigns that change CSS/layout contracts.
