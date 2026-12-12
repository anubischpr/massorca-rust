//! Windows system tray integration and shared window hide/restore hooks.
//!
//! Creates a native notification area icon (`Shell_NotifyIconW`) with tooltip `"MassOrca"`,
//! left-click / double-click restore, and a right-click popup menu (`Open MassOrca`, `Quit
//! MassOrca`). Non-Windows targets compile clean no-op stubs while pure menu/state helpers remain
//! testable across all platforms.

#[cfg(test)]
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use gpui::{App, Global, Window, WindowHandle};

use crate::shell::Shell;

/// Embedded Win32 application icon resource identifier (`resources/windows/massorca.rc`).
pub const IDI_ICON1: u16 = 1;
/// Tooltip shown when hovering the tray icon.
pub const TRAY_TOOLTIP: &str = "MassOrca";
/// Win32 menu command id for restoring the window.
pub const CMD_OPEN: u16 = 1;
/// Win32 menu command id for force-quitting the application.
pub const CMD_QUIT: u16 = 2;

const WM_LBUTTONUP_MSG: u32 = 0x0202;
const WM_LBUTTONDBLCLK_MSG: u32 = 0x0203;
const WM_RBUTTONUP_MSG: u32 = 0x0205;
const WM_CONTEXTMENU_MSG: u32 = 0x007B;
const NIN_SELECT_MSG: u32 = 0x0400;
const NIN_KEYSELECT_MSG: u32 = 0x0401;

/// Action represented by an entry in the tray context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMenuItem {
    Open,
    Quit,
}

impl TrayMenuItem {
    /// Win32 command identifier used with `AppendMenuW` / `TrackPopupMenu`.
    pub const fn id(self) -> u16 {
        match self {
            Self::Open => CMD_OPEN,
            Self::Quit => CMD_QUIT,
        }
    }

    /// Display text shown in the tray context menu.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open MassOrca",
            Self::Quit => "Quit MassOrca",
        }
    }
}

/// Returns the ordered tray context menu items.
pub const fn menu_items() -> [TrayMenuItem; 2] {
    [TrayMenuItem::Open, TrayMenuItem::Quit]
}

/// Maps a Win32 menu command identifier back to a `TrayMenuItem`.
pub const fn menu_action_from_id(id: u32) -> Option<TrayMenuItem> {
    if id == CMD_OPEN as u32 {
        Some(TrayMenuItem::Open)
    } else if id == CMD_QUIT as u32 {
        Some(TrayMenuItem::Quit)
    } else {
        None
    }
}

/// Intent inferred from a tray icon notification callback message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayClick {
    Restore,
    ContextMenu,
}

/// Classifies a Win32 tray icon callback `lParam` message code.
pub const fn classify_tray_notification(msg: u32) -> Option<TrayClick> {
    match msg {
        WM_LBUTTONUP_MSG | WM_LBUTTONDBLCLK_MSG | NIN_SELECT_MSG | NIN_KEYSELECT_MSG => {
            Some(TrayClick::Restore)
        }
        WM_RBUTTONUP_MSG | WM_CONTEXTMENU_MSG => Some(TrayClick::ContextMenu),
        _ => None,
    }
}

/// Tracks whether the main window is currently hidden to the tray and how many times it transitioned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayVisibilityState {
    pub hidden: bool,
    pub hide_count: usize,
    pub restore_count: usize,
}

impl TrayVisibilityState {
    /// Records a hide-to-tray transition.
    pub fn mark_hidden(&mut self) {
        self.hidden = true;
        self.hide_count = self.hide_count.saturating_add(1);
    }

    /// Records a restore-from-tray transition.
    pub fn mark_restored(&mut self) {
        self.hidden = false;
        self.restore_count = self.restore_count.saturating_add(1);
    }
}

/// Encodes `text` into a null-terminated UTF-16 `szTip` buffer of up to 128 code units.
pub fn tooltip_wide(text: &str) -> [u16; 128] {
    let mut buffer = [0u16; 128];
    for (slot, unit) in buffer.iter_mut().take(127).zip(text.encode_utf16()) {
        *slot = if unit == 0 { b' ' as u16 } else { unit };
    }
    buffer
}

