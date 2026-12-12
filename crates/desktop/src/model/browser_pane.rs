//! Pure geometry, DPI scaling, overlay occlusion, and toast-placement rules for embedded
//! browser panes in the Work panel (ADR 0258).

/// Logical pixel rectangle of the browser page slot inside the window client area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl LogicalRect {
    pub fn is_non_empty(self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        self.is_non_empty()
            && x >= self.x
            && x < self.x + self.width
            && y >= self.y
            && y < self.y + self.height
    }
}

/// Physical pixel rectangle passed to `wry::WebView` after applying the window's DPI scale factor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Converts logical GPUI window bounds to physical pixel coordinates for the child WebView.
pub fn scale_rect_to_physical(bounds: LogicalRect, scale_factor: f32) -> PhysicalRect {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    PhysicalRect {
        x: (bounds.x * scale).round() as i32,
        y: (bounds.y * scale).round() as i32,
        width: (bounds.width.max(0.0) * scale).round() as u32,
        height: (bounds.height.max(0.0) * scale).round() as u32,
    }
}

/// Returns whether two non-empty rectangles intersect.
pub fn rects_overlap(a: LogicalRect, b: LogicalRect) -> bool {
    a.is_non_empty()
        && b.is_non_empty()
        && a.x < b.x + b.width
        && a.x + a.width > b.x
        && a.y < b.y + b.height
        && a.y + a.height > b.y
}

/// Inputs that govern whether the native child WebView can stay visible (ADR 0258).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WebViewVisibilityInput {
    pub work_panel_visible: bool,
    pub browser_tab_selected: bool,
    pub palette_open: bool,
    pub modal_dialog_open: bool,
    pub occluding_region_overlay: bool,
    pub popover_over_page: bool,
    pub toast_overlaps_page: bool,
    pub bounds_non_empty: bool,
}

/// Visibility state of the browser page's native child WebView.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebViewVisibility {
    /// Native child WebView is shown and synced to the page rectangle.
    Visible,
    /// Modal overlay or occlusion covers the page rectangle: hide WebView and show `surface.sunken`.
    HiddenPlaceholder,
    /// Work panel or browser tab is not active: hide WebView without drawing a placeholder.
    HiddenInactive,
}

/// Resolves whether the child WebView must be shown, hidden behind a `surface.sunken` placeholder,
/// or hidden because the tab/panel is inactive.
pub fn resolve_webview_visibility(input: WebViewVisibilityInput) -> WebViewVisibility {
    if !input.work_panel_visible || !input.browser_tab_selected {
        return WebViewVisibility::HiddenInactive;
    }
    if input.palette_open
        || input.modal_dialog_open
        || input.occluding_region_overlay
        || input.popover_over_page
        || input.toast_overlaps_page
        || !input.bounds_non_empty
    {
        return WebViewVisibility::HiddenPlaceholder;
    }
    WebViewVisibility::Visible
}

/// Where the Canvas toast stack anchors so toasts never cover the browser page rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToastPlacement {
    /// Default `Toast.md` corner: bottom-right of the Canvas.
    BottomRight,
    /// Moved away from the browser tab on the right: bottom-left of the Canvas.
    BottomLeft {
        lane_width: f32,
        overlaps_browser: bool,
    },
}

/// Chooses toast placement on the Canvas: bottom-right unless an active browser tab is visible,
/// in which case toasts move to the left side away from the browser page rectangle.
pub fn toast_placement(
    browser_page_visible: bool,
    left_clearance: Option<f32>,
    toast_width: f32,
    toast_min_width: f32,
    margin: f32,
) -> ToastPlacement {
    if !browser_page_visible {
        return ToastPlacement::BottomRight;
    }
    let max_lane = toast_width + margin * 2.0;
    let lane_width = left_clearance.map_or(max_lane, |avail| avail.max(0.0).min(max_lane));
    let overlaps_browser = left_clearance.is_some_and(|avail| avail < toast_min_width + margin);
    ToastPlacement::BottomLeft {
        lane_width,
        overlaps_browser,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_rect_to_physical_respects_dpi_and_sanitizes_invalid_scales() {
        let logical = LogicalRect {
            x: 100.5,
            y: 42.0,
            width: 480.25,
            height: 300.5,
        };
        assert_eq!(
            scale_rect_to_physical(logical, 1.5),
            PhysicalRect {
                x: 151,
                y: 63,
                width: 720,
                height: 451,
            }
        );
        assert_eq!(
            scale_rect_to_physical(logical, 0.0),
            PhysicalRect {
                x: 101,
                y: 42,
                width: 480,
                height: 301,
            }
        );
        assert_eq!(
            scale_rect_to_physical(
                LogicalRect {
                    x: 10.0,
                    y: 20.0,
                    width: -5.0,
                    height: 0.0,
                },
                2.0
            ),
            PhysicalRect {
                x: 20,
                y: 40,
                width: 0,
                height: 0,
            }
        );
    }

    #[test]
    fn overlay_rule_hides_webview_for_palette_dialogs_occlusions_and_empty_bounds() {
        let base = WebViewVisibilityInput {
            work_panel_visible: true,
            browser_tab_selected: true,
            palette_open: false,
            modal_dialog_open: false,
            occluding_region_overlay: false,
            popover_over_page: false,
            toast_overlaps_page: false,
            bounds_non_empty: true,
        };
        assert_eq!(resolve_webview_visibility(base), WebViewVisibility::Visible);
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                palette_open: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                modal_dialog_open: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                occluding_region_overlay: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                popover_over_page: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                toast_overlaps_page: true,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                bounds_non_empty: false,
                ..base
            }),
            WebViewVisibility::HiddenPlaceholder
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                work_panel_visible: false,
                ..base
            }),
            WebViewVisibility::HiddenInactive
        );
        assert_eq!(
            resolve_webview_visibility(WebViewVisibilityInput {
                browser_tab_selected: false,
                ..base
            }),
            WebViewVisibility::HiddenInactive
        );
    }

    #[test]
    fn toasts_move_to_the_left_lane_when_a_browser_tab_is_visible() {
        assert_eq!(
            toast_placement(false, Some(500.0), 360.0, 320.0, 16.0),
            ToastPlacement::BottomRight
        );
        assert_eq!(
            toast_placement(true, Some(500.0), 360.0, 320.0, 16.0),
            ToastPlacement::BottomLeft {
                lane_width: 392.0,
                overlaps_browser: false,
            }
        );
        assert_eq!(
            toast_placement(true, Some(280.0), 360.0, 320.0, 16.0),
            ToastPlacement::BottomLeft {
                lane_width: 280.0,
                overlaps_browser: true,
            }
        );
    }
}
