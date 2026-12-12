//! Shared WebView host lifecycle helpers for child `wry::WebView` mounting and disposal.
//!
//! `wry` on Windows pumps nested Win32 messages (`wait_with_pump`) during environment/controller
//! creation and destroys child `HWND`s synchronously on `Drop`. Running either while GPUI holds
//! `AppCell::borrow_mut()` (inside `Window::draw`/`prepaint` or `on_click`) lets incoming GPUI tasks
//! or window messages re-enter `AppCell::borrow_mut()`, panicking across an `extern "system"` FFI
//! boundary (`0xc0000409`). These helpers defer mount/drop work onto the GPUI foreground executor
//! outside any `AppCell` borrow and reuse the WebView2 environment across child tabs.

#[cfg(target_os = "windows")]
use std::rc::Rc;

/// Maximum closed browser WebViews retained in the workspace-independent warm pool.
pub(super) const MAX_RECYCLED_WEBVIEWS: usize = 2;

/// Opaque OS window handle captured during `prepaint` for deferred `wry::WebView` mounting on the
/// same UI thread once `AppCell` is no longer borrowed.
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[derive(Clone, Copy, Debug)]
pub(super) struct HostWindowHandle(raw_window_handle::RawWindowHandle);

#[cfg(any(target_os = "windows", target_os = "macos"))]
impl HostWindowHandle {
    pub(super) fn from_window(window: &gpui::Window) -> Result<Self, String> {
        raw_window_handle::HasWindowHandle::window_handle(window)
            .map(|handle| Self(handle.as_raw()))
            .map_err(|err| format!("Window handle unavailable: {err}"))
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
impl raw_window_handle::HasWindowHandle for HostWindowHandle {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        // SAFETY: `HostWindowHandle` is captured from an open `gpui::Window` on the UI thread and
        // is borrowed exclusively on that same UI thread while the window handle remains valid.
        #[expect(
            unsafe_code,
            reason = "HostWindowHandle is captured from gpui::Window on the UI thread and borrowed only on the UI thread while the window remains open"
        )]
        let handle = unsafe { raw_window_handle::WindowHandle::borrow_raw(self.0) };
        Ok(handle)
    }
}

/// Applies a cached `ICoreWebView2Environment` onto a `wry::WebViewBuilder` without naming
/// `webview2-com` types directly in `desktop`.
#[cfg(target_os = "windows")]
pub(super) type EnvApplier = Rc<dyn for<'a> Fn(wry::WebViewBuilder<'a>) -> wry::WebViewBuilder<'a>>;

/// Captures the WebView2 environment from a mounted child WebView so subsequent WebViews skip
/// creating a fresh `ICoreWebView2Environment`.
#[cfg(target_os = "windows")]
pub(super) fn capture_windows_env(webview: &wry::WebView) -> EnvApplier {
    use wry::{WebViewBuilderExtWindows, WebViewExtWindows};
    let env = webview.environment();
    Rc::new(move |builder| builder.with_environment(env.clone()))
}

/// Drops a `wry::WebView` on the next GPUI foreground executor turn (on the UI thread, outside any
/// `AppCell::borrow_mut()` borrow) so `controller.Close()` / `DestroyWindow` cannot re-enter GPUI
/// during an active draw or entity update.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn defer_drop_webview<T: 'static>(webview: wry::WebView, cx: &mut gpui::Context<T>) {
    cx.spawn(async move |_, _| {
        drop(webview);
    })
    .detach();
}
