mod parent;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use truce_core::editor::{Editor, EditorBridge, PluginContext, RawWindowHandle};
use truce_params::Params;

use parent::HostParent;

const INIT_SCRIPT: &str = include_str!("init.js");

/// A webview embedded as a plugin editor. Created with [`WebviewEditor::new`] and
/// returned from `PluginLogic::editor()`.
///
/// In development mode, point `content` at your Vite dev server URL. For release,
/// use `WebContent::Html` with the built bundle embedded via `include_str!`.
pub struct WebviewEditor<P: Params> {
    params: Arc<P>,
    size: (u32, u32),
    content: WebContent,
    webview: Option<SendableWebView>,
    context: Option<PluginContext<P>>,
    // Signals that JS sent 'init' — push all params on the next idle() tick.
    // Set from the IPC handler (potentially a different thread), read in idle().
    needs_init: Arc<AtomicBool>,
    // Cached normalized values; diff-checked each idle() tick.
    last_values: Vec<f64>,
}

/// Content to load in the webview.
pub enum WebContent {
    /// Load a URL. Use `"http://localhost:5173"` for Vite dev server.
    Url(String),
    /// Load an inline HTML string. Useful for embedding the built bundle.
    Html(String),
}

impl<P: Params + 'static> WebviewEditor<P> {
    pub fn new(params: Arc<P>, size: (u32, u32), content: WebContent) -> Self {
        Self {
            params,
            size,
            content,
            webview: None,
            context: None,
            needs_init: Arc::new(AtomicBool::new(false)),
            last_values: Vec::new(),
        }
    }
}

// SAFETY: WebView is only accessed from the main UI thread via Editor::open/close/idle.
// All plugin hosts call these methods on the main thread.
struct SendableWebView(wry::WebView);
unsafe impl Send for SendableWebView {}

impl<P: Params + 'static> Editor for WebviewEditor<P> {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn open(&mut self, parent: RawWindowHandle, context: PluginContext) {
        let typed = context.with_params(Arc::clone(&self.params));
        self.last_values = vec![f64::NAN; self.params.count()];
        self.needs_init.store(false, Ordering::Relaxed);

        // Clone the bridge so the IPC handler can call it directly.
        // EditorBridge is Send + Sync, so this is safe across threads.
        let bridge: Arc<dyn EditorBridge> = Arc::clone(typed.bridge());
        let needs_init = Arc::clone(&self.needs_init);

        let ipc_handler = move |req: wry::http::Request<String>| {
            let body = req.into_body();
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&body) else {
                return;
            };
            match msg["type"].as_str() {
                Some("init") => {
                    needs_init.store(true, Ordering::Relaxed);
                }
                Some("begin_edit") => {
                    let id = msg["id"].as_u64().unwrap_or(0) as u32;
                    bridge.begin_edit(id);
                }
                Some("set_param") => {
                    let id = msg["id"].as_u64().unwrap_or(0) as u32;
                    let val = msg["value"].as_f64().unwrap_or(0.0);
                    bridge.set_param(id, val);
                }
                Some("end_edit") => {
                    let id = msg["id"].as_u64().unwrap_or(0) as u32;
                    bridge.end_edit(id);
                }
                _ => {}
            }
        };

        let host = HostParent(parent);
        let (w, h) = self.size;

        let builder = wry::WebViewBuilder::new()
            .with_bounds(wry::Rect {
                position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(),
                size: wry::dpi::LogicalSize::new(w as f64, h as f64).into(),
            })
            .with_devtools(cfg!(debug_assertions))
            .with_initialization_script(INIT_SCRIPT)
            .with_ipc_handler(ipc_handler);

        let builder = match &self.content {
            WebContent::Url(url) => builder.with_url(url.as_str()),
            WebContent::Html(html) => builder.with_html(html.as_str()),
        };

        match builder.build_as_child(&host) {
            Ok(wv) => {
                #[cfg(debug_assertions)]
                wv.open_devtools();
                self.webview = Some(SendableWebView(wv));
            }
            Err(e) => log::error!("truce-webview: failed to create webview: {e}"),
        }

        self.context = Some(typed);
    }

    fn close(&mut self) {
        self.webview = None;
        self.context = None;
    }

    // idle() is called by some hosts (e.g. AAX) at ~60fps. When available it pushes
    // param changes to JS. Hosts that don't call idle() still work for JS→Rust
    // (parameter changes) because the IPC handler calls the bridge directly.
    fn idle(&mut self) {
        if self.context.is_none() || self.webview.is_none() {
            return;
        }

        if self.needs_init.swap(false, Ordering::Relaxed) {
            self.push_all_params();
        } else {
            self.push_changed_params();
        }
    }
}

impl<P: Params + 'static> WebviewEditor<P> {
    fn push_all_params(&mut self) {
        let count = self.last_values.len() as u32;
        let updates: Vec<(u32, f64, f64, String)> = (0..count)
            .filter_map(|id| {
                let ctx = self.context.as_ref()?;
                let normalized = ctx.bridge().get_param(id);
                let plain = ctx.bridge().get_param_plain(id);
                let formatted = ctx.bridge().format_param(id);
                Some((id, normalized, plain, formatted))
            })
            .collect();

        for (id, normalized, plain, formatted) in updates {
            self.last_values[id as usize] = normalized;
            if let Some(wv) = &self.webview {
                push_param(&wv.0, id, normalized, plain, &formatted);
            }
        }
    }

    fn push_changed_params(&mut self) {
        let count = self.last_values.len() as u32;
        let updates: Vec<(u32, f64, f64, String)> = (0..count)
            .filter_map(|id| {
                let ctx = self.context.as_ref()?;
                let normalized = ctx.bridge().get_param(id);
                let prev = self.last_values[id as usize];
                if (normalized - prev).abs() <= 1e-9 {
                    return None;
                }
                let plain = ctx.bridge().get_param_plain(id);
                let formatted = ctx.bridge().format_param(id);
                Some((id, normalized, plain, formatted))
            })
            .collect();

        for (id, normalized, plain, formatted) in updates {
            self.last_values[id as usize] = normalized;
            if let Some(wv) = &self.webview {
                push_param(&wv.0, id, normalized, plain, &formatted);
            }
        }
    }
}

fn push_param(wv: &wry::WebView, id: u32, normalized: f64, plain: f64, formatted: &str) {
    let fmt_json = serde_json::to_string(formatted).unwrap_or_default();
    let script = format!(
        "window.__truce__&&window.__truce__._onParam({id},{normalized},{plain},{fmt_json})"
    );
    if let Err(e) = wv.evaluate_script(&script) {
        log::warn!("truce-webview: evaluate_script failed: {e}");
    }
}
