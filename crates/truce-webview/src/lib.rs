mod parent;

use std::sync::{Arc, Mutex};

use truce_core::editor::{Editor, EditorBridge, PluginContext, RawWindowHandle};
use truce_params::Params;

use parent::HostParent;

const INIT_SCRIPT: &str = include_str!("init.js");

// SAFETY: WebView is only accessed from the main UI thread (Editor::open/close/idle
// and the wry IPC handler, which WebKit calls on the main thread on macOS).
struct SendableWebView(wry::WebView);
unsafe impl Send for SendableWebView {}

/// A webview embedded as a plugin editor. Created with [`WebviewEditor::new`] and
/// returned from `PluginLogic::editor()`.
///
/// In development mode, point `content` at your Vite dev server URL. For release,
/// use `WebContent::Html` with the built bundle embedded via `include_str!`.
pub struct WebviewEditor<P: Params> {
    params: Arc<P>,
    size: (u32, u32),
    content: WebContent,
    // Shared with the IPC handler so it can call evaluate_script for 'init'.
    // The Mutex never actually contends because both open() and the IPC handler
    // run on the main thread; it exists only to satisfy Send bounds.
    webview: Arc<Mutex<Option<SendableWebView>>>,
    context: Option<PluginContext<P>>,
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
            webview: Arc::new(Mutex::new(None)),
            context: None,
            last_values: Vec::new(),
        }
    }
}

impl<P: Params + 'static> Editor for WebviewEditor<P> {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn open(&mut self, parent: RawWindowHandle, context: PluginContext) {
        let typed = context.with_params(Arc::clone(&self.params));
        self.last_values = vec![f64::NAN; self.params.count()];

        let bridge: Arc<dyn EditorBridge> = Arc::clone(typed.bridge());
        let wv_for_ipc = Arc::clone(&self.webview);
        let param_count = self.params.count() as u32;

        let ipc_handler = move |req: wry::http::Request<String>| {
            let body = req.into_body();
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&body) else {
                return;
            };
            match msg["type"].as_str() {
                Some("init") => {
                    // JS page loaded and React is mounted — push the full param snapshot.
                    let guard = wv_for_ipc.lock().unwrap();
                    if let Some(wv) = guard.as_ref() {
                        for id in 0..param_count {
                            let normalized = bridge.get_param(id);
                            let plain = bridge.get_param_plain(id);
                            let formatted = bridge.format_param(id);
                            push_param(&wv.0, id, normalized, plain, &formatted);
                        }
                    }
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
            .with_devtools(true)
            .with_initialization_script(INIT_SCRIPT)
            .with_ipc_handler(ipc_handler);

        let builder = match &self.content {
            WebContent::Url(url) => builder.with_url(url.as_str()),
            WebContent::Html(html) => builder.with_html(html.as_str()),
        };

        match builder.build_as_child(&host) {
            Ok(wv) => {
                wv.open_devtools();
                *self.webview.lock().unwrap() = Some(SendableWebView(wv));
            }
            Err(e) => log::error!("truce-webview: failed to create webview: {e}"),
        }

        self.context = Some(typed);
    }

    fn close(&mut self) {
        *self.webview.lock().unwrap() = None;
        self.context = None;
    }

    // idle() is called by some hosts (e.g. AAX) at ~60fps and pushes param
    // changes from the host back to JS (e.g. preset load, automation).
    // Hosts that don't call idle() still work for JS→Rust because the IPC
    // handler calls the bridge directly, and 'init' pushes the initial snapshot.
    fn idle(&mut self) {
        let Some(ctx) = &self.context else { return };
        let guard = self.webview.lock().unwrap();
        let Some(wv) = guard.as_ref() else { return };

        let count = self.last_values.len() as u32;
        let mut updates: Vec<(u32, f64, f64, String)> = Vec::new();

        for id in 0..count {
            let normalized = ctx.bridge().get_param(id);
            if (normalized - self.last_values[id as usize]).abs() > 1e-9 {
                let plain = ctx.bridge().get_param_plain(id);
                let formatted = ctx.bridge().format_param(id);
                updates.push((id, normalized, plain, formatted));
            }
        }

        for (id, normalized, plain, formatted) in updates {
            self.last_values[id as usize] = normalized;
            push_param(&wv.0, id, normalized, plain, &formatted);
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
