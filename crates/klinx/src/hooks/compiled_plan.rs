//! Compile the active pipeline into a [`CompiledPlan`] so the composition
//! drill, the in-context body overlay (#171), and the inspector provenance
//! panel light up in the live app (#184).
//!
//! `compiled_plan` was initialized to `None` and never written outside test
//! fixtures, so every consumer that reads it (`resolve_composition_frame`,
//! `body_overlay`, `provenance`) silently took the no-plan path. This hook owns
//! the single side effect that populates it.
//!
//! The effect is a sibling of the schema-validation effect in
//! [`crate::hooks::pipeline_sync`]: it keys on `(pipeline, workspace,
//! active_file)` and re-derives whenever any of them changes. `pipeline` is
//! already debounced upstream (the ~150ms parse debounce in `AppShell`), so
//! compile runs at most once per typing pause, never per keystroke. A pipeline
//! with no composition nodes skips the workspace `.comp.yaml` scan entirely, so
//! the common case is cheap.
//!
//! The compile itself runs **off the render thread**. A composition pipeline
//! drives the engine's recursive workspace `.comp.yaml` scan, which is too heavy
//! to run synchronously inside `use_effect` on the desktop UI thread — doing so
//! blocks rendering on every debounced parse. Instead the owned
//! [`PipelineConfig`] is moved into [`tokio::task::spawn_blocking`] (Dioxus
//! desktop's `spawn` runs futures in a tokio runtime context), and only the
//! cheap `compiled_plan.set` happens back on the UI thread. This relies on
//! `CompiledPlan: Send + Sync` and `PipelineConfig: Send + Sync` (asserted by the
//! `const _` below) so the config can cross the thread boundary and the plan can
//! come back.
//!
//! Each compile carries a monotonic **generation**. The effect bumps the
//! generation at the start of EVERY run — including the no-pipeline / no-anchor
//! clears, not just dispatches — and the async continuation drops its result if a
//! newer run has since occurred, so a slow in-flight compile can never clobber a
//! newer pipeline's plan nor resurrect a stale plan over a clear. The generation
//! and `compiled_plan` signals are read only via `.peek()` inside the
//! effect/async block, so the effect does not subscribe to them and cannot loop.

use std::path::PathBuf;
use std::sync::Arc;

use dioxus::prelude::*;

use crate::local_backend::native_plan::{CompileAnchor, CompileOutcome};
use clinker_plan::config::PipelineConfig;
use clinker_plan::plan::CompiledPlan;

use crate::state::CompositionDiagnostic;
use crate::workspace::Workspace;

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CompiledPlan>();
    assert_send_sync::<PipelineConfig>();
};

