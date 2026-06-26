use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, DisplayHandle, HandleError, HasDisplayHandle,
    HasWindowHandle, RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    WindowsDisplayHandle, XlibDisplayHandle, XlibWindowHandle,
};
use std::ptr::NonNull;
use truce_core::editor::RawWindowHandle as TruceHandle;

/// Wraps truce's `RawWindowHandle` so wry can parent the webview to the host window.
pub(crate) struct HostParent(pub TruceHandle);

// SAFETY: The raw pointers in TruceHandle come from the host DAW and are valid for the
// lifetime of the editor. We only access them from the main thread (Editor::open/close/idle).
unsafe impl HasWindowHandle for HostParent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = match self.0 {
            TruceHandle::AppKit(ptr) => {
                let nn = NonNull::new(ptr).ok_or(HandleError::Unavailable)?;
                RawWindowHandle::AppKit(AppKitWindowHandle::new(nn.cast()))
            }
            TruceHandle::Win32(ptr) => {
                let nn = NonNull::new(ptr).ok_or(HandleError::Unavailable)?;
                RawWindowHandle::Win32(Win32WindowHandle::new(nn.cast()))
            }
            TruceHandle::X11(id) => RawWindowHandle::Xlib(XlibWindowHandle::new(id)),
            TruceHandle::UiKit(_) => return Err(HandleError::Unavailable),
        };
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

// SAFETY: same justification as HasWindowHandle above.
unsafe impl HasDisplayHandle for HostParent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = match self.0 {
            TruceHandle::AppKit(_) => {
                RawDisplayHandle::AppKit(AppKitDisplayHandle::new())
            }
            TruceHandle::Win32(_) => {
                RawDisplayHandle::Windows(WindowsDisplayHandle::new())
            }
            TruceHandle::X11(_) => {
                RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0))
            }
            TruceHandle::UiKit(_) => return Err(HandleError::Unavailable),
        };
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}