/// Callback invoked when the window is hidden to or restored from the system tray.
pub type VisibilityHook = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Default)]
struct TrayHooks {
    on_hide: Vec<VisibilityHook>,
    on_restore: Vec<VisibilityHook>,
}

impl fmt::Debug for TrayHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrayHooks")
            .field("on_hide", &self.on_hide.len())
            .field("on_restore", &self.on_restore.len())
            .finish()
    }
}

trait TrayBackend {
    fn hide(&mut self, window: &mut Window);
    fn restore(&mut self, window: &mut Window);
    fn remove(&mut self);
}

#[cfg(windows)]
#[derive(Debug)]
struct Win32TrayBackend {
    tray_window: Option<win32::TrayWindowGuard>,
}

#[cfg(windows)]
impl TrayBackend for Win32TrayBackend {
    fn hide(&mut self, window: &mut Window) {
        if let Some(hwnd) = win32::native_hwnd(window) {
            win32::hide_hwnd(hwnd);
        }
    }

    fn restore(&mut self, window: &mut Window) {
        if let Some(hwnd) = win32::native_hwnd(window) {
            win32::restore_hwnd(hwnd);
        }
    }

    fn remove(&mut self) {
        self.tray_window.take();
    }
}

#[derive(Default)]
struct TrayController {
    visibility: TrayVisibilityState,
    hooks: TrayHooks,
    backend: Option<Box<dyn TrayBackend>>,
    removed: bool,
}

impl Global for TrayController {}

impl fmt::Debug for TrayController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrayController")
            .field("visibility", &self.visibility)
            .field("hooks", &self.hooks)
            .field("removed", &self.removed)
            .finish()
    }
}

/// Shared handle used by unit tests to inspect tray state transitions without Win32 windows.
#[cfg(test)]
#[derive(Clone, Debug)]
pub struct TestTrayHandle {
    state: Rc<RefCell<TestTraySnapshot>>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TestTraySnapshot {
    pub visibility: TrayVisibilityState,
    pub removed: bool,
}

#[cfg(test)]
impl TestTrayHandle {
    /// Returns the latest recorded tray state.
    pub fn snapshot(&self) -> TestTraySnapshot {
        *self.state.borrow()
    }
}

#[cfg(test)]
struct TestTrayBackend {
    state: Rc<RefCell<TestTraySnapshot>>,
}

#[cfg(test)]
impl TrayBackend for TestTrayBackend {
    fn hide(&mut self, _window: &mut Window) {
        self.state.borrow_mut().visibility.mark_hidden();
    }

    fn restore(&mut self, _window: &mut Window) {
        self.state.borrow_mut().visibility.mark_restored();
    }