/// Wire the active pipeline → `compiled_plan` compile effect.
///
/// Compositions resolve against the workspace root (the recursive `.comp.yaml`
/// signature scan) and the active file's workspace-relative directory (relative
/// `use:` paths — see [`CompileAnchor`]). Without a workspace, a saved file
/// still compiles against its own directory so provenance
/// lights up for single-file pipelines too. When there is no pipeline, nothing to
/// anchor compilation, or the pipeline fails to compile, the signal is cleared to
/// `None`; every reader already tolerates `None` by taking the no-plan path.
///
/// The compile runs off the render thread (`spawn_blocking`) under a generation
/// guard; see the module docs. `active_file` is a deduping [`Memo`] (built in
/// `AppShell`) over the active tab's path, so a Save-As — which writes the
/// `tabs` signal — re-fires this effect, while unrelated tab-snapshot churn does
/// not.
///
/// Composition / compile diagnostics ride through `composition_diagnostics` under
/// the same generation guard, so the canvas / inspector can flag the offending
/// node (or the YAML error bar a pipeline-level failure) instead of silently
/// no-opping. Two paths feed it:
/// - **Non-fatal (#187):** a successful compile returns the E101–E109 diagnostics
///   for any `composition` node whose `use:` failed to bind; the plan is still
///   set, the node flagged.
/// - **Hard failure (#189):** a failed compile (E111 empty-body, E200 type error,
///   …) carries no plan, but its error-severity diagnostics are still surfaced
///   (the plan is cleared, the diagnostics set). They are cleared only when there
///   is nothing to compile or the blocking compile panics.
///
/// All signals are passed by value (`Signal<T>` / `Memo<T>` are `Copy`).
pub fn use_compiled_plan(
    pipeline: Signal<Option<PipelineConfig>>,
    workspace: Signal<Option<Workspace>>,
    active_file: Memo<Option<PathBuf>>,
    mut compiled_plan: Signal<Option<Arc<CompiledPlan>>>,
    mut composition_diagnostics: Signal<Vec<CompositionDiagnostic>>,
) {
    // Monotonic compile generation. Declared once, before the effect, so it
    // survives across re-runs and lets a newer dispatch invalidate an older
    // in-flight compile. Read only via `.peek()` inside the effect/async block
    // so the effect never subscribes to it.
    let mut compile_gen = use_signal(|| 0u64);

    use_effect(move || {
        // Subscribe to the three inputs that change the compiled output. A tab
        // switch resets `pipeline` (from the arriving tab's snapshot); a Save-As
        // changes `active_file`. Both correctly re-fire the compile.
        let pl = (pipeline)();
        let ws = (workspace)();
        let af = (active_file)();

        // Bump the generation FIRST — before the early-return clears below — so
        // that EVERY effect run, including the no-pipeline / no-anchor clears,
        // supersedes any in-flight compile. Otherwise a slow compile dispatched
        // under a prior valid pipeline would, on resume, still match its
        // generation and resurrect a stale plan over a clear (e.g. the user
        // breaks the YAML while a compile is in flight → `pipeline` → None →
        // clear → the old compile lands a body for a pipeline that no longer
        // parses). Read via `.peek()` so the effect never subscribes to it.
        let generation = *compile_gen.peek() + 1;
        compile_gen.set(generation);

        // Own the config — it moves into `spawn_blocking` below, so it cannot be
        // a borrow into `pl`.
        let Some(config) = pl else {
            // No pipeline (parse error / partial / empty tab): nothing to
            // compile. Clear so a stale plan never lingers under a freshly
            // broken pipeline.
            clear_plan(&mut compiled_plan);
            clear_diagnostics(&mut composition_diagnostics);
            return;
        };

        let Some(anchor) = CompileAnchor::new(ws.map(|w| w.root), af) else {
            // Neither a workspace nor a saved file to anchor compilation against
            // (an unsaved scratch tab) — nothing to compile.
            clear_plan(&mut compiled_plan);
            clear_diagnostics(&mut composition_diagnostics);
            return;
        };

        // Run the heavy compile off the UI thread. Only the `spawn_blocking`
        // closure runs on the blocking pool; the async continuation (the
        // generation check and the `compiled_plan` write) resumes on the Dioxus
        // desktop executor that polls `spawn` — the same thread that owns the
        // signal — so writing `compiled_plan` here is sound.
        spawn(async move {
            // `spawn_blocking(...).await` is `Err` only if the blocking compile
            // panicked (a `JoinError`); `CompileAnchor::compile` always returns a
            // `CompileOutcome`, never a sentinel `None`.
            let outcome = tokio::task::spawn_blocking(move || anchor.compile(&config))
                .await
                .ok();

            // A newer compile — or a clear — was dispatched while this one ran;
            // drop its result so it cannot clobber the fresher state.
            if *compile_gen.peek() != generation {
                return;
            }

            match outcome {
                // Successful compile: a plan plus any non-fatal composition
                // diagnostics (#187). Set-if-changed so a clean compile (the
                // common case, empty diagnostics) does not notify the
                // canvas/inspector on every debounced re-compile.
                Some(CompileOutcome {
                    plan: Some(plan),
                    diagnostics,
                }) => {
                    compiled_plan.set(Some(plan));
                    set_diagnostics(&mut composition_diagnostics, diagnostics);
                }
                // Hard compile failure (#189): there is no plan, but the
                // error-severity diagnostics still ride through
                // `composition_diagnostics` so the canvas flags the offending
                // composition node and the YAML error bar explains a
                // pipeline-level failure — instead of a silent drop to the raw
                // fallback. Clear the plan so resolved-mode readers take the
                // no-plan path.
                Some(CompileOutcome {
                    plan: None,
                    diagnostics,
                }) => {
                    clear_plan(&mut compiled_plan);
                    set_diagnostics(&mut composition_diagnostics, diagnostics);
                }
                // The blocking compile panicked: nothing trustworthy to show.
                // Clear both so dependent surfaces take the no-plan path.
                None => {
                    clear_plan(&mut compiled_plan);
                    clear_diagnostics(&mut composition_diagnostics);
                }
            }
        });
    });
}

/// Clear `compiled_plan` only when one is currently set, so a run with nothing
/// to compile never notifies readers redundantly. Shared by the synchronous
/// no-pipeline / no-anchor early returns and the async compile-failure branch
/// (the success path is deliberately unguarded — a fresh plan always carries new
/// information).
fn clear_plan(compiled_plan: &mut Signal<Option<Arc<CompiledPlan>>>) {
    if compiled_plan.peek().is_some() {
        compiled_plan.set(None);
    }
}

/// Clear composition diagnostics only when some are currently set, so a run with
/// nothing to compile never notifies readers redundantly. Mirrors [`clear_plan`].
fn clear_diagnostics(diagnostics: &mut Signal<Vec<CompositionDiagnostic>>) {
    if !diagnostics.peek().is_empty() {
        diagnostics.set(Vec::new());
    }
}

/// Replace composition diagnostics only when they differ from the current set.
/// A clean compile (the common case) yields an empty `next`, so this no-ops when
/// the signal is already empty — keeping a debounced re-compile from re-rendering
/// the canvas/inspector on every keystroke pause.
fn set_diagnostics(
    diagnostics: &mut Signal<Vec<CompositionDiagnostic>>,
    next: Vec<CompositionDiagnostic>,
) {
    if *diagnostics.peek() != next {
        diagnostics.set(next);
    }
}
