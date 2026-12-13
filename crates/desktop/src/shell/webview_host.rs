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

#[cfg(target_os = "windows")]
use crate::model::browser_navigation::{MAX_ELEMENT_PREVIEW_HEIGHT, MAX_ELEMENT_PREVIEW_WIDTH};
#[cfg(target_os = "windows")]
use crate::model::work_panel::LogicalRect;
#[cfg(target_os = "windows")]
use massorca_ui::components::composer::{ElementBounds, ElementPreview};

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

/// Captures and crops the rendered pixels of a picked DOM element from the host window on Windows
/// as a secondary fallback when client-side WebView rasterization cannot capture cross-origin media.
#[cfg(target_os = "windows")]
pub(super) fn capture_windows_element_preview(
    window: &gpui::Window,
    webview_logical: LogicalRect,
    scale_factor: f32,
    el_bounds: ElementBounds,
) -> Option<ElementPreview> {
    use image::imageops::FilterType;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
        SRCCOPY, SelectObject,
    };

    if el_bounds.width <= 1 || el_bounds.height <= 1 {
        return None;
    }
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let hwnd = match handle.as_raw() {
        RawWindowHandle::Win32(win32) => win32.hwnd.get() as *mut std::ffi::c_void,
        _ => return None,
    };

    let client_x = ((webview_logical.x + el_bounds.x as f32) * scale).round() as i32;
    let client_y = ((webview_logical.y + el_bounds.y as f32) * scale).round() as i32;
    let src_w = ((el_bounds.width as f32) * scale)
        .round()
        .clamp(2.0, 2048.0) as i32;
    let src_h = ((el_bounds.height as f32) * scale)
        .round()
        .clamp(2.0, 2048.0) as i32;

    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    // SAFETY: Win32 GDI handles are checked for null, paired with matching release/delete calls
    // before returning, and the destination RGBA buffer size matches `src_w * src_h * 4`.
    #[expect(
        unsafe_code,
        reason = "Win32 GDI screen capture fallback crops the element rectangle when WebView canvas capture is unavailable"
    )]
    let bgra = unsafe {
        if ClientToScreen(hwnd, &mut pt) == 0 {
            return None;
        }
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return None;
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, src_w, src_h);
        if bitmap.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return None;
        }
        let old_obj = SelectObject(mem_dc, bitmap);
        let blt_ok = BitBlt(mem_dc, 0, 0, src_w, src_h, screen_dc, pt.x, pt.y, SRCCOPY) != 0;
        let mut buf = vec![
            0u8;
            (src_w as usize)
                .checked_mul(src_h as usize)?
                .checked_mul(4)?
        ];
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: src_w,
                biHeight: -src_h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let got_bits = if blt_ok {
            GetDIBits(
                mem_dc,
                bitmap,
                0,
                src_h as u32,
                buf.as_mut_ptr().cast(),
                &mut bmi,
                DIB_RGB_COLORS,
            ) != 0
        } else {
            false
        };
        SelectObject(mem_dc, old_obj);
        DeleteObject(bitmap);
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        if !got_bits {
            return None;
        }
        buf
    };

    let mut rgba = bgra;
    for chunk in rgba.as_chunks_mut::<4>().0 {
        chunk.swap(0, 2);
        chunk[3] = 255;
    }
    let img = image::RgbaImage::from_raw(src_w as u32, src_h as u32, rgba)?;
    let dyn_img = image::DynamicImage::ImageRgba8(img);
    let final_img = if dyn_img.width() > MAX_ELEMENT_PREVIEW_WIDTH
        || dyn_img.height() > MAX_ELEMENT_PREVIEW_HEIGHT
    {
        dyn_img.resize(
            MAX_ELEMENT_PREVIEW_WIDTH,
            MAX_ELEMENT_PREVIEW_HEIGHT,
            FilterType::Triangle,
        )
    } else {
        dyn_img
    };
    let mut png_bytes = Vec::new();
    final_img
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .ok()?;
    ElementPreview::from_png(png_bytes, final_img.width(), final_img.height())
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

