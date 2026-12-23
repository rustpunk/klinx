use dioxus::prelude::*;

use crate::perf::perf_trace;
use crate::state::use_app_state;
// The blame components read git state from the tab manager directly.
use crate::state::TabManagerState;

use super::highlight::EditorPane;
use super::tokenizer::tokenize;

/// Full-height YAML sidebar with syntax-highlighted overlay and editable textarea.
///
/// Architecture: a transparent `<textarea>` sits on top of a syntax-coloured
/// `<pre>` that shows the same text with tokenized `<span>` elements. The
/// textarea captures keystrokes; the pre shows the colours. Both scroll
/// together via a shared container.
///
/// Blame gutter: toggleable column showing per-line git blame (author, time, hash).
#[component]
pub fn YamlSidebar() -> Element {
    let state = use_app_state();
    // Render `visible_errors`, not `parse_errors`: the error bar is decoupled
    // from the raw parse so it doesn't pop up or flicker mid-keystroke. It
    // settles ~500ms after typing stops and syncs immediately on tab switch /
    // file open / inspector edits (see the error-settle effect in app.rs, #43).
    let visible = (state.visible_errors)();
    // Pipeline-level hard compile errors (#189): error-severity diagnostics the
    // compile hook could not attribute to a single composition node (e.g. an E200
    // type error) surface as `node: None` entries. The error bar is their home —
    // visible regardless of selection, unlike the inspector (which renders nothing
    // without a selection). Node-attributed entries are flagged on their node and
    // not repeated here. These change only at compile cadence (after the parse
    // debounce), so they do not reintroduce the mid-keystroke churn the
    // `visible_errors` indirection prevents.
    let compile_errors = (state.composition_diagnostics)()
        .iter()
        .filter(|diagnostic| diagnostic.node.is_none())
        .map(|diagnostic| {
            if diagnostic.code.is_empty() {
                diagnostic.message.clone()
            } else {
                format!("[{}] {}", diagnostic.code, diagnostic.message)
            }
        })
        .collect::<Vec<_>>();
    let errors = visible
        .iter()
        .cloned()
        .chain(compile_errors)
        .collect::<Vec<_>>();

    // Tokenize only when the YAML text changes — not on every re-render (e.g.
    // selection or error-bar churn). `tokenize` is a pure fn of the text.
    let raw_lines = use_memo(move || {
        let text = (state.yaml_text)();
        perf_trace!(tokenize(&text), "tokenize: {} bytes", text.len())
    });
    let line_count = raw_lines.read().len().max(1);

    // Selected stage's YAML line range — recomputed only when the text,
    // selection, or parsed pipeline changes.
    let selected_range = use_memo(move || -> Option<(usize, usize)> {
        let text = (state.yaml_text)();
        let stages = state.selected_stages.read();
        let single_selected = if stages.len() == 1 {
            stages.iter().next().cloned()
        } else {
            None
        };
        drop(stages);
        let pipeline_guard = (state.pipeline).read();
        match (single_selected.as_deref(), pipeline_guard.as_ref()) {
            (Some(stage_id), Some(config)) => crate::sync::compute_yaml_ranges(&text, config)
                .get(stage_id)
                .copied(),
            _ => None,
        }
    });
    let sel_range = selected_range();

    // Schema warnings for YAML squiggles
    let _warnings = (state.schema_warnings)();

    let is_editable = true;
    let scroll_top = use_signal(|| 0u32);

    // Blame visibility state — provided as context for blame sub-components.
    let blame_visible = use_signal(|| false);
    use_context_provider(|| blame_visible);

    let section_title = "PIPELINE YAML";

    rsx! {
        div { class: "klinx-yaml-sidebar",

            // Section header with blame toggle
            div { class: "klinx-section-header",
                span { class: "klinx-diamond", "\u{25C6}" }
                span { class: "klinx-section-title", "{section_title}" }
                span { class: "klinx-section-rule" }

                BlameToggle {}
            }

            // Code area: blame gutter + line numbers + editor
            div { class: "klinx-yaml-code-area",

                BlameGutter { line_count, scroll_top }

                // Line-number gutter
                div { class: "klinx-yaml-gutter",
                    GutterRows { scroll_top,
                        for i in 0..line_count {
                            {
                                let line_num = i + 1;
                                let in_range = sel_range
                                    .is_some_and(|(s, e)| line_num >= s && line_num <= e);
                                // Check for schema warnings on this line
                                let _has_warning = false; // TODO: map warnings to line numbers
                                rsx! {
                                    div {
                                        key: "gutter-{i}",
                                        class: "klinx-yaml-line-num",
                                        "data-selected": if in_range { "true" },
                                        "{line_num}"
                                    }
                                }
                            }
                        }
                    }
                }

                // Editor container: virtualized syntax overlay + textarea.
                EditorPane {
                    lines: raw_lines,
                    selected_range: sel_range,
                    editable: is_editable,
                    scroll_top,
                }
            }

            // Parse error bar
            if !errors.is_empty() {
                div { class: "klinx-yaml-errors",
                    for (i , err) in errors.iter().enumerate() {
                        {
                            let err_text = err.clone();
                            let err_display = err.clone();
                            rsx! {
                                div { key: "err-{i}", class: "klinx-yaml-error",
                                    span { class: "klinx-yaml-error-text", "{err_display}" }
                                    button {
                                        class: "klinx-yaml-error-copy",
                                        title: "Copy error to clipboard",
                                        onclick: move |_| {
                                            let text = err_text.clone();
                                            let js = format!(
                                                "navigator.clipboard.writeText({})",
                                                serde_json::to_string(&text).unwrap_or_default(),
                                            );
                                            document::eval(&js);
                                        },
                                        "\u{2398}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// ── Blame components ────────────────────────────────────────────────────

/// Only the wrappers subscribe to scroll updates. Keep the existing row trees.
#[component]
fn GutterRows(scroll_top: Signal<u32>, children: Element) -> Element {
    let offset = scroll_top();
    rsx! {
        div { style: "transform:translateY(-{offset}px)", {children} }
    }
}

/// Blame toggle button — rendered when git is available for the workspace.
#[component]
fn BlameToggle() -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let mut blame_visible = use_context::<Signal<bool>>();

    // Initialize blame context if not already provided
    let show_blame = (blame_visible)();

    if (tab_mgr.git_state)().is_some() {
        rsx! {
            button {
                class: if show_blame { "klinx-blame-toggle klinx-blame-toggle--active" } else { "klinx-blame-toggle" },
                onclick: move |_| {
                    blame_visible.set(!show_blame);
                },
                "⑂ BLAME"
            }
        }
    } else {
        rsx! {}
    }
}

/// Blame gutter — shows per-line git blame data.
#[component]
fn BlameGutter(line_count: usize, scroll_top: Signal<u32>) -> Element {
    let tabs = use_context::<TabManagerState>();
    let state = use_app_state();
    let visible = use_context::<Signal<bool>>();
    if !visible() || tabs.git_state.read().is_none() {
        return rsx! {};
    }
    let active = tabs.active_tab_id.read();
    let entries = tabs.tabs.read();
    let target = entries
        .iter()
        .find(|tab| Some(tab.id) == *active)
        .and_then(|tab| Some((tab.file_path.clone()?, tab.saved_hash()?)));
    let Some((path, hash)) = target else {
        return rsx! {
            div { class: "klinx-blame-gutter", "Save to view blame" }
        };
    };
    if crate::file_ops::compute_hash(&state.yaml_text.read()) != hash {
        return rsx! {
            div { class: "klinx-blame-gutter", "Unsaved changes" }
        };
    }
    rsx! {
        SavedBlame {
            path,
            hash,
            line_count,
            scroll_top,
        }
    }
}

/// Mount the resource only when the gutter is open on a saved document.
#[component]
fn SavedBlame(
    path: std::path::PathBuf,
    hash: [u8; 32],
    line_count: usize,
    scroll_top: Signal<u32>,
) -> Element {
    use crate::components::version_mode::{branch_bar::use_checkout, command::use_read};
    let checkout = use_checkout(use_context::<TabManagerState>());
    let result = use_read(
        &checkout,
        &Some((path, hash)),
        |source, root, (path, hash)| source.blame(root, &path, hash),
    );
    let lines = match result {
        None => {
            return rsx! {
                div { class: "klinx-blame-gutter", "Loading blame…" }
            };
        }
        Some(Err(error)) => {
            return rsx! {
                div { class: "klinx-blame-gutter", "{error}" }
            };
        }
        Some(Ok(lines)) => lines,
    };
    rsx! {
        div { class: "klinx-blame-gutter",
            GutterRows { scroll_top,
                for i in 0..line_count {
                    {
                        let blame = lines
                            .get(i)
                            .filter(|b| b.line as usize == i + 1 && b.commit_id != "00000000");
                        let prev_blame = i.checked_sub(1).and_then(|j| lines.get(j));
                        let is_group_start = blame
                            .as_ref()
                            .map(|b| {
                                prev_blame.as_ref().map(|pb| pb.commit_id != b.commit_id).unwrap_or(true)
                            })
                            .unwrap_or(false);
                        if let Some(b) = blame {
                            let author = b.author.chars().take(8).collect::<String>();
                            let time = relative_time_short(b.timestamp);
                            let hash = b.commit_id.clone();
                            rsx! {
                                div {
                                    key: "blame-{i}",
                                    class: "klinx-blame-line",
                                    title: "{b.author} · {hash} · {b.summary}",
                                    if is_group_start {
                                        span { class: "klinx-blame-author", "{author}" }
                                        span { class: "klinx-blame-time", "{time}" }
                                        span { class: "klinx-blame-hash", "{hash}" }
                                    } else {
                                        span { class: "klinx-blame-continuation", "│" }
                                    }
                                }
                            }
                        } else {
                            rsx! {
                                div { key: "blame-{i}", class: "klinx-blame-line",
                                    span { class: "klinx-blame-uncommitted", "uncommitted" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Short relative time for blame gutter (2h, 3d, 1w, 2mo).
fn relative_time_short(timestamp: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    let diff = now - timestamp;

    if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86400 {
        format!("{}h", diff / 3600)
    } else if diff < 604800 {
        format!("{}d", diff / 86400)
    } else if diff < 2592000 {
        format!("{}w", diff / 604800)
    } else {
        format!("{}mo", diff / 2592000)
    }
}
