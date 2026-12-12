# 0258: wry child WebView host and overlay rule in the Work panel

Status: accepted, 2026-12-08. Implements the first-version direction of decision 0026 (BRW-01 spike).

## Context

Decision 0026 chose a `wry` child WebView for the first version of the Work panel browser tab, subject to a spike verifying:
1. Safe child WebView construction against `gpui::Window` under the workspace `unsafe_code = "deny"` lint.
2. Per-prepaint synchronization of bounds, DPI scale factor, visibility, and focus hand-back to GPUI on clicks outside the page rectangle.
3. Strict enforcement of the overlay rule: native child windows render above GPUI surfaces, so GPUI overlays must never overlap an active child WebView.

## Decision

- **D1 Safe child WebView host (`wry` + `HasWindowHandle`).** `Cargo.toml` and `crates/desktop/Cargo.toml` add `raw-window-handle` (`0.6.2`) and `wry` (`0.58.2`, gated on `windows` and `macos`). Because `gpui::Window` safely implements `raw_window_handle::HasWindowHandle`, `WebViewBuilder::new().build_as_child(window)` runs without `unsafe` code or lint overrides. Headless GPUI test windows return `HandleError::NotSupported`, which the host records as `mount_error` while continuing to track layout bounds, visibility, and focus hand-back state cleanly.
- **D2 Prepaint bounds, DPI, visibility, and focus hand-back.** On every prepaint of the browser page slot (`browser_page_slot`), logical GPUI bounds and `window.scale_factor()` convert via `scale_rect_to_physical` into `PhysicalRect` and sync through `WebView::set_bounds` and `WebView::set_visible`. `Shell` attaches `capture_any_mouse_down` on the root frame: when a pointer press lands outside the active browser page rectangle (`!page_rect.contains(x, y)`), `Shell::handle_window_mouse_down` calls `WebView::focus_parent()` to hand native OS focus back to GPUI and restores GPUI root focus if nothing else holds it.
- **D3 Overlay occlusion and `surface.sunken` placeholder.** `resolve_webview_visibility` and `Shell::sync_browser_visibility` hide every child WebView (`set_visible(false)` + `focus_parent()`) and replace the page slot with a static `surface.sunken` placeholder (`browser-placeholder`) whenever any modal or overlapping overlay is open:
  - Command Palette (`palette`)
  - Any modal `Dialog` (including `stop_prompt`, `close_confirm`, workspace/project/team/vault/marketplace/host/import/bring-back/delegate dialogs)
  - Floating menus or the Keyboard shortcuts popover
  - Right-side region overlays (`ProjectSidebar` or `SessionSummary` open in narrow windows over the Work panel)
  - Non-positive bounds (`width <= 0` or `height <= 0`)
  When the Work panel is hidden or another tab (such as a terminal) is selected, `sync_browser_visibility` immediately hides inactive child WebViews.
- **D4 Toast avoidance.** `canvas` mounts `Toasts::stack(cx)` inside a positioned host container (`toast-host-right` vs `toast-host-left`). When no browser tab is visible, toasts sit bottom-right per `Toast.md`; when an active browser tab is visible on screen, `toast_placement` moves the toast stack to the bottom-left lane (`toast-host-left`), away from the Work panel's browser page rectangle.
- **D5 Linux WebKitGTK boundary.** `wry` on Linux requires `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, X11-only child window handles, and `gtk::main_iteration_do` polling, which are not installed in the Linux CI environment. `wry` is therefore target-gated to `windows` and `macos` in `crates/desktop/Cargo.toml` while Linux compiles and runs the Work panel browser tab UI, overlay rules, and toast placement with a static status note in the page slot until Linux CI dependencies and GTK event-loop integration are added.

## Consequences

- `massorca-desktop` hosts native child WebViews on Windows and macOS with zero `unsafe` code, keeping all GPUI overlays, modals, and toasts visually unobstructed.
- Pure model rules (`scale_rect_to_physical`, `resolve_webview_visibility`, `toast_placement`, `work_panel_strip`, `site_security`, `navigation_url`) and GPUI integration tests verify bounds, DPI scaling, overlay hiding, focus hand-back, and toast avoidance on every platform.
