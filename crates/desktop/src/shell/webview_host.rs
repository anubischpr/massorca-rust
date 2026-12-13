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
      '.mo-card-tag { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 11px; color: #a5b4fc; background: rgba(99,102,241,0.16); border: 1px solid rgba(99,102,241,0.35); border-radius: 5px; padding: 2px 6px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 240px; }',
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

  function elementBadgeText(el) {
    var tag = el.tagName ? el.tagName.toLowerCase() : 'element';
    var label = tag;
    if (el.id) label += '#' + el.id;
    var cls = elementClasses(el).slice(0, 2);
    if (cls.length) label += '.' + cls.join('.');
    return label;
  }

  function elementSnippet(el) {
    var raw = (el.innerText || el.textContent || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('alt') || el.getAttribute('title') || '').replace(/\s+/g, ' ').trim();
    if (raw.length > 120) return raw.slice(0, 117) + '...';
    return raw;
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

    hoverBadge.textContent = elementBadgeText(el) + ' · ' + Math.round(r.width) + '×' + Math.round(r.height);
    hoverBadge.style.display = 'block';
    var badgeTop = r.top >= 28 ? r.top - 24 : Math.min(window.innerHeight - 24, r.bottom + 6);
    var badgeLeft = Math.max(6, Math.min(window.innerWidth - 220, r.left));
    hoverBadge.style.top = Math.max(4, badgeTop) + 'px';
    hoverBadge.style.left = badgeLeft + 'px';
  }

  function openCommentCard(el) {
    ensureOverlay();
    selectedEl = el;
    positionHighlight(el, true);
    var r = el.getBoundingClientRect();
    var badge = elementBadgeText(el);

    cardEl.innerHTML = '';
    var head = document.createElement('div');
    head.className = 'mo-card-head';
    var tagSpan = document.createElement('span');
    tagSpan.className = 'mo-card-tag';
    tagSpan.textContent = '<' + badge + '>';
    var closeBtn = document.createElement('button');
    closeBtn.className = 'mo-card-close';
    closeBtn.type = 'button';
    closeBtn.textContent = '×';
    closeBtn.setAttribute('aria-label', 'Cancel');
    head.appendChild(tagSpan);
    head.appendChild(closeBtn);

    var input = document.createElement('textarea');
    input.className = 'mo-input';
    input.rows = 2;
    input.placeholder = 'Add a comment for the agent...';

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
    cardEl.appendChild(input);
    cardEl.appendChild(foot);
    cardEl.style.display = 'block';

    // Anchor card near element bounds, strictly clamped inside the viewport.
    var cardW = 300;
    var cardH = 152;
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

    function submit() {
      var rect = el.getBoundingClientRect();
      var comment = (input.value || '').trim();
      post({
        type: 'element_annotated',
        tag: (el.tagName || 'element').toLowerCase(),
        selector: buildSelector(el),
        element_id: el.id ? String(el.id) : null,
        classes: elementClasses(el),
        text_snippet: elementSnippet(el),
        x: Math.round(rect.left),
        y: Math.round(rect.top),
        width: Math.round(rect.width),
        height: Math.round(rect.height),
        page_url: window.location.href || '',
        page_title: document.title || '',
        comment: comment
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
    var el = document.elementFromPoint(e.clientX, e.clientY);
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
    var el = document.elementFromPoint(e.clientX, e.clientY) || hoveredEl;
    if (!el || el === overlayHost) return;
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

  window.__massorcaBrowser = {
    setPickerActive: setPickerActive,
    clearAnnotations: clearAnnotations,
    find: find,
    clearFind: clearFind,
    reloadIgnoringCache: reloadIgnoringCache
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
