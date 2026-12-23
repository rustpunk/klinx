/// Toast notification overlay with auto-dismiss.
///
/// Anchored bottom-right, 16px from the edges, auto-dismissing after 5s.
/// Verdigris accent for success, oxide-red for errors. Click to dismiss early.
use dioxus::prelude::*;

/// Toast state: message text + CSS accent color + auto-dismiss duration.
#[derive(Clone, Debug)]
pub struct ToastState {
    pub message: String,
    pub accent: &'static str,
    pub dismiss_ms: u64,
}

/// Show a success toast (verdigris, 3s).
pub fn toast_success(signal: &mut Signal<Option<ToastState>>, message: impl Into<String>) {
    signal.set(Some(ToastState {
        message: message.into(),
        accent: "#43B3AE",
        dismiss_ms: 3000,
    }));
}

/// Show an error toast (oxide-red, 5s).
pub fn toast_error(signal: &mut Signal<Option<ToastState>>, message: impl Into<String>) {
    signal.set(Some(ToastState {
        message: message.into(),
        accent: "#B7410E",
        dismiss_ms: 5000,
    }));
}

/// Toast overlay — renders the current toast message if any, with auto-dismiss.
#[component]
pub fn ToastOverlay() -> Element {
    let mut toast: Signal<Option<ToastState>> = use_context();
    let current = (toast)();

    // Replacing or dismissing a notification cancels its previous timer.
    // A completed Fetch must not hide a later Pull result or save conflict.
    use_resource(move || {
        let delay = toast.read().as_ref().map(|t| t.dismiss_ms);
        async move {
            if let Some(ms) = delay {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                toast.set(None);
            }
        }
    });

    if let Some(t) = current {
        rsx! {
            div {
                class: "klinx-toast",
                style: "border-left-color: {t.accent};",
                onclick: move |_| {
                    toast.set(None);
                },
                "{t.message}"
            }
        }
    } else {
        rsx! {}
    }
}