    fn remove(&mut self) {
        self.state.borrow_mut().removed = true;
    }
}

/// Installs a fake tray controller for GPUI tests so close-to-tray and restore flows can be
/// exercised without creating a native Win32 notification icon.
#[cfg(test)]
pub fn install_test_controller(cx: &mut App) -> TestTrayHandle {
    let state = Rc::new(RefCell::new(TestTraySnapshot::default()));
    let hooks = if cx.has_global::<TrayController>() {
        std::mem::take(&mut cx.global_mut::<TrayController>().hooks)
    } else {
        TrayHooks::default()
    };
    cx.set_global(TrayController {
        visibility: TrayVisibilityState::default(),
        hooks,
        backend: Some(Box::new(TestTrayBackend {
            state: Rc::clone(&state),
        })),
        removed: false,
    });
    TestTrayHandle { state }
}

/// Installs the native system tray icon on Windows and binds its actions to `window`.
///
/// On non-Windows platforms this is a no-op so close-to-tray never traps windows without a tray.
pub fn install(window: WindowHandle<Shell>, cx: &mut App) {
    #[cfg(windows)]
    install_win32(window, cx);
    #[cfg(not(windows))]
    let _ = (window, cx);
}

#[cfg(windows)]
fn install_win32(window: WindowHandle<Shell>, cx: &mut App) {
    let (guard, mut actions) = match win32::spawn_tray_icon() {
        Ok(started) => started,
        Err(error) => {
            crate::startup_diagnostics::report_error(&format!(
                "cannot create Windows system tray icon: {error}"
            ));
            return;
        }
    };
    let hooks = if cx.has_global::<TrayController>() {
        std::mem::take(&mut cx.global_mut::<TrayController>().hooks)
    } else {
        TrayHooks::default()
    };
    cx.set_global(TrayController {
        visibility: TrayVisibilityState::default(),
        hooks,
        backend: Some(Box::new(Win32TrayBackend {
            tray_window: Some(guard),
        })),
        removed: false,
    });
    cx.on_app_quit(|cx| {
        remove_tray_icon(cx);
        std::future::ready(())
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(action) = actions.recv().await {
            cx.update(|cx| match action {
                TrayMenuItem::Open => restore_window_from_tray(window, cx),
                TrayMenuItem::Quit => force_quit(window, cx),
            });
        }
    })
    .detach();
}

/// Registers callbacks invoked when the main window hides to or restores from the system tray
/// (for example to hide/restore active embedded `wry` WebViews).
pub fn register_visibility_hooks(
    cx: &mut App,
    on_hide: impl Fn(&mut Window, &mut App) + 'static,
    on_restore: impl Fn(&mut Window, &mut App) + 'static,
) {
    if !cx.has_global::<TrayController>() {
        cx.set_global(TrayController::default());
    }
    let controller = cx.global_mut::<TrayController>();
    controller.hooks.on_hide.push(Rc::new(on_hide));
    controller.hooks.on_restore.push(Rc::new(on_restore));
}

/// Returns `true` when an active system tray icon controller is installed.
pub fn is_installed(cx: &App) -> bool {
    cx.has_global::<TrayController>()
        && cx
            .global::<TrayController>()
            .backend
            .as_ref()
            .is_some_and(|_| !cx.global::<TrayController>().removed)
}

/// Hides the main window to the system tray when a tray controller is active.
///
/// Invokes any registered hide hooks (such as hiding `wry` WebViews) before hiding the native
/// window. Returns `true` if the window was hidden, or `false` when no tray is active.
pub fn hide_window_to_tray(window: &mut Window, cx: &mut App) -> bool {
    if !is_installed(cx) {
        return false;
    }
    let on_hide = cx.global::<TrayController>().hooks.on_hide.clone();
    for hook in on_hide {
        hook(window, cx);
    }
    let controller = cx.global_mut::<TrayController>();
    if let Some(backend) = controller.backend.as_mut() {
        backend.hide(window);
    }
    controller.visibility.mark_hidden();
    true
}

/// Shared restore helper used by both tray activation and single-instance handoff.
///
/// Shows a hidden window (`SW_SHOW`), restores it if minimized (`IsIconic` -> `SW_RESTORE`),
/// brings it to the foreground (`SetForegroundWindow`), activates it in GPUI, and runs any
/// registered tray restore hooks.
pub fn restore_window_from_tray(window: WindowHandle<Shell>, cx: &mut App) {
    let _ = window.update(cx, |_, window, cx| {
        restore_window_handle(window, cx);
    });
}

/// Restores, focuses, and runs tray restore hooks on an already-borrowed GPUI `Window`.
pub fn restore_window_handle(window: &mut Window, cx: &mut App) {
    #[cfg(windows)]
    if let Some(hwnd) = win32::native_hwnd(window) {
        win32::restore_hwnd(hwnd);
    }
    if cx.has_global::<TrayController>() {
        let on_restore = cx.global::<TrayController>().hooks.on_restore.clone();
        for hook in on_restore {
            hook(window, cx);
        }
        let controller = cx.global_mut::<TrayController>();
        if let Some(backend) = controller.backend.as_mut() {
            backend.restore(window);
        }
        controller.visibility.mark_restored();
    }
    window.activate_window();
    cx.activate(true);
}

/// Requests an explicit quit from the tray or shortcut, bypassing close-to-tray.
pub fn force_quit(window: WindowHandle<Shell>, cx: &mut App) {
    if window
        .update(cx, |shell, window, cx| shell.force_quit(window, cx))
        .is_err()
    {
        remove_tray_icon(cx);
        cx.quit();
    }
}

/// Removes the Windows system tray icon cleanly if installed.
pub fn remove_tray_icon(cx: &mut App) {
    if !cx.has_global::<TrayController>() {
        return;
    }
    let controller = cx.global_mut::<TrayController>();
    if controller.removed {
        return;
    }
    controller.removed = true;
    if let Some(mut backend) = controller.backend.take() {
        backend.remove();
    }
}

#[cfg(windows)]
mod win32 {
    use std::cell::RefCell;
    use std::mem::size_of;
    use std::ptr;
    use std::sync::mpsc as std_mpsc;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CS_HREDRAW, CS_VREDRAW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON,
        HWND_MESSAGE, IDI_APPLICATION, IsIconic, LoadIconW, MF_STRING, MSG, PostMessageW,
        PostQuitMessage, RegisterClassW, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow,
        ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu,
        TranslateMessage, WM_CLOSE, WM_DESTROY, WM_NULL, WM_USER, WNDCLASSW,
    };