/// Idempotent initialization script injected into every Work panel browser WebView.
///
/// Installs `window.__massorcaBrowser` with:
/// - Antigravity-style DOM element inspection overlay + floating comment card anchored near the picked element
/// - In-page text find/highlight/step with match counts reported over `window.ipc.postMessage`
/// - SPA history (`pushState`/`replaceState`/`popstate`/`hashchange`) URL sync
/// - Cache-bypassing reload helper
pub(super) const BROWSER_BRIDGE_INIT_SCRIPT: &str = r#"(function() {
  if (window.__massorcaBrowser) return;

  function post(payload) {
    try {
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        window.ipc.postMessage(JSON.stringify(payload));
      }
    } catch (_) {}
  }

  // SPA navigation URL sync.
  var lastHref = '';
  function notifyUrl() {
    var href = window.location.href || '';
    if (href && href !== lastHref && href !== 'about:blank') {
      lastHref = href;
      post({ type: 'url_changed', url: href, title: document.title || '' });
    }
  }
  try {
    var origPush = history.pushState;
    if (typeof origPush === 'function') {
      history.pushState = function() {
        var res = origPush.apply(this, arguments);
        notifyUrl();
        return res;
      };
    }
    var origReplace = history.replaceState;
    if (typeof origReplace === 'function') {
      history.replaceState = function() {
        var res = origReplace.apply(this, arguments);
        notifyUrl();
        return res;
      };
    }
    window.addEventListener('popstate', notifyUrl, true);
    window.addEventListener('hashchange', notifyUrl, true);
  } catch (_) {}

  // Shadow DOM overlay host for element highlighting, floating comment card, and annotation pins.
  var overlayHost = null;
  var shadow = null;
  var hoverBox = null;
  var hoverBadge = null;
  var cardEl = null;
  var pinsLayer = null;
  var pickerActive = false;
  var hoveredEl = null;
  var selectedEl = null;
  var prevCursor = null;
  var pinCount = 0;
  var previewRequestSeq = 0;
  var pendingPreviewRequests = {};

  function ensureOverlay() {
    if (overlayHost && overlayHost.isConnected && shadow) return;
    overlayHost = document.createElement('div');
    overlayHost.id = '__massorca_overlay_host';
    overlayHost.setAttribute('data-massorca-ui', '1');
    overlayHost.style.cssText = 'position:fixed;inset:0;z-index:2147483647;pointer-events:none;margin:0;padding:0;border:0;';
    shadow = overlayHost.attachShadow({ mode: 'open' });
    var style = document.createElement('style');
    style.textContent = [
      ':host { all: initial; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }',
      '.mo-box { position: fixed; display: none; pointer-events: none; box-sizing: border-box; border: 2px solid #6366f1; background: rgba(99, 102, 241, 0.14); border-radius: 3px; transition: all 40ms ease-out; }',
      '.mo-box.locked { border-color: #818cf8; background: rgba(99, 102, 241, 0.2); box-shadow: 0 0 0 2px rgba(99, 102, 241, 0.25); }',
      '.mo-badge { position: fixed; display: none; pointer-events: none; background: #18181b; color: #f4f4f5; border: 1px solid #3f3f46; border-radius: 5px; padding: 2px 7px; font-size: 11px; line-height: 16px; font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; white-space: nowrap; max-width: 340px; overflow: hidden; text-overflow: ellipsis; box-shadow: 0 4px 12px rgba(0,0,0,0.35); }',
      '.mo-card { position: fixed; display: none; pointer-events: auto; width: 300px; max-width: calc(100vw - 24px); background: #18181b; color: #f4f4f5; border: 1px solid #3f3f46; border-radius: 10px; padding: 10px; box-shadow: 0 12px 32px rgba(0,0,0,0.48); box-sizing: border-box; }',
      '.mo-card-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 8px; }',
      '.mo-card-tag { font-family: inherit; font-size: 12px; font-weight: 600; color: #f4f4f5; background: rgba(99,102,241,0.16); border: 1px solid rgba(99,102,241,0.35); border-radius: 5px; padding: 2px 7px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 240px; }',
      '.mo-card-preview { display: none; align-items: center; justify-content: center; margin-bottom: 8px; padding: 6px; background: #09090b; border: 1px solid #27272a; border-radius: 6px; max-height: 112px; overflow: hidden; }',
      '.mo-card-preview img { max-width: 100%; max-height: 98px; object-fit: contain; display: block; border-radius: 3px; }',
      '.mo-card-close { background: transparent; border: none; color: #a1a1aa; cursor: pointer; font-size: 15px; line-height: 1; padding: 2px 5px; border-radius: 4px; }',
      '.mo-card-close:hover { color: #f4f4f5; background: rgba(255,255,255,0.08); }',
      '.mo-input { width: 100%; box-sizing: border-box; resize: vertical; min-height: 54px; max-height: 140px; background: #09090b; color: #f4f4f5; border: 1px solid #3f3f46; border-radius: 6px; padding: 7px 9px; font-size: 12.5px; line-height: 1.4; font-family: inherit; outline: none; }',
      '.mo-input:focus { border-color: #6366f1; box-shadow: 0 0 0 1px #6366f1; }',
      '.mo-card-foot { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-top: 8px; }',
      '.mo-hint { font-size: 10.5px; color: #71717a; }',
      '.mo-actions { display: flex; align-items: center; gap: 6px; }',
      '.mo-btn { border-radius: 6px; font-size: 12px; font-weight: 500; padding: 5px 10px; cursor: pointer; border: 1px solid transparent; font-family: inherit; }',
      '.mo-btn-cancel { background: transparent; color: #d4d4d8; border-color: #3f3f46; }',
      '.mo-btn-cancel:hover { background: #27272a; }',
      '.mo-btn-add { background: #6366f1; color: #ffffff; }',
      '.mo-btn-add:hover { background: #4f46e5; }',
      '.mo-pins { position: fixed; inset: 0; pointer-events: none; }',
      '.mo-pin { position: fixed; width: 20px; height: 20px; border-radius: 9999px; background: #6366f1; color: #fff; font-size: 11px; font-weight: 600; display: flex; align-items: center; justify-content: center; box-shadow: 0 2px 8px rgba(0,0,0,0.4); border: 1.5px solid #e0e7ff; transform: translate(-50%, -50%); }'
    ].join('\n');
    shadow.appendChild(style);

    pinsLayer = document.createElement('div');
    pinsLayer.className = 'mo-pins';
    shadow.appendChild(pinsLayer);

    hoverBox = document.createElement('div');
    hoverBox.className = 'mo-box';
    shadow.appendChild(hoverBox);

    hoverBadge = document.createElement('div');
    hoverBadge.className = 'mo-badge';
    shadow.appendChild(hoverBadge);

    cardEl = document.createElement('div');
    cardEl.className = 'mo-card';
    shadow.appendChild(cardEl);

    (document.documentElement || document.body).appendChild(overlayHost);
  }

  function isOwnEvent(e) {
    if (!overlayHost) return false;
    if (e.target === overlayHost) return true;
    if (typeof e.composedPath === 'function') {
      return e.composedPath().indexOf(overlayHost) !== -1;
    }
    return overlayHost.contains(e.target);
  }

  function elementClasses(el) {
    if (!el || !el.classList) return [];
    var out = [];
    for (var i = 0; i < el.classList.length && out.length < 6; i++) {
      var cls = String(el.classList[i] || '').trim();
      if (cls) out.push(cls);
    }
    return out;
  }

  function cssEscape(value) {
    if (window.CSS && typeof window.CSS.escape === 'function') {
      return window.CSS.escape(value);
    }
    return String(value).replace(/([^\w-])/g, '\\$1');
  }

  function buildSelector(el) {
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return '#' + cssEscape(el.id);
    var parts = [];
    var cur = el;
    var depth = 0;
    while (cur && cur.nodeType === 1 && depth < 4) {
      var tag = cur.tagName.toLowerCase();
      if (cur.id) {
        parts.unshift(tag + '#' + cssEscape(cur.id));
        break;
      }
      var testId = cur.getAttribute && cur.getAttribute('data-testid');
      if (testId) {
        parts.unshift(tag + '[data-testid="' + testId.replace(/"/g, '\\"') + '"]');
        break;
      }
      var seg = tag;
      var cls = elementClasses(cur).slice(0, 2);
      if (cls.length) {
        seg += '.' + cls.map(cssEscape).join('.');
      }
      var parent = cur.parentElement;
      if (parent) {
        var siblings = parent.children;
        var sameTag = 0;
        var idx = 0;
        for (var i = 0; i < siblings.length; i++) {
          if (siblings[i].tagName === cur.tagName) {
            sameTag++;
            if (siblings[i] === cur) idx = sameTag;
          }
        }
        if (sameTag > 1) seg += ':nth-of-type(' + idx + ')';
      }
      parts.unshift(seg);
      if (tag === 'body' || tag === 'html') break;
      cur = parent;
      depth++;
    }
    return parts.join(' > ');
  }

  function friendlyTagLabel(tag) {
    switch (String(tag || '').toLowerCase()) {
      case 'svg': return 'Graphic';
      case 'img':
      case 'picture': return 'Image';
      case 'button': return 'Button';
      case 'a': return 'Link';
      case 'input':
      case 'textarea':
      case 'select': return 'Input field';
      case 'h1': case 'h2': case 'h3': case 'h4': case 'h5': case 'h6': return 'Heading';
      case 'nav': return 'Navigation';
      case 'header': return 'Header';
      case 'footer': return 'Footer';
      case 'form': return 'Form';
      case 'table': return 'Table';
      case 'video': return 'Video';
      case 'canvas': return 'Canvas';
      case 'p': case 'span': case 'label': return 'Text';
      case 'li': return 'List item';
      case 'ul': case 'ol': return 'List';
      case 'section': case 'article': case 'main': case 'aside': case 'div': return 'Section';
      default: return 'Page element';
    }
  }

  function cleanLabel(raw, maxLen) {
    var s = String(raw || '').replace(/\s+/g, ' ').trim();
    if (!s) return '';
    if (s.length > maxLen) return s.slice(0, maxLen - 1) + '…';
    return s;
  }

  function friendlyElementName(el) {
    if (!el || el.nodeType !== 1) return 'Page element';
    var attrs = ['aria-label', 'alt', 'placeholder', 'title'];
    for (var i = 0; i < attrs.length; i++) {
      var val = cleanLabel(el.getAttribute && el.getAttribute(attrs[i]), 40);
      if (val) return val;
    }
    var tag = (el.tagName || '').toLowerCase();
    if (tag === 'svg' && el.querySelector) {
      var svgTitle = el.querySelector('title');
      if (svgTitle) {
        var st = cleanLabel(svgTitle.textContent, 40);
        if (st) return st;
      }
      var cur = el.parentElement;
      for (var hop = 0; cur && hop < 2; hop++, cur = cur.parentElement) {
        var pLabel = cleanLabel(cur.getAttribute && (cur.getAttribute('aria-label') || cur.getAttribute('title')), 40);
        if (pLabel) return pLabel;
      }
    }
    var text = cleanLabel(el.innerText || el.textContent, 40);
    if (text) return text;
    if (el.querySelector) {
      var nestedImg = el.querySelector('img[alt], svg[aria-label]');
      if (nestedImg) {
        var nested = cleanLabel(nestedImg.getAttribute('alt') || nestedImg.getAttribute('aria-label'), 40);
        if (nested) return nested;
      }
    }
    return friendlyTagLabel(tag);
  }

  function elementSnippet(el) {
    var raw = (el.innerText || el.textContent || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('alt') || el.getAttribute('title') || '').replace(/\s+/g, ' ').trim();
    if (raw.length > 120) return raw.slice(0, 117) + '...';
    return raw;
  }

  var SVG_INNER_TAGS = {
    path: 1, g: 1, circle: 1, ellipse: 1, rect: 1, polygon: 1, polyline: 1,
    line: 1, use: 1, text: 1, tspan: 1, textpath: 1, defs: 1, symbol: 1,
    clippath: 1, mask: 1, pattern: 1, lineargradient: 1, radialgradient: 1,
    stop: 1, filter: 1, image: 1, switch: 1, foreignobject: 1, title: 1, desc: 1
  };
  var SVG_NON_PAINT_TAGS = {
    defs: 1, symbol: 1, lineargradient: 1, radialgradient: 1,
    clippath: 1, mask: 1, pattern: 1, filter: 1, stop: 1
  };
  var SVG_OPTIONAL_NONE_PROPS = {
    transform: 1, 'transform-origin': 1, 'clip-path': 1, mask: 1, filter: 1
  };

  function normalizePickedElement(el) {
    if (!el || el.nodeType !== 1) return el;
    var tag = (el.tagName || '').toLowerCase();
    if (tag === 'svg') return el;
    var isSvgChild = !!SVG_INNER_TAGS[tag] ||
      (el.namespaceURI === 'http://www.w3.org/2000/svg' && tag !== 'svg');
    if (isSvgChild) {
      var ownerSvg = (el.closest && el.closest('svg')) || el.ownerSVGElement;
      if (ownerSvg) return ownerSvg;
    }
    return el;
  }

  function effectiveBackground(el) {
    var cur = el;
    while (cur && cur.nodeType === 1) {
      try {
        var bg = window.getComputedStyle(cur).backgroundColor;
        if (bg && bg !== 'transparent' && bg !== 'rgba(0, 0, 0, 0)') {
          return bg;
        }
      } catch (_) {}
      cur = cur.parentElement;
    }
    return '#ffffff';
  }

  function inlineSvgStyles(orig, clone, budget) {
    if (!orig || !clone || budget.left <= 0) return;
    budget.left -= 1;
    var tag = (orig.tagName || '').toLowerCase();
    var isNonPaint = !!SVG_NON_PAINT_TAGS[tag];
    try {
      var cs = window.getComputedStyle(orig);
      var props = [
        'fill', 'fill-opacity', 'fill-rule', 'clip-rule', 'clip-path', 'mask', 'filter',
        'stroke', 'stroke-width', 'stroke-opacity', 'stroke-linecap', 'stroke-linejoin',
        'stroke-dasharray', 'stroke-dashoffset', 'stroke-miterlimit',
        'stop-color', 'stop-opacity', 'opacity', 'color', 'transform', 'transform-origin',
        'vector-effect', 'paint-order', 'font-family', 'font-size', 'font-weight',
        'font-style', 'text-anchor', 'dominant-baseline', 'visibility', 'display', 'overflow'
      ];
      for (var i = 0; i < props.length; i++) {
        var prop = props[i];
        if (isNonPaint && (prop === 'fill' || prop === 'fill-opacity' || prop === 'stroke' || prop === 'stroke-width' || prop === 'stroke-opacity')) {
          continue;
        }
        var val = cs.getPropertyValue(prop);
        if (!val) continue;
        if (SVG_OPTIONAL_NONE_PROPS[prop] && val === 'none') continue;
        if (prop === 'display' && val === 'none' && isNonPaint) continue;
        clone.style.setProperty(prop, val);
      }
    } catch (_) {}
    var oc = orig.children || [];
    var cc = clone.children || [];
    for (var j = 0; j < oc.length && j < cc.length && budget.left > 0; j++) {
      inlineSvgStyles(oc[j], cc[j], budget);
    }
  }

  function extractFragmentId(ref) {
    if (!ref) return null;
    var s = String(ref).trim();
    var hashIdx = s.indexOf('#');
    if (hashIdx === -1) return null;
    if (hashIdx > 0) {
      var prefix = s.slice(0, hashIdx);
      var base = (window.location.href || '').split('#')[0];
      if (prefix !== base) return null;
    }
    var id = s.slice(hashIdx + 1).trim();
    return id || null;
  }

  function collectUrlRefIds(text, out) {
    if (!text || text.indexOf('url(') === -1) return;
    var re = /url\(\s*(['"]?)(.*?)\1\s*\)/gi;
    var m;
    while ((m = re.exec(text)) !== null) {
      var id = extractFragmentId(m[2]);
      if (id) out.push(id);
    }
  }

  function resolveSvgReferences(origSvg, cloneSvg) {
    cloneSvg.setAttribute('xmlns', 'http://www.w3.org/2000/svg');
    cloneSvg.setAttribute('xmlns:xlink', 'http://www.w3.org/1999/xlink');
    var doc = origSvg.ownerDocument || document;
    var existingIds = {};
    if (cloneSvg.id) existingIds[cloneSvg.id] = true;
    var idNodes = cloneSvg.querySelectorAll ? cloneSvg.querySelectorAll('[id]') : [];
    for (var i = 0; i < idNodes.length; i++) {
      if (idNodes[i].id) existingIds[idNodes[i].id] = true;
    }

    var defsEl = cloneSvg.querySelector ? cloneSvg.querySelector('defs') : null;
    function ensureDefs() {
      if (!defsEl) {
        defsEl = doc.createElementNS('http://www.w3.org/2000/svg', 'defs');
        cloneSvg.insertBefore(defsEl, cloneSvg.firstChild);
      }
      return defsEl;
    }

    var urlAttrs = ['fill', 'stroke', 'clip-path', 'mask', 'filter', 'marker-start', 'marker-mid', 'marker-end'];
    var queue = [cloneSvg];
    var imported = 0;

    while (queue.length > 0 && imported < 32) {
      var root = queue.shift();
      var nodes = [root];
      if (root.querySelectorAll) {
        var descendants = root.querySelectorAll('*');
        for (var d = 0; d < descendants.length; d++) nodes.push(descendants[d]);
      }
      for (var n = 0; n < nodes.length && imported < 32; n++) {
        var node = nodes[n];
        var nTag = (node.tagName || '').toLowerCase();
        var refIds = [];

        if (nTag === 'use') {
          var hrefVal = node.getAttribute('href') ||
            (node.getAttributeNS ? node.getAttributeNS('http://www.w3.org/1999/xlink', 'href') : '') ||
            node.getAttribute('xlink:href');
          var useId = extractFragmentId(hrefVal);
          if (useId) {
            node.setAttribute('href', '#' + useId);
            if (node.hasAttribute('xlink:href')) {
              node.setAttribute('xlink:href', '#' + useId);
            }
            refIds.push(useId);
          }
        }

        for (var a = 0; a < urlAttrs.length; a++) {
          var attrVal = node.getAttribute && node.getAttribute(urlAttrs[a]);
          if (attrVal) collectUrlRefIds(attrVal, refIds);
        }
        if (node.style && node.style.cssText) {
          collectUrlRefIds(node.style.cssText, refIds);
        }

        for (var r = 0; r < refIds.length && imported < 32; r++) {
          var id = refIds[r];
          if (!id || existingIds[id]) continue;
          existingIds[id] = true;
          var targetOrig = doc.getElementById ? doc.getElementById(id) : null;
          if (!targetOrig || (targetOrig.closest && targetOrig.closest('[data-massorca-ui]'))) continue;
          var targetClone = targetOrig.cloneNode(true);
          inlineSvgStyles(targetOrig, targetClone, { left: 128 });
          if (targetClone.style && targetClone.style.display === 'none') {
            targetClone.style.removeProperty('display');
          }
          ensureDefs().appendChild(targetClone);
          queue.push(targetClone);
          imported += 1;
        }
      }
    }
  }

  function extractCssUrl(cssValue) {
    if (!cssValue || cssValue === 'none') return null;
    var m = String(cssValue).match(/url\(\s*(['"]?)(.*?)\1\s*\)/i);
    return m && m[2] ? m[2] : null;
  }

  function hasNonDataCssUrl(cssValue) {
    if (!cssValue || cssValue === 'none') return false;
    var re = /url\(\s*(['"]?)(.*?)\1\s*\)/gi;
    var m;
    while ((m = re.exec(String(cssValue))) !== null) {
      var u = (m[2] || '').trim();
      if (u && u.indexOf('data:') !== 0) return true;
    }
    return false;
  }

  function inlineHtmlStyles(orig, clone, budget) {
    if (!orig || !clone || budget.left <= 0) return;
    budget.left -= 1;
    try {
      var cs = window.getComputedStyle(orig);
      var props = [
        'color', 'background-color', 'background-size', 'background-position', 'background-repeat',
        'box-shadow', 'border-top-color', 'border-right-color', 'border-bottom-color', 'border-left-color',
        'border-top-width', 'border-right-width', 'border-bottom-width', 'border-left-width',
        'border-top-style', 'border-right-style', 'border-bottom-style', 'border-left-style',
        'border-radius', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
        'font-family', 'font-size', 'font-weight', 'font-style', 'line-height', 'letter-spacing',
        'text-align', 'text-decoration', 'display', 'flex-direction', 'align-items', 'justify-content',
        'gap', 'box-sizing', 'opacity', 'fill', 'stroke', 'stroke-width', 'white-space'
      ];
      for (var i = 0; i < props.length; i++) {
        var val = cs.getPropertyValue(props[i]);
        if (val) clone.style.setProperty(props[i], val);
      }
      var bgImg = cs.getPropertyValue('background-image');
      if (bgImg && bgImg !== 'none' && !hasNonDataCssUrl(bgImg)) {
        clone.style.setProperty('background-image', bgImg);
      }
      clone.style.setProperty('margin', '0');
    } catch (_) {}
    var oc = orig.children || [];
    var cc = clone.children || [];
    for (var j = 0; j < oc.length && j < cc.length && budget.left > 0; j++) {
      var childTag = (oc[j].tagName || '').toLowerCase();
      if (childTag === 'script' || childTag === 'iframe' || childTag === 'object' || childTag === 'noscript') {
        cc[j].remove();
        continue;
      }
      inlineHtmlStyles(oc[j], cc[j], budget);
    }
  }

  function fitCanvasDims(srcW, srcH, maxW, maxH) {
    var w = Math.max(1, srcW);
    var h = Math.max(1, srcH);
    var scale = Math.min(maxW / w, maxH / h, 1);
    return {
      width: Math.max(24, Math.round(w * scale)),
      height: Math.max(20, Math.round(h * scale))
    };
  }

  function fitSvgDims(srcW, srcH, maxW, maxH) {
    var w = Math.max(1, srcW);
    var h = Math.max(1, srcH);
    var maxFit = Math.min(maxW / w, maxH / h);
    var scale = Math.min(maxFit, 1);
    if (w < 48 || h < 48) {
      var minUp = Math.max(48 / Math.max(w, h), 1);
      var targetScale = Math.min(maxFit, Math.max(4, minUp));
      scale = Math.max(scale, targetScale);
    }
    return {
      width: Math.max(24, Math.round(w * scale)),
      height: Math.max(20, Math.round(h * scale))
    };
  }

  function isCanvasUniformColor(canvas, ctx) {
    try {
      var w = canvas.width;
      var h = canvas.height;
      if (w <= 0 || h <= 0) return true;
      var data = ctx.getImageData(0, 0, w, h).data;
      if (!data || data.length < 4) return true;
      var r0 = data[0];
      var g0 = data[1];
      var b0 = data[2];
      var a0 = data[3];
      for (var i = 4; i < data.length; i += 4) {
        if (
          Math.abs(data[i] - r0) > 2 ||
          Math.abs(data[i + 1] - g0) > 2 ||
          Math.abs(data[i + 2] - b0) > 2 ||
          Math.abs(data[i + 3] - a0) > 2
        ) {
          return false;
        }
      }
      return true;
    } catch (_) {
      // SecurityError on tainted canvas or readback failure -> treat as blank/unusable.
      return true;
    }
  }

  function drawImageUrlToPng(url, outW, outH, bgColor) {
    return new Promise(function(resolve) {
      var settled = false;
      function finish(val) {
        if (settled) return;
        settled = true;
        resolve(val);
      }
      var timer = setTimeout(function() { finish(null); }, 220);
      try {
        var img = new Image();
        img.onload = function() {
          clearTimeout(timer);
          try {
            var pad = 6;
            var cw = Math.min(280, outW + pad * 2);
            var ch = Math.min(140, outH + pad * 2);
            var canvas = document.createElement('canvas');
            canvas.width = cw;
            canvas.height = ch;
            var ctx = canvas.getContext('2d');
            if (!ctx) return finish(null);
            ctx.fillStyle = bgColor || '#ffffff';
            ctx.fillRect(0, 0, cw, ch);
            var innerW = cw - pad * 2;
            var innerH = ch - pad * 2;
            var natW = img.naturalWidth || outW;
            var natH = img.naturalHeight || outH;
            var ratio = Math.min(innerW / Math.max(1, natW), innerH / Math.max(1, natH), 1);
            var dw = Math.max(1, Math.round(natW * ratio));
            var dh = Math.max(1, Math.round(natH * ratio));
            ctx.drawImage(img, Math.round((cw - dw) / 2), Math.round((ch - dh) / 2), dw, dh);
            if (isCanvasUniformColor(canvas, ctx)) return finish(null);
            var png = canvas.toDataURL('image/png');
            if (png && png.indexOf('data:image/png;base64,') === 0) {
              finish({ dataUrl: png, width: cw, height: ch });
            } else {
              finish(null);
            }
          } catch (_) {
            finish(null);
          }
        };
        img.onerror = function() {
          clearTimeout(timer);
          finish(null);
        };
        img.src = url;
      } catch (_) {
        clearTimeout(timer);
        finish(null);
      }
    });
  }

  function drawMaskImageToPng(maskUrl, maskColor, outW, outH, bgColor) {
    return new Promise(function(resolve) {
      var settled = false;
      function finish(val) {
        if (settled) return;
        settled = true;
        resolve(val);
      }
      var timer = setTimeout(function() { finish(null); }, 220);
      try {
        var img = new Image();
        img.onload = function() {
          clearTimeout(timer);
          try {
            var pad = 6;
            var cw = Math.min(280, outW + pad * 2);
            var ch = Math.min(140, outH + pad * 2);
            var canvas = document.createElement('canvas');
            canvas.width = cw;
            canvas.height = ch;
            var ctx = canvas.getContext('2d');
            if (!ctx) return finish(null);
            var innerW = cw - pad * 2;
            var innerH = ch - pad * 2;
            var natW = img.naturalWidth || outW;
            var natH = img.naturalHeight || outH;
            var ratio = Math.min(innerW / Math.max(1, natW), innerH / Math.max(1, natH));
            var dw = Math.max(1, Math.round(natW * ratio));
            var dh = Math.max(1, Math.round(natH * ratio));
            ctx.drawImage(img, Math.round((cw - dw) / 2), Math.round((ch - dh) / 2), dw, dh);
            ctx.globalCompositeOperation = 'source-in';
            ctx.fillStyle = maskColor || '#f4f4f5';
            ctx.fillRect(0, 0, cw, ch);
            ctx.globalCompositeOperation = 'destination-over';
            ctx.fillStyle = bgColor || '#ffffff';
            ctx.fillRect(0, 0, cw, ch);
            ctx.globalCompositeOperation = 'source-over';
            if (isCanvasUniformColor(canvas, ctx)) return finish(null);
            var png = canvas.toDataURL('image/png');
            if (png && png.indexOf('data:image/png;base64,') === 0) {
              finish({ dataUrl: png, width: cw, height: ch });
            } else {
              finish(null);
            }
          } catch (_) {
            finish(null);
          }
        };
        img.onerror = function() {
          clearTimeout(timer);
          finish(null);
        };
        img.src = maskUrl;
      } catch (_) {
        clearTimeout(timer);
        finish(null);
      }
    });
  }

  function drawDirectElementToPng(target, outW, outH, bgColor) {
    try {
      var pad = 6;
      var dims = fitCanvasDims(outW, outH, 268, 128);
      var cw = Math.min(280, dims.width + pad * 2);
      var ch = Math.min(140, dims.height + pad * 2);
      var canvas = document.createElement('canvas');
      canvas.width = cw;
      canvas.height = ch;
      var ctx = canvas.getContext('2d');
      if (!ctx) return null;
      ctx.fillStyle = bgColor || '#ffffff';
      ctx.fillRect(0, 0, cw, ch);
      var innerW = cw - pad * 2;
      var innerH = ch - pad * 2;
      var natW = target.naturalWidth || target.width || outW;
      var natH = target.naturalHeight || target.height || outH;
      var ratio = Math.min(innerW / Math.max(1, natW), innerH / Math.max(1, natH), 1);
      var dw = Math.max(1, Math.round(natW * ratio));
      var dh = Math.max(1, Math.round(natH * ratio));
      ctx.drawImage(target, Math.round((cw - dw) / 2), Math.round((ch - dh) / 2), dw, dh);
      if (isCanvasUniformColor(canvas, ctx)) return null;
      var png = canvas.toDataURL('image/png');
      if (png && png.indexOf('data:image/png;base64,') === 0) {
        return { dataUrl: png, width: cw, height: ch };
      }
    } catch (_) {
      // SecurityError on tainted cross-origin media -> return null for native fallback.
    }
    return null;
  }

  function captureElementPreview(el) {
    return new Promise(function(resolve) {
      try {
        el = normalizePickedElement(el);
        var rect = el.getBoundingClientRect();
        var srcW = Math.max(1, Math.round(rect.width));
        var srcH = Math.max(1, Math.round(rect.height));
        var dims = fitCanvasDims(srcW, srcH, 268, 128);
        var bg = effectiveBackground(el);
        var tag = (el.tagName || '').toLowerCase();

        // 1. Direct SVG (or container whose primary content is an SVG, e.g. Google logo).
        var svgTarget = tag === 'svg' ? el : null;
        if (!svgTarget && el.querySelectorAll) {
          var svgs = el.querySelectorAll('svg');
          if (svgs.length === 1 && !cleanLabel(el.innerText, 40)) {
            svgTarget = svgs[0];
          }
        }
        if (svgTarget) {
          try {
            var sRect = svgTarget.getBoundingClientRect();
            var sw = Math.max(1, Math.round(sRect.width || srcW));
            var sh = Math.max(1, Math.round(sRect.height || srcH));
            var sDims = fitSvgDims(sw, sh, 268, 128);
            var cloneSvg = svgTarget.cloneNode(true);
            if (!cloneSvg.getAttribute('viewBox')) {
              cloneSvg.setAttribute('viewBox', '0 0 ' + sw + ' ' + sh);
            }
            inlineSvgStyles(svgTarget, cloneSvg, { left: 512 });
            resolveSvgReferences(svgTarget, cloneSvg);
            cloneSvg.style.removeProperty('width');
            cloneSvg.style.removeProperty('height');
            cloneSvg.style.removeProperty('max-width');
            cloneSvg.style.removeProperty('max-height');
            cloneSvg.style.removeProperty('min-width');
            cloneSvg.style.removeProperty('min-height');
            cloneSvg.setAttribute('width', String(sDims.width));
            cloneSvg.setAttribute('height', String(sDims.height));
            var xml = new XMLSerializer().serializeToString(cloneSvg);
            var svgUrl = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(xml);
            drawImageUrlToPng(svgUrl, sDims.width, sDims.height, bg).then(resolve);
            return;
          } catch (_) {
            resolve(null);
            return;
          }
        }

        // 2. Direct <canvas>, <img>, <picture>, or container wrapping a primary <img>.
        if (tag === 'canvas') {
          resolve(drawDirectElementToPng(el, srcW, srcH, bg));
          return;
        }
        var imgTarget = tag === 'img' ? el : null;
        if (!imgTarget && tag === 'picture' && el.querySelector) {
          imgTarget = el.querySelector('img');
        }
        if (!imgTarget && el.querySelectorAll) {
          var imgs = el.querySelectorAll('img');
          if (imgs.length === 1 && !cleanLabel(el.innerText, 40)) {
            imgTarget = imgs[0];
          }
        }
        if (imgTarget) {
          if (imgTarget.complete && imgTarget.naturalWidth > 0) {
            var iRect = imgTarget.getBoundingClientRect();
            var iw = Math.max(1, Math.round(iRect.width || imgTarget.naturalWidth || srcW));
            var ih = Math.max(1, Math.round(iRect.height || imgTarget.naturalHeight || srcH));
            resolve(drawDirectElementToPng(imgTarget, iw, ih, bg));
          } else {
            resolve(null);
          }
          return;
        }

        // 3. CSS mask-image / background-image icons without text content.
        try {
          var elStyle = window.getComputedStyle(el);
          var maskUrl = extractCssUrl(
            elStyle.getPropertyValue('mask-image') ||
            elStyle.getPropertyValue('-webkit-mask-image')
          );
          if (maskUrl && !cleanLabel(el.innerText, 40)) {
            var maskColor = (elStyle.backgroundColor && elStyle.backgroundColor !== 'transparent' && elStyle.backgroundColor !== 'rgba(0, 0, 0, 0)')
              ? elStyle.backgroundColor
              : (elStyle.color || '#f4f4f5');
            var mDims = fitSvgDims(srcW, srcH, 268, 128);
            drawMaskImageToPng(maskUrl, maskColor, mDims.width, mDims.height, bg).then(resolve);
            return;
          }
          var bgUrl = extractCssUrl(elStyle.getPropertyValue('background-image'));
          if (bgUrl && !cleanLabel(el.innerText, 40)) {
            var isSvgBg = bgUrl.indexOf('data:image/svg+xml') === 0 || /\.svg(?:$|[?#])/i.test(bgUrl);
            var bDims = isSvgBg ? fitSvgDims(srcW, srcH, 268, 128) : dims;
            drawImageUrlToPng(bgUrl, bDims.width, bDims.height, bg).then(resolve);
            return;
          }
        } catch (_) {}

        // 4. General HTML element via SVG foreignObject with inlined computed styles.
        try {
          var clone = el.cloneNode(true);
          // External <img> or non-data background URLs taint or fail inside foreignObject; defer to native capture.
          if (clone.querySelectorAll) {
            var nestedImgs = clone.querySelectorAll('img');
            for (var k = 0; k < nestedImgs.length; k++) {
              var src = nestedImgs[k].getAttribute('src') || '';
              if (src && src.indexOf('data:') !== 0) {
                resolve(null);
                return;
              }
            }
          }
          inlineHtmlStyles(el, clone, { left: 64 });
          clone.style.width = srcW + 'px';
          clone.style.height = srcH + 'px';
          var wrapper = document.createElement('div');
          wrapper.setAttribute('xmlns', 'http://www.w3.org/1999/xhtml');
          wrapper.style.cssText = 'margin:0;padding:0;width:' + srcW + 'px;height:' + srcH + 'px;overflow:hidden;background:' + bg + ';';
          wrapper.appendChild(clone);
          var bodyXml = new XMLSerializer().serializeToString(wrapper);
          var foSvg = '<svg xmlns="http://www.w3.org/2000/svg" width="' + srcW + '" height="' + srcH + '">' +
            '<foreignObject width="100%" height="100%">' + bodyXml + '</foreignObject></svg>';
          var foUrl = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(foSvg);
          drawImageUrlToPng(foUrl, dims.width, dims.height, bg).then(resolve);
          return;
        } catch (_) {}

        resolve(null);
      } catch (_) {
        resolve(null);
      }
    });
  }

  function cancelPendingPreviews() {
    var keys = Object.keys(pendingPreviewRequests);
    for (var i = 0; i < keys.length; i++) {
      var pending = pendingPreviewRequests[keys[i]];
      delete pendingPreviewRequests[keys[i]];
      if (pending && pending.cancel) pending.cancel();
    }
  }

  function deliverPreview(requestId, dataUrl) {
    var entry = pendingPreviewRequests[requestId];
    if (!entry) return;
    delete pendingPreviewRequests[requestId];
    if (entry.timer) clearTimeout(entry.timer);
    var validUrl = typeof dataUrl === 'string' && dataUrl.indexOf('data:image/png;base64,') === 0
      ? dataUrl
      : null;
    entry.finish(validUrl);
  }

  function requestNativePreview(el, rect, onRestore) {
    return new Promise(function(resolve) {
      if (!window.ipc || typeof window.ipc.postMessage !== 'function') {
        resolve(null);
        return;
      }
      if (!rect || rect.width <= 1 || rect.height <= 1) {
        resolve(null);
        return;
      }
      previewRequestSeq += 1;
      var reqId = 'prv-' + previewRequestSeq;
      var settled = false;
      var prevBoxDisplay = hoverBox ? hoverBox.style.display : '';
      var prevBadgeDisplay = hoverBadge ? hoverBadge.style.display : '';
      var prevCardDisplay = cardEl ? cardEl.style.display : '';

      function restoreOverlay() {
        if (!pickerActive || selectedEl !== el) return;
        if (hoverBox) hoverBox.style.display = prevBoxDisplay || 'block';
        if (hoverBadge) hoverBadge.style.display = prevBadgeDisplay || 'block';
        if (cardEl) cardEl.style.display = prevCardDisplay || 'block';
        if (typeof onRestore === 'function') onRestore();
      }

      function finish(dataUrl) {
        if (settled) return;
        settled = true;
        restoreOverlay();
        if (!dataUrl) {
          resolve(null);
          return;
        }
        var dims = fitCanvasDims(Math.max(1, Math.round(rect.width)), Math.max(1, Math.round(rect.height)), 280, 140);
        resolve({ dataUrl: dataUrl, width: dims.width, height: dims.height });
      }

      var timer = setTimeout(function() {
        delete pendingPreviewRequests[reqId];
        finish(null);
      }, 450);

      pendingPreviewRequests[reqId] = {
        finish: finish,
        timer: timer,
        cancel: function() {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          resolve(null);
        }
      };

      if (hoverBox) hoverBox.style.display = 'none';
      if (hoverBadge) hoverBadge.style.display = 'none';
      if (cardEl) cardEl.style.display = 'none';

      var raf = typeof window.requestAnimationFrame === 'function'
        ? window.requestAnimationFrame.bind(window)
        : function(cb) { return setTimeout(cb, 16); };
      raf(function() {
        setTimeout(function() {
          if (settled || !pickerActive || selectedEl !== el) {
            delete pendingPreviewRequests[reqId];
            clearTimeout(timer);
            finish(null);
            return;
          }
          post({
            type: 'preview_request',
            request_id: reqId,
            x: rect.left,
            y: rect.top,
            width: rect.width,
            height: rect.height
          });
        }, 0);
      });
    });
  }

  function positionHighlight(el, locked) {
    if (!el || !hoverBox || !hoverBadge) return;
    var r = el.getBoundingClientRect();
    hoverBox.style.display = 'block';
    hoverBox.style.left = r.left + 'px';
    hoverBox.style.top = r.top + 'px';
    hoverBox.style.width = Math.max(2, r.width) + 'px';
    hoverBox.style.height = Math.max(2, r.height) + 'px';
    hoverBox.className = locked ? 'mo-box locked' : 'mo-box';

    hoverBadge.textContent = friendlyElementName(el) + ' · ' + Math.round(r.width) + '×' + Math.round(r.height);
    hoverBadge.style.display = 'block';
    var badgeTop = r.top >= 28 ? r.top - 24 : Math.min(window.innerHeight - 24, r.bottom + 6);
    var badgeLeft = Math.max(6, Math.min(window.innerWidth - 220, r.left));
    hoverBadge.style.top = Math.max(4, badgeTop) + 'px';
    hoverBadge.style.left = badgeLeft + 'px';
  }

  function openCommentCard(el) {
    ensureOverlay();
    cancelPendingPreviews();
    el = normalizePickedElement(el);
    selectedEl = el;
    positionHighlight(el, true);
    var r = el.getBoundingClientRect();
    var displayName = friendlyElementName(el);
    var capturedPreview = null;

    cardEl.innerHTML = '';
    var head = document.createElement('div');
    head.className = 'mo-card-head';
    var tagSpan = document.createElement('span');
    tagSpan.className = 'mo-card-tag';
    tagSpan.textContent = displayName;
    var closeBtn = document.createElement('button');
    closeBtn.className = 'mo-card-close';
    closeBtn.type = 'button';
    closeBtn.textContent = '×';
    closeBtn.setAttribute('aria-label', 'Cancel');
    head.appendChild(tagSpan);
    head.appendChild(closeBtn);

    var previewWrap = document.createElement('div');
    previewWrap.className = 'mo-card-preview';

    var input = document.createElement('textarea');
    input.className = 'mo-input';
    input.rows = 2;
    input.placeholder = 'Add a comment for the agent...';

    var previewPromise = captureElementPreview(el).then(function(res) {
      if (res) return res;
      return requestNativePreview(el, el.getBoundingClientRect(), function() {
        if (input && input.isConnected) input.focus();
      });
    });
    previewPromise.then(function(res) {
      capturedPreview = res;
      if (res && res.dataUrl && previewWrap.isConnected) {
        var previewImg = document.createElement('img');
        previewImg.onload = function() {
          if (capturedPreview === res && previewImg.naturalWidth > 0 && previewImg.naturalHeight > 0) {
            res.width = previewImg.naturalWidth;
            res.height = previewImg.naturalHeight;
          }
        };
        previewImg.src = res.dataUrl;
        previewImg.alt = displayName;
        previewWrap.innerHTML = '';
        previewWrap.appendChild(previewImg);
        previewWrap.style.display = 'flex';
      }
    });

    var foot = document.createElement('div');
    foot.className = 'mo-card-foot';
    var hint = document.createElement('span');
    hint.className = 'mo-hint';
    hint.textContent = 'Enter to add · Shift+Enter newline';
    var actions = document.createElement('div');
    actions.className = 'mo-actions';
    var cancelBtn = document.createElement('button');
    cancelBtn.className = 'mo-btn mo-btn-cancel';
    cancelBtn.type = 'button';
    cancelBtn.textContent = 'Cancel';
    var addBtn = document.createElement('button');
    addBtn.className = 'mo-btn mo-btn-add';
    addBtn.type = 'button';
    addBtn.textContent = 'Add';
    actions.appendChild(cancelBtn);
    actions.appendChild(addBtn);
    foot.appendChild(hint);
    foot.appendChild(actions);

    cardEl.appendChild(head);
    cardEl.appendChild(previewWrap);
    cardEl.appendChild(input);
    cardEl.appendChild(foot);
    cardEl.style.display = 'block';

    // Anchor card near element bounds, strictly clamped inside the viewport.
    var cardW = 300;
    var cardH = 220;
    var left = Math.max(12, Math.min(window.innerWidth - cardW - 12, r.left));
    var top = r.bottom + 10;
    if (top + cardH > window.innerHeight - 12) {
      top = Math.max(12, r.top - cardH - 10);
    }
    cardEl.style.left = left + 'px';
    cardEl.style.top = top + 'px';

    function cancel() {
      setPickerActive(false);
      post({ type: 'picker_cancelled' });
    }

    var submitted = false;
    function submit() {
      if (submitted) return;
      submitted = true;
      var rect = el.getBoundingClientRect();
      var comment = (input.value || '').trim();
      var doneWithPreview = function(preview) {
        post({
          type: 'element_annotated',
          tag: (el.tagName || 'element').toLowerCase(),
          selector: buildSelector(el),
          element_id: el.id ? String(el.id) : null,
          classes: elementClasses(el),
          display_name: displayName,
          text_snippet: elementSnippet(el),
          x: Math.round(rect.left),
          y: Math.round(rect.top),
          width: Math.round(rect.width),
          height: Math.round(rect.height),
          page_url: window.location.href || '',
          page_title: document.title || '',
          comment: comment,
          preview_data_url: preview && preview.dataUrl ? preview.dataUrl : null,
          preview_width: preview && preview.width ? preview.width : 0,
          preview_height: preview && preview.height ? preview.height : 0
        });
        pinCount += 1;
        if (pinsLayer) {
          var pin = document.createElement('div');
          pin.className = 'mo-pin';
          pin.textContent = String(pinCount);
          pin.style.left = Math.max(12, Math.min(window.innerWidth - 12, rect.right)) + 'px';
          pin.style.top = Math.max(12, Math.min(window.innerHeight - 12, rect.top)) + 'px';
          pinsLayer.appendChild(pin);
        }
        setPickerActive(false);
      };
      if (capturedPreview) {
        doneWithPreview(capturedPreview);
      } else {
        var race = Promise.race([
          previewPromise,
          new Promise(function(res) { setTimeout(function() { res(null); }, 400); })
        ]);
        race.then(doneWithPreview);
      }
    }

    closeBtn.addEventListener('click', cancel);
    cancelBtn.addEventListener('click', cancel);
    addBtn.addEventListener('click', submit);
    input.addEventListener('keydown', function(ev) {
      if (ev.key === 'Escape') {
        ev.preventDefault();
        ev.stopPropagation();
        cancel();
      } else if (ev.key === 'Enter' && !ev.shiftKey) {
        ev.preventDefault();
        ev.stopPropagation();
        submit();
      }
    });

    setTimeout(function() { input.focus(); }, 0);
  }

  function onMouseMove(e) {
    if (!pickerActive || selectedEl || isOwnEvent(e)) return;
    var rawEl = document.elementFromPoint(e.clientX, e.clientY);
    if (!rawEl || rawEl === overlayHost || (overlayHost && overlayHost.contains(rawEl))) return;
    var el = normalizePickedElement(rawEl);
    if (!el || el === overlayHost || (overlayHost && overlayHost.contains(el))) return;
    hoveredEl = el;
    positionHighlight(el, false);
  }

  function blockPointer(e) {
    if (!pickerActive || isOwnEvent(e)) return;
    e.preventDefault();
    e.stopPropagation();
    e.stopImmediatePropagation();
  }

  function onClick(e) {
    if (!pickerActive || isOwnEvent(e)) return;
    e.preventDefault();
    e.stopPropagation();
    e.stopImmediatePropagation();
    var rawEl = document.elementFromPoint(e.clientX, e.clientY) || hoveredEl;
    var el = normalizePickedElement(rawEl);
    if (!el || el === overlayHost || (overlayHost && overlayHost.contains(el))) return;
    openCommentCard(el);
  }

  function onKeyDown(e) {
    if (!pickerActive) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      setPickerActive(false);
      post({ type: 'picker_cancelled' });
    }
  }

  function onViewportChange() {
    if (!pickerActive) return;
    if (selectedEl) {
      positionHighlight(selectedEl, true);
    } else if (hoveredEl) {
      positionHighlight(hoveredEl, false);
    }
  }

  function setPickerActive(active) {
    active = !!active;
    if (active === pickerActive && !selectedEl) return;
    pickerActive = active;
    hoveredEl = null;
    selectedEl = null;
    if (active) {
      ensureOverlay();
      if (prevCursor === null) {
        prevCursor = document.documentElement.style.cursor || '';
      }
      document.documentElement.style.cursor = 'crosshair';
      document.addEventListener('mousemove', onMouseMove, true);
      document.addEventListener('mousedown', blockPointer, true);
      document.addEventListener('pointerdown', blockPointer, true);
      document.addEventListener('click', onClick, true);
      document.addEventListener('keydown', onKeyDown, true);
      window.addEventListener('scroll', onViewportChange, true);
      window.addEventListener('resize', onViewportChange, true);
    } else {
      cancelPendingPreviews();
      document.removeEventListener('mousemove', onMouseMove, true);
      document.removeEventListener('mousedown', blockPointer, true);
      document.removeEventListener('pointerdown', blockPointer, true);
      document.removeEventListener('click', onClick, true);
      document.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('scroll', onViewportChange, true);
      window.removeEventListener('resize', onViewportChange, true);
      if (prevCursor !== null) {
        document.documentElement.style.cursor = prevCursor;
        prevCursor = null;
      }
      if (hoverBox) hoverBox.style.display = 'none';
      if (hoverBadge) hoverBadge.style.display = 'none';
      if (cardEl) cardEl.style.display = 'none';
    }
  }

  function clearAnnotations() {
    setPickerActive(false);
    pinCount = 0;
    if (pinsLayer) pinsLayer.innerHTML = '';
  }

  // Find-in-page highlighter.
  var findMarks = [];
  var findQuery = '';
  var findIndex = -1;

  function unwrapFindMarks() {
    var marks = document.querySelectorAll('mark[data-massorca-find="1"]');
    for (var i = 0; i < marks.length; i++) {
      var m = marks[i];
      var parent = m.parentNode;
      if (parent) {
        parent.replaceChild(document.createTextNode(m.textContent || ''), m);
        parent.normalize();
      }
    }
    findMarks = [];
  }

  function paintActiveMark() {
    for (var i = 0; i < findMarks.length; i++) {
      if (i === findIndex) {
        findMarks[i].style.background = '#f97316';
        findMarks[i].style.color = '#ffffff';
        try {
          findMarks[i].scrollIntoView({ block: 'center', inline: 'nearest' });
        } catch (_) {}
      } else {
        findMarks[i].style.background = 'rgba(250, 204, 21, 0.45)';
        findMarks[i].style.color = 'inherit';
      }
    }
  }

  function find(query, direction) {
    var q = String(query || '');
    if (!q.trim()) {
      clearFind();
      return;
    }
    if (q !== findQuery || findMarks.length === 0) {
      unwrapFindMarks();
      findQuery = q;
      findIndex = -1;
      var lowerQ = q.toLowerCase();
      var walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT, null);
      var nodes = [];
      var node;
      while ((node = walker.nextNode())) {
        var p = node.parentElement;
        if (!p) continue;
        var tag = p.tagName;
        if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEXTAREA' || tag === 'INPUT') continue;
        if (p.closest && p.closest('[data-massorca-ui]')) continue;
        if (node.nodeValue && node.nodeValue.toLowerCase().indexOf(lowerQ) !== -1) {
          nodes.push(node);
        }
      }
      for (var i = 0; i < nodes.length; i++) {
        var textNode = nodes[i];
        var val = textNode.nodeValue || '';
        var lowerVal = val.toLowerCase();
        var frag = document.createDocumentFragment();
        var pos = 0;
        var at;
        while ((at = lowerVal.indexOf(lowerQ, pos)) !== -1) {
          if (at > pos) frag.appendChild(document.createTextNode(val.slice(pos, at)));
          var mark = document.createElement('mark');
          mark.setAttribute('data-massorca-find', '1');
          mark.style.cssText = 'background:rgba(250,204,21,0.45);color:inherit;border-radius:2px;padding:0 1px;';
          mark.textContent = val.slice(at, at + q.length);
          frag.appendChild(mark);
          findMarks.push(mark);
          pos = at + q.length;
        }
        if (pos < val.length) frag.appendChild(document.createTextNode(val.slice(pos)));
        if (textNode.parentNode) textNode.parentNode.replaceChild(frag, textNode);
      }
      findIndex = findMarks.length > 0 ? 0 : -1;
    } else if (findMarks.length > 0) {
      var step = direction < 0 ? -1 : 1;
      findIndex = (findIndex + step + findMarks.length) % findMarks.length;
    }
    paintActiveMark();
    post({
      type: 'find_result',
      current: findMarks.length > 0 ? findIndex + 1 : 0,
      total: findMarks.length
    });
  }

  function clearFind() {
    unwrapFindMarks();
    findQuery = '';
    findIndex = -1;
    post({ type: 'find_result', current: 0, total: 0 });
  }

  function reloadIgnoringCache() {
    try {
      fetch(window.location.href, { cache: 'reload' })
        .catch(function() {})
        .finally(function() { window.location.reload(); });
    } catch (_) {
      window.location.reload();
    }
  }

  function safeJsonValue(val, depth, seen) {
    if (val === undefined || val === null) return null;
    var t = typeof val;
    if (t === 'boolean' || t === 'string') return val;
    if (t === 'number') return Number.isFinite(val) ? val : String(val);
    if (t === 'bigint') return String(val);
    if (t === 'function' || t === 'symbol') return String(val);
    if (depth > 5) return '[MaxDepth]';
    if (typeof Node !== 'undefined' && val instanceof Node) {
      if (val.nodeType === 1) {
        return {
          tag: (val.tagName || '').toLowerCase(),
          selector: buildSelector(val),
          text: elementSnippet(val)
        };
      }
      return String(val.textContent || '');
    }
    if (seen.indexOf(val) !== -1) return '[Circular]';
    seen.push(val);
    if (Array.isArray(val)) {
      var arr = [];
      for (var i = 0; i < Math.min(val.length, 100); i++) {
        arr.push(safeJsonValue(val[i], depth + 1, seen));
      }
      return arr;
    }
    var obj = {};
    try {
      var keys = Object.keys(val);
      for (var k = 0; k < Math.min(keys.length, 100); k++) {
        obj[keys[k]] = safeJsonValue(val[keys[k]], depth + 1, seen);
      }
    } catch (_) {
      return String(val);
    }
    return obj;
  }

  function runAgentEval(requestId, script) {
    var AsyncFn = Object.getPrototypeOf(async function(){}).constructor;
    var fn;
    try {
      fn = new AsyncFn('return (' + script + '\n);');
    } catch (_) {
      try {
        fn = new AsyncFn(script);
      } catch (syntaxErr) {
        post({
          type: 'host_command_result',
          request_id: requestId,
          ok: false,
          error: String(syntaxErr && (syntaxErr.message || syntaxErr))
        });
        return;
      }
    }
    Promise.resolve()
      .then(function() { return fn(); })
      .then(function(value) {
        post({
          type: 'host_command_result',
          request_id: requestId,
          ok: true,
          result: {
            url: window.location.href || '',
            value: safeJsonValue(value, 0, [])
          }
        });
      })
      .catch(function(err) {
        post({
          type: 'host_command_result',
          request_id: requestId,
          ok: false,
          error: String(err && (err.stack || err.message || err))
        });
      });
  }

  function snapshotElement(el) {
    var r = el.getBoundingClientRect();
    var attrs = {};
    if (el.attributes) {
      for (var i = 0; i < Math.min(el.attributes.length, 24); i++) {
        var a = el.attributes[i];
        if (!a || !a.name) continue;
        var v = String(a.value || '');
        attrs[a.name] = v.length > 256 ? v.slice(0, 253) + '...' : v;
      }
    }
    var rawText = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
    if (rawText.length > 1000) rawText = rawText.slice(0, 997) + '...';
    var rawHtml = String(el.outerHTML || '');
    if (rawHtml.length > 4000) rawHtml = rawHtml.slice(0, 3997) + '...';
    return {
      tag: (el.tagName || 'element').toLowerCase(),
      selector: buildSelector(el),
      id: el.id ? String(el.id) : null,
      classes: elementClasses(el),
      text: rawText,
      outer_html: rawHtml,
      attributes: attrs,
      x: Math.round(r.left),
      y: Math.round(r.top),
      width: Math.round(r.width),
      height: Math.round(r.height)
    };
  }

  function runAgentInspect(requestId, selector) {
    try {
      var list;
      var total = 0;
      if (selector && String(selector).trim()) {
        list = document.querySelectorAll(selector);
        total = list.length;
      } else {
        list = document.querySelectorAll('h1, h2, h3, button, a[href], input, textarea, img, svg, [role="button"], main');
        total = list.length;
      }
      var elements = [];
      for (var i = 0; i < list.length && elements.length < 12; i++) {
        var el = list[i];
        if (el && el.closest && el.closest('[data-massorca-ui]')) continue;
        elements.push(snapshotElement(el));
      }
      post({
        type: 'host_command_result',
        request_id: requestId,
        ok: true,
        result: {
          url: window.location.href || '',
          title: document.title || '',
          selector: selector || null,
          match_count: total,
          elements: elements
        }
      });
    } catch (err) {
      post({
        type: 'host_command_result',
        request_id: requestId,
        ok: false,
        error: String(err && (err.message || err))
      });
    }
  }

  window.__massorcaBrowser = {
    setPickerActive: setPickerActive,
    clearAnnotations: clearAnnotations,
    find: find,
    clearFind: clearFind,
    reloadIgnoringCache: reloadIgnoringCache,
    runAgentEval: runAgentEval,
    runAgentInspect: runAgentInspect,
    deliverPreview: deliverPreview
  };
})();"#;

/// Builds a self-bootstrapping JS snippet that toggles element-inspection mode.
pub(super) fn script_set_picker_active(active: bool) -> String {
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.setPickerActive({active});")
}

/// Builds a self-bootstrapping JS snippet that searches and highlights `query` in the page.
pub(super) fn script_find_in_page(query: &str, direction: i32) -> String {
    let encoded = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_owned());
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.find({encoded}, {direction});")
}

/// Builds a self-bootstrapping JS snippet that clears all in-page find highlights.
pub(super) fn script_clear_find() -> String {
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.clearFind();")
}

/// Builds a self-bootstrapping JS snippet that clears annotation pins and exits picker mode.
pub(super) fn script_clear_annotations() -> String {
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.clearAnnotations();")
}

/// Builds a self-bootstrapping JS snippet that reloads the current page bypassing HTTP cache.
pub(super) fn script_reload_ignoring_cache() -> String {
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.reloadIgnoringCache();")
}

/// Builds a self-bootstrapping JS snippet that evaluates `script` for an agent and reports the
/// serialized JSON result or error back over `window.ipc.postMessage`.
pub(super) fn script_agent_eval(request_id: &str, script: &str) -> String {
    let req = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_owned());
    let src = serde_json::to_string(script).unwrap_or_else(|_| "\"\"".to_owned());
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.runAgentEval({req}, {src});")
}

/// Builds a self-bootstrapping JS snippet that inspects the page or `selector` matches for an agent
/// and reports the snapshot back over `window.ipc.postMessage`.
pub(super) fn script_agent_inspect(request_id: &str, selector: Option<&str>) -> String {
    let req = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_owned());
    let sel = match selector {
        Some(css) => serde_json::to_string(css).unwrap_or_else(|_| "null".to_owned()),
        None => "null".to_owned(),
    };
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.runAgentInspect({req}, {sel});")
}

/// Builds a self-bootstrapping JS snippet that delivers a native host-captured preview PNG back to
/// the floating comment card in the WebView.
pub(super) fn script_deliver_preview(request_id: &str, data_url: Option<&str>) -> String {
    let req = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_owned());
    let url = match data_url {
        Some(data) => serde_json::to_string(data).unwrap_or_else(|_| "null".to_owned()),
        None => "null".to_owned(),
    };
    format!("{BROWSER_BRIDGE_INIT_SCRIPT}\nwindow.__massorcaBrowser.deliverPreview({req}, {url});")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_script_includes_svg_normalization_style_inlining_and_blank_canvas_guards() {
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("function normalizePickedElement(el)"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("el.closest('svg')"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("function resolveSvgReferences("));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("fill-rule"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("clip-rule"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("stop-color"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("stop-opacity"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("stroke-linecap"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("function fitSvgDims("));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("function isCanvasUniformColor("));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("mask-image"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("background-image"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("tag === 'picture'"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("type: 'preview_request'"));
        assert!(BROWSER_BRIDGE_INIT_SCRIPT.contains("deliverPreview: deliverPreview"));
    }

    #[test]
    fn script_deliver_preview_formats_png_and_null_payloads() {
        let with_png = script_deliver_preview("prv-1", Some("data:image/png;base64,AAAA"));
        assert!(with_png.contains(
            "window.__massorcaBrowser.deliverPreview(\"prv-1\", \"data:image/png;base64,AAAA\");"
        ));

        let with_null = script_deliver_preview("prv-2", None);
        assert!(with_null.contains("window.__massorcaBrowser.deliverPreview(\"prv-2\", null);"));
    }
}
