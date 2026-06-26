mod parent;

use std::sync::{Arc, mpsc};

use truce_core::editor::{Editor, IntoEditor, PluginContext, RawWindowHandle};
use truce_params::Params;

use parent::HostParent;

const INIT_SCRIPT: &str = include_str!("init.js");

enum IpcMsg {
    Init,
    BeginEdit(u32),
    SetParam(u32, f64),
    EndEdit(u32),
}

/// A webview embedded as a plugin editor. Created with [`WebviewEditor::new`] and
/// returned from `PluginLogic::editor()`.
///
/// In development mode, point `content` at your Vite dev server URL. For release,
/// use `WebContent::Html` with the built bundle embedded via `include_str!`.
pub struct WebviewEditor<P: Params> {
    params: Arc<P>,
    size: (u32, u32),
    content: WebContent,
    // Option<SendableWebView> is None between open/close cycles.
    webview: Option<SendableWebView>,
    context: Option<PluginContext<P>>,
    tx: mpsc::SyncSender<IpcMsg>,
    rx: mpsc::Receiver<IpcMsg>,
    // Cached normalized values; diff-checked each idle() tick to avoid flooding
    // evaluate_script with no-op updates.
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
        let (tx, rx) = mpsc::sync_channel(64);
        Self {
            params,
            size,
            content,
            webview: None,
            context: None,
            tx,
            rx,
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

        let tx = self.tx.clone();
        let ipc_handler = move |req: wry::http::Request<String>| {
            let body = req.into_body();
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&body) else {
                return;
            };
            let _ = match msg["type"].as_str() {
                Some("init") => tx.try_send(IpcMsg::Init),
                Some("begin_edit") => {
                    let id = msg["id"].as_u64().unwrap_or(0) as u32;
                    tx.try_send(IpcMsg::BeginEdit(id))
                }
                Some("set_param") => {
                    let id = msg["id"].as_u64().unwrap_or(0) as u32;
                    let val = msg["value"].as_f64().unwrap_or(0.0);
                    tx.try_send(IpcMsg::SetParam(id, val))
                }
                Some("end_edit") => {
                    let id = msg["id"].as_u64().unwrap_or(0) as u32;
                    tx.try_send(IpcMsg::EndEdit(id))
                }
                _ => Ok(()),
            };
        };

        let host = HostParent(parent);
        let (w, h) = self.size;

        let builder = wry::WebViewBuilder::new_as_child(&host)
            .with_bounds(wry::Rect {
                position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(),
                size: wry::dpi::LogicalSize::new(w as f64, h as f64).into(),
            })
            .with_initialization_script(INIT_SCRIPT)
            .with_ipc_handler(ipc_handler);

        let builder = match &self.content {
            WebContent::Url(url) => builder.with_url(url.as_str()),
            WebContent::Html(html) => builder.with_html(html.as_str()),
        };

        match builder.build() {
            Ok(wv) => self.webview = Some(SendableWebView(wv)),
            Err(e) => log::error!("truce-webview: failed to create webview: {e}"),
        }

        self.context = Some(typed);
    }

    fn close(&mut self) {
        self.webview = None;
        self.context = None;
    }

    fn idle(&mut self) {
        if self.context.is_none() || self.webview.is_none() {
            return;
        }

        // Drain IPC messages from JS before pushing param updates so that a
        // JS-initiated set_param is reflected in the next diff pass below.
        while let Ok(msg) = self.rx.try_recv() {
            self.handle_ipc(msg);
        }

        self.push_changed_params();
    }
}

impl<P: Params + 'static> WebviewEditor<P> {
    fn handle_ipc(&mut self, msg: IpcMsg) {
        match msg {
            IpcMsg::Init => self.push_all_params(),
            IpcMsg::BeginEdit(id) => {
                if let Some(ctx) = &self.context {
                    ctx.bridge().begin_edit(id);
                }
            }
            IpcMsg::SetParam(id, val) => {
                if let Some(ctx) = &self.context {
                    ctx.bridge().set_param(id, val);
                    // Update cached value so we don't echo it back next idle tick.
                    if let Some(slot) = self.last_values.get_mut(id as usize) {
                        *slot = val;
                    }
                }
            }
            IpcMsg::EndEdit(id) => {
                if let Some(ctx) = &self.context {
                    ctx.bridge().end_edit(id);
                }
            }
        }
    }

    fn push_all_params(&mut self) {
        let count = self.last_values.len() as u32;
        // Collect first to avoid simultaneous borrow of self.context and self.last_values.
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