    use super::{
        IDI_ICON1, TRAY_TOOLTIP, TrayClick, TrayMenuItem, classify_tray_notification,
        menu_action_from_id, menu_items, tooltip_wide,
    };

    const TRAY_ICON_ID: u32 = 1;
    const WM_TRAY_CALLBACK: u32 = WM_USER + 1;

    thread_local! {
        static TRAY_SENDER: RefCell<Option<UnboundedSender<TrayMenuItem>>> = const { RefCell::new(None) };
    }

    #[derive(Debug)]
    pub(super) struct TrayWindowGuard {
        hwnd: isize,
    }

    impl Drop for TrayWindowGuard {
        fn drop(&mut self) {
            post_close_tray_window(self.hwnd);
        }
    }

    fn wide_null(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn native_hwnd(window: &gpui::Window) -> Option<isize> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
            _ => None,
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 ShowWindow(SW_HIDE) hides the main window when minimizing to the tray"
    )]
    pub(super) fn hide_hwnd(hwnd: isize) {
        let hwnd = hwnd as HWND;
        // SAFETY: `hwnd` was obtained from GPUI's live Win32 `Window` handle on the UI thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 ShowWindow/IsIconic/SetForegroundWindow restore and focus the main window"
    )]
    pub(super) fn restore_hwnd(hwnd: isize) {
        let hwnd = hwnd as HWND;
        // SAFETY: `hwnd` was obtained from GPUI's live Win32 `Window` handle on the UI thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 PostMessageW(WM_CLOSE) asks the tray thread to delete the icon and exit"
    )]
    fn post_close_tray_window(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        // SAFETY: `hwnd` is the tray thread's `HWND_MESSAGE` window; `PostMessageW` is thread-safe.
        unsafe {
            let _ = PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
        }
    }

    pub(super) fn spawn_tray_icon()
    -> Result<(TrayWindowGuard, UnboundedReceiver<TrayMenuItem>), String> {
        let (action_tx, action_rx) = unbounded_channel();
        let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<isize, String>>(1);
        std::thread::Builder::new()
            .name("massorca-tray".to_owned())
            .spawn(move || run_tray_thread(action_tx, ready_tx))
            .map_err(|error| format!("failed to spawn tray thread: {error}"))?;
        let hwnd = ready_rx
            .recv()
            .map_err(|_| "tray thread exited before initializing".to_owned())??;
        Ok((TrayWindowGuard { hwnd }, action_rx))
    }

    fn run_tray_thread(
        action_tx: UnboundedSender<TrayMenuItem>,
        ready_tx: std_mpsc::SyncSender<Result<isize, String>>,
    ) {
        TRAY_SENDER.with(|slot| *slot.borrow_mut() = Some(action_tx));
        let hwnd = match create_message_window() {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = ready_tx.send(Err(error));
                return;
            }
        };
        if let Err(error) = add_tray_icon(hwnd) {
            destroy_window(hwnd);
            let _ = ready_tx.send(Err(error));
            return;
        }
        let _ = ready_tx.send(Ok(hwnd as isize));
        pump_messages();
        let _ = delete_tray_icon(hwnd);
        TRAY_SENDER.with(|slot| *slot.borrow_mut() = None);
    }

    #[expect(
        unsafe_code,
        reason = "Win32 RegisterClassW and CreateWindowExW create a message-only window for tray callbacks"
    )]
    fn create_message_window() -> Result<HWND, String> {
        let class_name = wide_null("MassOrcaTrayMessageWindow");
        let title = wide_null("MassOrcaTray");
        // SAFETY: `GetModuleHandleW(null)` yields the current module; `class_name` and `title`
        // stay alive and NUL-terminated for the duration of the Win32 calls.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(ptr::null());
            let class = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if hwnd.is_null() {
                Err("CreateWindowExW returned null for tray message window".to_owned())
            } else {
                Ok(hwnd)
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 LoadIconW loads embedded IDI_ICON1 resource from the executable"
    )]
    fn load_app_icon() -> HICON {
        // SAFETY: `GetModuleHandleW(null)` returns the current module; `MAKEINTRESOURCEW(IDI_ICON1)`
        // passes integer resource id 1 as required by `LoadIconW`, with `IDI_APPLICATION` fallback.
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            let resource = usize::from(IDI_ICON1) as *const u16;
            let icon = LoadIconW(instance, resource);
            if icon.is_null() {
                LoadIconW(ptr::null_mut(), IDI_APPLICATION)
            } else {
                icon
            }
        }
    }

    fn notify_icon_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: icon,
            szTip: tooltip_wide(TRAY_TOOLTIP),
            ..Default::default()
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 Shell_NotifyIconW(NIM_ADD) registers the system tray icon"
    )]
    fn add_tray_icon(hwnd: HWND) -> Result<(), String> {
        let data = notify_icon_data(hwnd, load_app_icon());
        // SAFETY: `data` has `cbSize` set to `size_of::<NOTIFYICONDATAW>()` and references valid `hwnd`.
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
        if added == 0 {
            Err("Shell_NotifyIconW(NIM_ADD) failed".to_owned())
        } else {
            Ok(())
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 Shell_NotifyIconW(NIM_DELETE) removes the system tray icon"
    )]
    fn delete_tray_icon(hwnd: HWND) -> bool {
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        // SAFETY: `data` has `cbSize`, `hWnd`, and `uID` initialized for `NIM_DELETE`.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &data) != 0 }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 DestroyWindow tears down the message-only tray window"
    )]
    fn destroy_window(hwnd: HWND) {
        // SAFETY: `hwnd` is owned by the calling tray thread.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 GetMessageW/TranslateMessage/DispatchMessageW pump tray window messages"
    )]
    fn pump_messages() {
        let mut msg = MSG::default();
        // SAFETY: `GetMessageW` writes into `msg` for the current thread's message queue.
        unsafe {
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 CreatePopupMenu and TrackPopupMenu display the right-click tray menu"
    )]
    fn show_context_menu(hwnd: HWND) -> Option<TrayMenuItem> {
        // SAFETY: Popup menu handles are created, populated with NUL-terminated UTF-16 labels,
        // tracked synchronously with `TPM_RETURNCMD`, and destroyed before returning.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            for item in menu_items() {
                let label = wide_null(item.label());
                let _ = AppendMenuW(menu, MF_STRING, usize::from(item.id()), label.as_ptr());
            }
            let mut cursor = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(
                menu,
                TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                cursor.x,
                cursor.y,
                0,
                hwnd,
                ptr::null(),
            );
            let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
            let _ = DestroyMenu(menu);
            if chosen <= 0 {
                None
            } else {
                menu_action_from_id(chosen as u32)
            }
        }
    }

    fn send_tray_action(item: TrayMenuItem) {
        TRAY_SENDER.with(|slot| {
            if let Some(sender) = slot.borrow().as_ref() {
                let _ = sender.send(item);
            }
        });
    }

    #[expect(
        unsafe_code,
        reason = "Win32 WNDPROC callback receives tray notifications and window lifecycle messages"
    )]
    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_CALLBACK => {
                match classify_tray_notification(lparam as u32) {
                    Some(TrayClick::Restore) => send_tray_action(TrayMenuItem::Open),
                    Some(TrayClick::ContextMenu) => {
                        if let Some(item) = show_context_menu(hwnd) {
                            send_tray_action(item);
                        }
                    }
                    None => {}
                }
                0
            }
            WM_CLOSE => {
                let _ = delete_tray_icon(hwnd);
                destroy_window(hwnd);
                0
            }
            WM_DESTROY => {
                // SAFETY: Terminates the tray thread's `GetMessageW` loop once `hwnd` is destroyed.
                unsafe { PostQuitMessage(0) };
                0
            }
            // SAFETY: Forwards unhandled messages to Win32 default window procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[cfg(test)]
    #[test]
    fn win32_message_constants_match_classifier_codes() {
        use windows_sys::Win32::UI::Shell::NIN_SELECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP,
        };
        assert_eq!(WM_LBUTTONUP, super::WM_LBUTTONUP_MSG);
        assert_eq!(WM_LBUTTONDBLCLK, super::WM_LBUTTONDBLCLK_MSG);
        assert_eq!(WM_RBUTTONUP, super::WM_RBUTTONUP_MSG);
        assert_eq!(WM_CONTEXTMENU, super::WM_CONTEXTMENU_MSG);
        assert_eq!(NIN_SELECT, super::NIN_SELECT_MSG);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn menu_items_expose_open_and_quit_with_stable_command_ids() {
        let items = menu_items();
        assert_eq!(items, [TrayMenuItem::Open, TrayMenuItem::Quit]);
        assert_eq!(items[0].label(), "Open MassOrca");
        assert_eq!(items[1].label(), "Quit MassOrca");
        assert_eq!(
            menu_action_from_id(CMD_OPEN as u32),
            Some(TrayMenuItem::Open)
        );
        assert_eq!(
            menu_action_from_id(CMD_QUIT as u32),
            Some(TrayMenuItem::Quit)
        );
        assert_eq!(menu_action_from_id(99), None);
    }

    #[test]
    fn classify_tray_notification_maps_left_clicks_to_restore_and_right_clicks_to_menu() {
        for msg in [
            WM_LBUTTONUP_MSG,
            WM_LBUTTONDBLCLK_MSG,
            NIN_SELECT_MSG,
            NIN_KEYSELECT_MSG,
        ] {
            assert_eq!(classify_tray_notification(msg), Some(TrayClick::Restore));
        }
        for msg in [WM_RBUTTONUP_MSG, WM_CONTEXTMENU_MSG] {
            assert_eq!(
                classify_tray_notification(msg),
                Some(TrayClick::ContextMenu)
            );
        }
        assert_eq!(classify_tray_notification(0x0200), None);
    }

    #[test]
    fn tooltip_wide_encodes_massorca_and_truncates_safely_with_null_terminator() {
        let tip = tooltip_wide(TRAY_TOOLTIP);
        let decoded: Vec<u16> = tip.iter().copied().take_while(|&u| u != 0).collect();
        assert_eq!(String::from_utf16_lossy(&decoded), "MassOrca");
        assert_eq!(tip[8], 0);

        let long = "a".repeat(200);
        let long_tip = tooltip_wide(&long);
        assert_eq!(long_tip[127], 0);
        assert!(long_tip[..127].iter().all(|&u| u == b'a' as u16));
    }

    #[test]
    fn visibility_state_tracks_hide_and_restore_transitions() {
        let mut state = TrayVisibilityState::default();
        assert!(!state.hidden);
        state.mark_hidden();
        assert!(state.hidden);
        assert_eq!(state.hide_count, 1);
        state.mark_restored();
        assert!(!state.hidden);
        assert_eq!(state.restore_count, 1);
    }

    #[gpui::test]
    fn visibility_hooks_and_remove_run_through_tray_controller(cx: &mut TestAppContext) {
        let hidden_hook_calls = Rc::new(Cell::new(0usize));
        let restored_hook_calls = Rc::new(Cell::new(0usize));
        let handle = cx.update(|cx| {
            let handle = install_test_controller(cx);
            let h = Rc::clone(&hidden_hook_calls);
            let r = Rc::clone(&restored_hook_calls);
            register_visibility_hooks(
                cx,
                move |_, _| h.set(h.get() + 1),
                move |_, _| r.set(r.get() + 1),
            );
            assert!(is_installed(cx));
            handle
        });
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        cx.update(|window, cx| {
            assert!(hide_window_to_tray(window, cx));
            assert!(handle.snapshot().visibility.hidden);
            assert_eq!(hidden_hook_calls.get(), 1);
            restore_window_handle(window, cx);
            assert!(!handle.snapshot().visibility.hidden);
            assert_eq!(restored_hook_calls.get(), 1);
            remove_tray_icon(cx);
            assert!(!is_installed(cx));
            assert!(handle.snapshot().removed);
        });
    }
}
