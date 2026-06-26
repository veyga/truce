use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, DisplayHandle, HandleError, HasDisplayHandle,
    HasWindowHandle, RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    WindowsDisplayHandle, XlibDisplayHandle, XlibWindowHandle,
};
use std::num::NonZeroIsize;
use std::ptr::NonNull;
use truce_core::editor::RawWindowHandle as TruceHandle;

/// Wraps truce's `RawWindowHandle` so wry can parent the webview to the host window.
pub(crate) struct HostParent(pub TruceHandle);

impl HasWindowHandle for HostParent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = match self.0 {
            TruceHandle::AppKit(ptr) => {
                let nn = NonNull::new(ptr).ok_or(HandleError::Unavailable)?;
                RawWindowHandle::AppKit(AppKitWindowHandle::new(nn.cast()))
            }
            TruceHandle::Win32(ptr) => {
                let isize_val = ptr as isize;
                let nz = NonZeroIsize::new(isize_val).ok_or(HandleError::Unavailable)?;
                RawWindowHandle::Win32(Win32WindowHandle::new(nz))
            }
            TruceHandle::X11(id) => RawWindowHandle::Xlib(XlibWindowHandle::new(id)),
            TruceHandle::UiKit(_) => return Err(HandleError::Unavailable),
        };
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for HostParent {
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
