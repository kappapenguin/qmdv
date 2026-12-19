(function () {
  "use strict";
  var root = document.documentElement;

  // Broken locally resolved Markdown images fall back to the styled
  // placeholder instead of leaving a broken-image icon in the flow.
  document.addEventListener("error", function (event) {
    var target = event.target;
    if (!target || !target.classList || !target.classList.contains("qmdv-md-img")) {
      return;
    }
    target.removeAttribute("src");
    var wrap = target.closest ? target.closest(".qmdv-image") : null;
    if (wrap) { wrap.classList.remove("is-loaded"); }
  }, true);

  // ------------------------------------------------------------------
  // Copy to clipboard (Markdown code blocks + standalone code pages)
  // ------------------------------------------------------------------

  var QMDV_COPY_ICON = '<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>';
  var QMDV_CHECK_ICON = '<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M20 6 9 17l-5-5"/></svg>';

  function copyFeedback(button) {
    if (!button) { return; }
    button.innerHTML = QMDV_CHECK_ICON;
    button.classList.add("is-copied");
    button.setAttribute("aria-label", "コピー済み");
    button.setAttribute("title", "コピー済み");
    if (button._qmdvCopyTimer) { clearTimeout(button._qmdvCopyTimer); }
    button._qmdvCopyTimer = setTimeout(function () {
      button.innerHTML = QMDV_COPY_ICON;
      button.classList.remove("is-copied");
      button.setAttribute("aria-label", "コピー");
      button.setAttribute("title", "コピー");
    }, 1500);
  }

  function legacyCopy(text) {
    var area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-1000px";
    area.style.opacity = "0";
    document.body.appendChild(area);
    var copied = false;
    try {
      area.select();
      area.setSelectionRange(0, text.length);
      copied = document.execCommand("copy");
    } catch (error) {
      copied = false;
    }
    document.body.removeChild(area);
    return copied;
  }

  window.qmdvCopyText = function (text, button) {
    text = (text === null || text === undefined) ? "" : String(text);
    try {
      if (window.QmdvClipboard && typeof window.QmdvClipboard.copy === "function") {
        window.QmdvClipboard.copy(text);
        copyFeedback(button);
        return true;
      }
    } catch (error) {
      // Fall through to the WebView clipboard APIs below.
    }
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(function () {
          copyFeedback(button);
        }, function () {
          if (legacyCopy(text)) { copyFeedback(button); }
        });
        return true;
      }
    } catch (error) {
      // Fall through to the textarea fallback.
    }
    if (legacyCopy(text)) {
      copyFeedback(button);
      return true;
    }
    return false;
  };

  window.qmdvCopyCode = function (button) {
    var block = button && button.closest ? button.closest(".qmdv-code-block") : null;
    var code = block ? block.querySelector("pre code") : null;
    return window.qmdvCopyText(code ? code.innerText : "", button);
  };

  // Copy the standalone code file page without the `.ln` line numbers.
  window.qmdvCopyFile = function () {
    var lines = document.querySelectorAll(".qmdv-code-file .lc");
    var parts = [];
    for (var i = 0; i < lines.length; i++) {
      parts.push(lines[i].textContent || "");
    }
    var button = document.querySelector(".qmdv-file-header .qmdv-copy");
    return window.qmdvCopyText(parts.join("\n"), button);
  };

  function renderMath() {
    var nodes = document.querySelectorAll(
      ".qmdv-math-inline[data-tex], .qmdv-math-block[data-tex]"
    );
    // Without KaTeX, reveal the raw TeX as a clean monospace fallback
    // instead of leaving the source hidden by the pre-render CSS.
    if (!window.katex) {
      for (var n = 0; n < nodes.length; n++) {
        if (!nodes[n].hasAttribute("data-katex")) {
          nodes[n].setAttribute("data-katex", "error");
        }
      }
      return;
    }
    for (var i = 0; i < nodes.length; i++) {
      var el = nodes[i];
      if (el.getAttribute("data-katex") === "1") { continue; }
      var tex = el.getAttribute("data-tex") || "";
      try {
        katex.render(tex, el, {
          displayMode: el.classList.contains("qmdv-math-block"),
          throwOnError: true,
          strict: false,
          trust: false
        });
        el.setAttribute("data-katex", "1");
      } catch (error) {
        el.textContent = tex;
        el.setAttribute("data-katex", "error");
      }
    }
  }

  var diagrams = Array.prototype.slice.call(document.querySelectorAll(".mermaid"));
  for (var d = 0; d < diagrams.length; d++) {
    if (diagrams[d].getAttribute("data-src") === null) {
      diagrams[d].setAttribute("data-src", diagrams[d].textContent || "");
    }
  }

  var diagramSequence = 0;
  // Generation counter: a theme switch starts a new pass, and any Promise that
  // resolves for an older pass is dropped instead of overwriting newer output.
  var renderGen = 0;
  // Diagrams currently within the observer's root margin, so a theme switch
  // only re-renders what the user can actually see.
  var visibleDiagrams = [];

  function mermaidTheme() {
    return root.getAttribute("data-theme") === "light" ? "default" : "dark";
  }

  function initMermaid(theme) {
    if (!window.mermaid) { return false; }
    try {
      mermaid.initialize({
        startOnLoad: false,
        securityLevel: "strict",
        theme: theme,
        htmlLabels: false,
        fontFamily: "inherit"
      });
      return true;
    } catch (error) {
      return false;
    }
  }

  // Mermaid renders SVGs with `width="100%"` plus an inline max-width that is
  // the diagram's natural pixel width. Turn that into an explicit pixel width
  // so scroll mode can pan wide diagrams (CSS switches wrap mode to 100%).
  function fitMermaidSvg(el) {
    var svg = el.querySelector("svg");
    if (!svg) { return; }
    var natural = 0;
    var styleMax = (svg.style && svg.style.maxWidth) || "";
    if (/px$/i.test(styleMax.trim())) {
      natural = parseFloat(styleMax);
    }
    if (!(natural > 0) && svg.viewBox && svg.viewBox.baseVal) {
      natural = svg.viewBox.baseVal.width;
    }
    if (natural > 0) {
      svg.setAttribute("data-qmdv-width", String(Math.round(natural)));
      svg.style.width = Math.round(natural) + "px";
      svg.style.maxWidth = "none";
      svg.style.height = "auto";
    }
  }

  function renderDiagram(el) {
    if (!window.mermaid) { return; }
    var theme = mermaidTheme();
    if (el.getAttribute("data-qmdv-theme") === theme &&
        el.classList.contains("qmdv-diagram-ready")) {
      return;
    }
    var src = el.getAttribute("data-src") || "";
    if (!src) { return; }
    var gen = renderGen;
    var id = "qmdv-mermaid-" + (diagramSequence++);
    try {
      Promise.resolve(mermaid.render(id, src)).then(function (out) {
        if (gen !== renderGen) { return; }
        el.innerHTML = (typeof out === "string") ? out : ((out && out.svg) || "");
        fitMermaidSvg(el);
        el.classList.add("qmdv-diagram-ready");
        el.classList.remove("qmdv-diagram-error");
        el.setAttribute("data-qmdv-theme", theme);
        bindDiagramLightbox(el);
      }).catch(function () {
        if (gen !== renderGen) { return; }
        el.textContent = src;
        el.classList.add("qmdv-diagram-error");
        el.classList.remove("qmdv-diagram-ready");
        el.setAttribute("data-qmdv-theme", theme);
      });
    } catch (error) {
      el.textContent = src;
      el.classList.add("qmdv-diagram-error");
    }
  }

  function initDiagrams() {
    if (diagrams.length === 0) { return; }
    initMermaid(mermaidTheme());
    for (var n = 0; n < diagrams.length; n++) { bindDiagramLightbox(diagrams[n]); }
    if (!window.IntersectionObserver) {
      for (var i = 0; i < diagrams.length; i++) { renderDiagram(diagrams[i]); }
      return;
    }
    // Only parse diagrams near the viewport; a long document can contain many
    // Mermaid blocks and parsing them all up front stalls the WebView.
    var observer = new IntersectionObserver(function (entries) {
      for (var i = 0; i < entries.length; i++) {
        var el = entries[i].target;
        var at = visibleDiagrams.indexOf(el);
        if (entries[i].isIntersecting) {
          if (at < 0) { visibleDiagrams.push(el); }
          renderDiagram(el);
        } else if (at >= 0) {
          visibleDiagrams.splice(at, 1);
        }
      }
    }, { rootMargin: "300px 0px" });
    for (var j = 0; j < diagrams.length; j++) { observer.observe(diagrams[j]); }
  }

  // ------------------------------------------------------------------
  // Mermaid lightbox: pinch zoom (0.5x-5x) + one-finger pan
  // ------------------------------------------------------------------

  var QMDV_MIN_SCALE = 0.5;
  var QMDV_MAX_SCALE = 5;
  var lightbox = null;
  var lightboxState = { scale: 1, x: 0, y: 0 };
  var lightboxPointers = Object.create(null);
  var lightboxGesture = null;
  var lightboxSuppressBackdrop = false;
  var lightboxBodyOverflow = "";

  // Report the overlay state to the Android host so the system back gesture
  // closes the lightbox before leaving the document. Optional in a browser.
  function notifyLightbox(open) {
    try {
      if (window.QmdvHost && typeof window.QmdvHost.setLightboxOpen === "function") {
        window.QmdvHost.setLightboxOpen(!!open);
      }
    } catch (error) {
      // No host bridge (tests / desktop browser): nothing to notify.
    }
  }

  function lightboxPointersList() {
    var list = [];
    for (var key in lightboxPointers) {
      if (Object.prototype.hasOwnProperty.call(lightboxPointers, key)) {
        list.push(lightboxPointers[key]);
      }
    }
    return list;
  }

  function clampLightboxScale(value) {
    return Math.min(QMDV_MAX_SCALE, Math.max(QMDV_MIN_SCALE, value));
  }

  function applyLightboxTransform() {
    if (!lightbox) { return; }
    var content = lightbox.querySelector(".qmdv-lightbox-content");
    if (!content) { return; }
    var state = lightboxState;
    content.style.transform =
      "translate(-50%, -50%) translate(" + state.x.toFixed(2) + "px, " +
      state.y.toFixed(2) + "px) scale(" + state.scale.toFixed(3) + ")";
    var label = lightbox.querySelector('[data-action="reset"]');
    if (label) { label.textContent = Math.round(state.scale * 100) + "%"; }
  }

  function startLightboxGesture() {
    var points = lightboxPointersList();
    if (points.length >= 2) {
      var dx = points[1].x - points[0].x;
      var dy = points[1].y - points[0].y;
      lightboxGesture = {
        type: "pinch",
        distance: Math.max(1, Math.sqrt(dx * dx + dy * dy)),
        midX: (points[0].x + points[1].x) / 2,
        midY: (points[0].y + points[1].y) / 2,
        scale: lightboxState.scale,
        x: lightboxState.x,
        y: lightboxState.y,
        moved: true
      };
    } else if (points.length === 1) {
      lightboxGesture = {
        type: "pan",
        startX: points[0].x,
        startY: points[0].y,
        x: lightboxState.x,
        y: lightboxState.y,
        moved: false
      };
    } else {
      lightboxGesture = null;
    }
  }

  function moveLightboxGesture() {
    var gesture = lightboxGesture;
    if (!gesture) { return; }
    var points = lightboxPointersList();
    if (gesture.type === "pan") {
      if (points.length !== 1) { return; }
      var dx = points[0].x - gesture.startX;
      var dy = points[0].y - gesture.startY;
      if (Math.abs(dx) > 4 || Math.abs(dy) > 4) { gesture.moved = true; }
      lightboxState.x = gesture.x + dx;
      lightboxState.y = gesture.y + dy;
    } else if (gesture.type === "pinch") {
      if (points.length < 2) { return; }
      var pdx = points[1].x - points[0].x;
      var pdy = points[1].y - points[0].y;
      var distance = Math.max(1, Math.sqrt(pdx * pdx + pdy * pdy));
      var midX = (points[0].x + points[1].x) / 2;
      var midY = (points[0].y + points[1].y) / 2;
      var scale = clampLightboxScale(gesture.scale * (distance / gesture.distance));
      // Keep the content point under the initial midpoint anchored to the
      // current midpoint, so pinch and two-finger drag work together.
      var anchorX = (gesture.midX - window.innerWidth / 2 - gesture.x) / gesture.scale;
      var anchorY = (gesture.midY - window.innerHeight / 2 - gesture.y) / gesture.scale;
      lightboxState.scale = scale;
      lightboxState.x = midX - window.innerWidth / 2 - anchorX * scale;
      lightboxState.y = midY - window.innerHeight / 2 - anchorY * scale;
    } else {
      return;
    }
    applyLightboxTransform();
  }

  function zoomLightbox(factor) {
    var next = clampLightboxScale(lightboxState.scale * factor);
    if (next === lightboxState.scale) { return; }
    var ratio = next / lightboxState.scale;
    lightboxState.scale = next;
    lightboxState.x *= ratio;
    lightboxState.y *= ratio;
    applyLightboxTransform();
  }

  function resetLightbox() {
    lightboxState = { scale: 1, x: 0, y: 0 };
    applyLightboxTransform();
  }

  function onLightboxKeydown(event) {
    if (event.key === "Escape" || event.key === "Esc") {
      event.preventDefault();
      closeLightbox();
    }
  }

  function closeLightbox() {
    if (!lightbox || !lightbox.classList.contains("is-open")) { return; }
    lightbox.classList.remove("is-open");
    var content = lightbox.querySelector(".qmdv-lightbox-content");
    if (content) {
      while (content.firstChild) { content.removeChild(content.firstChild); }
    }
    lightboxPointers = Object.create(null);
    lightboxGesture = null;
    lightboxSuppressBackdrop = false;
    document.body.style.overflow = lightboxBodyOverflow;
    document.removeEventListener("keydown", onLightboxKeydown);
    notifyLightbox(false);
  }

  // Called by the Android back handler. Returns whether a lightbox was open.
  window.qmdvCloseLightbox = function () {
    if (!lightbox || !lightbox.classList.contains("is-open")) { return false; }
    closeLightbox();
    return true;
  };

  function createLightbox() {
    var el = document.createElement("div");
    el.className = "qmdv-lightbox";
    el.setAttribute("role", "dialog");
    el.setAttribute("aria-modal", "true");
    el.setAttribute("aria-label", "図の拡大表示");
    el.innerHTML =
      '<div class="qmdv-lightbox-stage">' +
        '<div class="qmdv-lightbox-content"></div>' +
      "</div>" +
      '<div class="qmdv-lightbox-toolbar" role="toolbar" aria-label="拡大表示の操作">' +
        '<button type="button" class="qmdv-lightbox-btn" data-action="zoom-out" aria-label="縮小">&minus;</button>' +
        '<button type="button" class="qmdv-lightbox-btn qmdv-lightbox-zoom-label" data-action="reset" aria-label="拡大率を100%に戻す">100%</button>' +
        '<button type="button" class="qmdv-lightbox-btn" data-action="zoom-in" aria-label="拡大">+</button>' +
        '<button type="button" class="qmdv-lightbox-btn" data-action="close" aria-label="閉じる">&times;</button>' +
      "</div>";
    document.body.appendChild(el);

    var stage = el.querySelector(".qmdv-lightbox-stage");
    el.addEventListener("click", function (event) {
      var button = (event.target && event.target.closest)
        ? event.target.closest(".qmdv-lightbox-btn")
        : null;
      if (button) {
        event.preventDefault();
        var action = button.getAttribute("data-action");
        if (action === "close") {
          closeLightbox();
        } else if (action === "reset") {
          resetLightbox();
        } else if (action === "zoom-in") {
          zoomLightbox(1.25);
        } else if (action === "zoom-out") {
          zoomLightbox(1 / 1.25);
        }
        return;
      }
      if (event.target === stage || event.target === el) {
        if (lightboxSuppressBackdrop) {
          lightboxSuppressBackdrop = false;
          return;
        }
        closeLightbox();
      }
    });

    stage.addEventListener("pointerdown", function (event) {
      if (event.pointerType === "mouse" && event.button !== 0) { return; }
      if (stage.setPointerCapture) {
        try { stage.setPointerCapture(event.pointerId); } catch (error) { /* ignore */ }
      }
      lightboxPointers[event.pointerId] = { x: event.clientX, y: event.clientY };
      startLightboxGesture();
    });
    stage.addEventListener("pointermove", function (event) {
      if (!lightboxPointers[event.pointerId]) { return; }
      lightboxPointers[event.pointerId] = { x: event.clientX, y: event.clientY };
      moveLightboxGesture();
    });
    function endLightboxPointer(event) {
      if (!lightboxPointers[event.pointerId]) { return; }
      delete lightboxPointers[event.pointerId];
      if (lightboxGesture && lightboxGesture.moved) {
        lightboxSuppressBackdrop = true;
        window.setTimeout(function () { lightboxSuppressBackdrop = false; }, 350);
      }
      startLightboxGesture();
    }
    stage.addEventListener("pointerup", endLightboxPointer);
    stage.addEventListener("pointercancel", endLightboxPointer);

    return el;
  }

  function openLightbox(sourceSvg) {
    if (!sourceSvg ||
        sourceSvg.namespaceURI !== "http://www.w3.org/2000/svg" ||
        sourceSvg.childNodes.length === 0) {
      return;
    }
    if (!lightbox) { lightbox = createLightbox(); }
    var content = lightbox.querySelector(".qmdv-lightbox-content");
    while (content.firstChild) { content.removeChild(content.firstChild); }

    var clone = sourceSvg.cloneNode(true);
    // Mermaid may leave a pixel max-width on the source; size the clone to the
    // viewport instead so 100% is always a comfortable fit.
    clone.removeAttribute("style");
    var width = 0;
    var height = 0;
    try {
      if (clone.viewBox && clone.viewBox.baseVal && clone.viewBox.baseVal.width > 0) {
        width = clone.viewBox.baseVal.width;
        height = clone.viewBox.baseVal.height;
      }
    } catch (error) { /* fall back to the laid-out size */ }
    if (!(width > 0) || !(height > 0)) {
      var rect = sourceSvg.getBoundingClientRect();
      width = rect.width || 320;
      height = rect.height || 240;
    }
    var maxWidth = Math.max(160, window.innerWidth * 0.9);
    var maxHeight = Math.max(160, window.innerHeight * 0.68);
    var fit = Math.min(maxWidth / width, maxHeight / height);
    clone.style.width = Math.round(width * fit) + "px";
    clone.style.height = Math.round(height * fit) + "px";
    clone.style.maxWidth = "none";
    clone.style.maxHeight = "none";
    content.appendChild(clone);

    lightboxState = { scale: 1, x: 0, y: 0 };
    applyLightboxTransform();
    lightboxBodyOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    lightbox.classList.add("is-open");
    notifyLightbox(true);
    document.addEventListener("keydown", onLightboxKeydown);
    var closeButton = lightbox.querySelector('[data-action="close"]');
    if (closeButton && closeButton.focus) { closeButton.focus(); }
  }

  function bindDiagramLightbox(el) {
    if (!el || el.getAttribute("data-qmdv-lightbox") === "1") { return; }
    el.setAttribute("data-qmdv-lightbox", "1");
    el.addEventListener("click", function (event) {
      if (!el.classList.contains("qmdv-diagram-ready")) { return; }
      var svg = el.querySelector("svg");
      if (!svg) { return; }
      event.preventDefault();
      openLightbox(svg);
    });
  }

  window.qmdvApplyTheme = function (mode) {
    var theme = "light";
    if (mode === true || mode === "dark") {
      theme = "dark";
    } else if (mode === "amoled") {
      theme = "amoled";
    }
    if (root.getAttribute("data-theme") === theme) { return; }
    // Mermaid only has a light/dark palette; dark and AMOLED share "dark".
    var previousMermaidTheme = mermaidTheme();
    root.setAttribute("data-theme", theme);
    // The lightbox shows a detached clone; close it rather than leaving a
    // diagram in the old palette on screen.
    closeLightbox();
    if (diagrams.length === 0) { return; }
    // AMOLED と dark は実効 Mermaid テーマが同じなので再描画しない
    //（再描画するとスクロール位置の図が一瞬消える）。
    if (mermaidTheme() === previousMermaidTheme) { return; }
    // Drop in-flight renders and re-render the diagrams near the viewport.
    // Off-screen diagrams keep their old output and refresh when they scroll
    // back into range (the observer sees the stale theme attribute).
    renderGen++;
    initMermaid(mermaidTheme());
    for (var i = 0; i < visibleDiagrams.length; i++) {
      var el = visibleDiagrams[i];
      el.classList.remove("qmdv-diagram-ready");
      el.classList.remove("qmdv-diagram-error");
      el.removeAttribute("data-qmdv-theme");
      renderDiagram(el);
    }
  };

  window.qmdvSetWordWrap = function (enabled) {
    root.setAttribute("data-wrap", enabled ? "1" : "0");
  };

  window.qmdvSetHardBreaks = function (enabled) {
    var on = enabled === true || enabled === 1 || enabled === "1" || enabled === "true";
    root.setAttribute("data-breaks", on ? "1" : "0");
  };

  window.qmdvSetPageWidth = function (mode) {
    var m = String(mode == null ? "" : mode).toLowerCase();
    if (m !== "auto" && m !== "readable" && m !== "fixed") { m = "auto"; }
    root.setAttribute("data-page-width", m);
  };

  // Topmost heading at the viewport edge, for the outline drawer. A scroll
  // scan is cheaper than keeping an IntersectionObserver in sync.
  window.qmdvCurrentHeading = function () {
    var headings = document.querySelectorAll(
      "h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]"
    );
    var current = "";
    var firstVisible = "";
    for (var i = 0; i < headings.length; i++) {
      var rect = headings[i].getBoundingClientRect();
      // 閉じた <details> 内の見出しは幅・高さ 0 で top も 0 を返すため飛ばす。
      if (rect.width === 0 && rect.height === 0) { continue; }
      if (!firstVisible) { firstVisible = headings[i].id; }
      if (rect.top <= 24) {
        current = headings[i].id;
      } else {
        break;
      }
    }
    if (!current) { current = firstVisible; }
    return current;
  };

  // A small badge pinned to the top of the reading area showing the chapter
  // the reader is currently in. Android can hide it with
  // `qmdvSetChapterBadge(false)`.
  var chapterBadge = null;
  var chapterBadgeText = null;
  var chapterHeadings = null;
  var chapterFrame = 0;

  function chapterNodes() {
    if (!chapterHeadings) {
      chapterHeadings = Array.prototype.slice.call(
        document.querySelectorAll("h1, h2, h3, h4, h5, h6")
      );
    }
    return chapterHeadings;
  }

  function updateChapterBadge() {
    chapterFrame = 0;
    if (root.getAttribute("data-chapter") === "0") { return; }
    var headings = chapterNodes();
    if (!headings.length) { return; }
    if (!chapterBadge) {
      chapterBadge = document.createElement("div");
      chapterBadge.className = "qmdv-chapter";
      chapterBadge.setAttribute("aria-hidden", "true");
      chapterBadgeText = document.createElement("span");
      chapterBadgeText.className = "qmdv-chapter-text";
      chapterBadge.appendChild(chapterBadgeText);
      document.body.appendChild(chapterBadge);
    }
    // Last heading whose top has scrolled past the badge.
    var current = null;
    for (var i = 0; i < headings.length; i++) {
      var rect = headings[i].getBoundingClientRect();
      // 閉じた <details> 内は幅・高さ 0 / top 0 になるので現在章にしない。
      if (rect.width === 0 && rect.height === 0) { continue; }
      if (rect.top <= 4) {
        current = headings[i];
      } else {
        break;
      }
    }
    var scrolled = (window.pageYOffset || 0) > 48;
    var text = current ? (current.textContent || "").trim() : "";
    if (!scrolled || !text) {
      chapterBadge.classList.remove("is-visible");
      return;
    }
    chapterBadgeText.textContent = text;
    chapterBadge.classList.add("is-visible");
  }

  function scheduleChapterBadge() {
    if (chapterFrame) { return; }
    chapterFrame = window.requestAnimationFrame
      ? window.requestAnimationFrame(updateChapterBadge)
      : window.setTimeout(updateChapterBadge, 50);
  }

  window.addEventListener("scroll", scheduleChapterBadge, { passive: true });
  window.addEventListener("resize", scheduleChapterBadge, { passive: true });
  window.addEventListener("load", scheduleChapterBadge);
  scheduleChapterBadge();

  window.qmdvSetChapterBadge = function (enabled) {
    root.setAttribute("data-chapter", enabled ? "1" : "0");
    if (!enabled) {
      if (chapterBadge) {
        chapterBadge.classList.remove("is-visible");
      }
      return;
    }
    // OFF で読み込まれたページはバッジ DOM がまだ存在しない。ON にした時点で
    // updateChapterBadge に生成・表示させる（以前は何も起きなかった）。
    scheduleChapterBadge();
  };

  window.qmdvScrollToAnchor = function (slug) {
    var el = document.getElementById(slug);
    if (!el) { return false; }
    el.scrollIntoView({ block: "start" });
    return true;
  };

  // ------------------------------------------------------------------
  // Editable task-list checkboxes (SAF write-back via QmdvAndroid)
  // ------------------------------------------------------------------

  document.addEventListener("change", function (event) {
    var target = event.target;
    if (!target || !target.classList || !target.classList.contains("qmdv-task-cb")) {
      return;
    }
    var rawOffset = target.getAttribute("data-task-offset");
    var offset = parseInt(rawOffset, 10);
    if (isNaN(offset) || offset < 0) {
      target.checked = !target.checked;
      return;
    }
    try {
      if (window.QmdvAndroid && typeof window.QmdvAndroid.toggleTask === "function") {
        window.QmdvAndroid.toggleTask(offset, !!target.checked);
      } else {
        target.checked = !target.checked;
      }
    } catch (error) {
      target.checked = !target.checked;
    }
  });

  window.qmdvRevertTask = function (offset, checked) {
    var selector = '.qmdv-task-cb[data-task-offset="' + String(offset) + '"]';
    var cb = document.querySelector(selector);
    if (cb) { cb.checked = !!checked; }
  };

  // ------------------------------------------------------------------
  // Raw Markdown source copy (preserves original Markdown syntax)
  // ------------------------------------------------------------------

  function utf8ByteLen(str) {
    var bytes = 0;
    for (var i = 0; i < str.length; i++) {
      var code = str.charCodeAt(i);
      if (code < 0x80) {
        bytes += 1;
      } else if (code < 0x800) {
        bytes += 2;
      } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < str.length) {
        var next = str.charCodeAt(i + 1);
        if (next >= 0xdc00 && next <= 0xdfff) {
          bytes += 4;
          i++;
        } else {
          bytes += 3;
        }
      } else {
        bytes += 3;
      }
    }
    return bytes;
  }

  function parseSrcAttr(el, name) {
    if (!el || !el.getAttribute) { return null; }
    var raw = el.getAttribute(name);
    if (raw === null || raw === "") { return null; }
    var num = parseInt(raw, 10);
    return (isNaN(num) || num < 0) ? null : num;
  }

  function nearestSrcElement(node) {
    var cur = (node && node.nodeType === 1) ? node : (node ? node.parentElement : null);
    while (cur && cur !== document.body) {
      if (parseSrcAttr(cur, "data-src-start") !== null &&
          parseSrcAttr(cur, "data-src-end") !== null) {
        return cur;
      }
      cur = cur.parentElement;
    }
    return null;
  }

  function nearestBlockSrcElement(el) {
    var cur = el;
    while (cur && cur !== document.body) {
      var tag = (cur.tagName || "").toUpperCase();
      if (tag === "P" || tag === "H1" || tag === "H2" || tag === "H3" ||
          tag === "H4" || tag === "H5" || tag === "H6" || tag === "LI" ||
          tag === "BLOCKQUOTE" || tag === "PRE" || tag === "DETAILS" ||
          (cur.classList && (cur.classList.contains("qmdv-table-wrap") ||
            cur.classList.contains("qmdv-code-block") ||
            cur.classList.contains("markdown-alert")))) {
        if (parseSrcAttr(cur, "data-src-start") !== null &&
            parseSrcAttr(cur, "data-src-end") !== null) {
          return cur;
        }
      }
      cur = cur.parentElement;
    }
    return null;
  }

  function isAtBoundaryOf(range, el, isStart) {
    try {
      var probe = document.createRange();
      probe.selectNodeContents(el);
      if (isStart) {
        return range.compareBoundaryPoints(Range.START_TO_START, probe) <= 0;
      }
      return range.compareBoundaryPoints(Range.END_TO_END, probe) >= 0;
    } catch (error) {
      return false;
    }
  }

  function isInCodeOrTable(node) {
    var cur = (node && node.nodeType === 1) ? node : (node ? node.parentElement : null);
    while (cur && cur !== document.body) {
      var tag = (cur.tagName || "").toUpperCase();
      if (tag === "PRE" || tag === "CODE" || tag === "TABLE" || tag === "TD" ||
          tag === "TH" || tag === "THEAD" || tag === "TBODY" || tag === "TFOOT" ||
          tag === "TR") {
        return true;
      }
      if (cur.classList && (cur.classList.contains("qmdv-code") ||
          cur.classList.contains("qmdv-code-block") ||
          cur.classList.contains("qmdv-table-wrap"))) {
        return true;
      }
      cur = cur.parentElement;
    }
    return false;
  }

  function canInterpolateTextInElement(textNode, el) {
    if (!textNode || !el) { return false; }
    if (textNode.parentElement !== el) { return false; }
    if (!el.childNodes || el.childNodes.length !== 1) { return false; }
    if (isInCodeOrTable(textNode)) { return false; }
    return true;
  }

  function resolveSourceByte(range, node, offset, isStart) {
    if (!node) { return null; }
    var el = null;
    if (node.nodeType === 3) {
      el = nearestSrcElement(node);
      if (!el) { return null; }
      var outerStart = parseSrcAttr(el, "data-src-start");
      var outerEnd = parseSrcAttr(el, "data-src-end");
      var text = node.nodeValue || "";
      var atEdge = isStart ? (offset === 0) : (offset >= text.length);
      if (atEdge && isAtBoundaryOf(range, el, isStart)) {
        var val = isStart ? outerStart : outerEnd;
        var cur = el;
        while (cur && cur !== document.body) {
          var parent = cur.parentElement ? nearestSrcElement(cur.parentElement) : null;
          if (!parent) { break; }
          var fullyCovered = isAtBoundaryOf(range, parent, true) &&
            isAtBoundaryOf(range, parent, false);
          if (fullyCovered) {
            var nextVal = parseSrcAttr(parent, isStart ? "data-src-start" : "data-src-end");
            if (nextVal !== null) {
              val = nextVal;
            }
            cur = parent;
            continue;
          }
          break;
        }
        return val;
      }
      if (!canInterpolateTextInElement(node, el)) {
        return null;
      }
      var innerStart = parseSrcAttr(el, "data-src-inner-start");
      var innerEnd = parseSrcAttr(el, "data-src-inner-end");
      var baseStart = (innerStart !== null) ? innerStart : outerStart;
      var baseEnd = (innerEnd !== null) ? innerEnd : outerEnd;
      if (baseStart === null || baseEnd === null || baseEnd < baseStart) {
        return null;
      }
      var totalBytes = utf8ByteLen(text);
      if (totalBytes <= 0) {
        return isStart ? baseStart : baseEnd;
      }
      var spanLen = baseEnd - baseStart;
      if (spanLen !== totalBytes) {
        return null;
      }
      var prefixBytes = utf8ByteLen(text.slice(0, offset));
      return baseStart + prefixBytes;
    }
    if (node.nodeType === 1) {
      var candidate = null;
      if (isStart) {
        candidate = (offset < node.childNodes.length) ? node.childNodes[offset] : node;
      } else {
        candidate = (offset > 0) ? node.childNodes[offset - 1] : node;
      }
      el = nearestSrcElement(candidate) || nearestSrcElement(node);
      if (!el || !isAtBoundaryOf(range, el, isStart)) { return null; }
      return parseSrcAttr(el, isStart ? "data-src-start" : "data-src-end");
    }
    return null;
  }

  document.addEventListener("copy", function (event) {
    if (document.body.classList.contains("qmdv-code-page")) { return; }
    if (!window.QmdvAndroid || typeof window.QmdvAndroid.extractSourceSlice !== "function") {
      return;
    }
    var sel = window.getSelection ? window.getSelection() : null;
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) { return; }
    var range = sel.getRangeAt(0);
    if (!range || range.collapsed) { return; }
    var startByte = resolveSourceByte(range, range.startContainer, range.startOffset, true);
    var endByte = resolveSourceByte(range, range.endContainer, range.endOffset, false);
    if (startByte === null || endByte === null || endByte <= startByte) { return; }
    var startEl = nearestBlockSrcElement(nearestSrcElement(range.startContainer));
    var endEl = nearestBlockSrcElement(nearestSrcElement(range.endContainer));
    if (startEl && endEl && startEl !== endEl) {
      var bStart = parseSrcAttr(startEl, "data-src-start");
      var bEnd = parseSrcAttr(endEl, "data-src-end");
      if (isAtBoundaryOf(range, startEl, true) && bStart !== null) { startByte = bStart; }
      if (isAtBoundaryOf(range, endEl, false) && bEnd !== null) { endByte = bEnd; }
    } else if (startEl && isAtBoundaryOf(range, startEl, true) && isAtBoundaryOf(range, startEl, false)) {
      var wholeStart = parseSrcAttr(startEl, "data-src-start");
      var wholeEnd = parseSrcAttr(startEl, "data-src-end");
      if (wholeStart !== null && wholeEnd !== null) {
        startByte = wholeStart;
        endByte = wholeEnd;
      }
    }
    var raw = null;
    try {
      raw = window.QmdvAndroid.extractSourceSlice(startByte, endByte);
    } catch (error) {
      raw = null;
    }
    if (raw !== null && raw !== undefined && event.clipboardData) {
      event.clipboardData.setData("text/plain", String(raw));
      event.preventDefault();
    }
  });

  // ------------------------------------------------------------------
  // In-page search (case-sensitive / whole-word / regex)
  // ------------------------------------------------------------------

  var QMDV_MAX_FIND_HITS = 5000;
  var QMDV_MAX_REGEX_LENGTH = 256;
  var findHits = [];
  var findActiveIndex = -1;
  var wordCharRe = null;
  try {
    wordCharRe = new RegExp("[\\p{L}\\p{N}_]", "u");
  } catch (error) {
    wordCharRe = /[A-Za-z0-9_\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af]/;
  }

  function isWordChar(ch) {
    return !!ch && wordCharRe.test(ch);
  }

  function charBefore(text, pos) {
    if (pos <= 0) { return ""; }
    var code = text.charCodeAt(pos - 1);
    if (code >= 0xdc00 && code <= 0xdfff && pos >= 2) {
      var high = text.charCodeAt(pos - 2);
      if (high >= 0xd800 && high <= 0xdbff) {
        return text.slice(pos - 2, pos);
      }
    }
    return text.charAt(pos - 1);
  }

  function charAfter(text, pos) {
    if (pos >= text.length) { return ""; }
    var code = text.charCodeAt(pos);
    if (code >= 0xd800 && code <= 0xdbff && pos + 1 < text.length) {
      var low = text.charCodeAt(pos + 1);
      if (low >= 0xdc00 && low <= 0xdfff) {
        return text.slice(pos, pos + 2);
      }
    }
    return text.charAt(pos);
  }

  function isWholeWordMatch(text, start, end) {
    var before = charBefore(text, start);
    var after = charAfter(text, end);
    return !isWordChar(before) && !isWordChar(after);
  }

  function isIgnoredSearchNode(node) {
    var cur = node.parentElement;
    while (cur && cur !== document.body) {
      var tag = (cur.tagName || "").toUpperCase();
      if (tag === "SCRIPT" || tag === "STYLE" || tag === "SVG" || tag === "NOSCRIPT") {
        return true;
      }
      if (cur.classList && (cur.classList.contains("ln") ||
          cur.classList.contains("qmdv-chapter") ||
          cur.classList.contains("qmdv-lightbox") ||
          cur.classList.contains("qmdv-copy") ||
          cur.classList.contains("qmdv-code-header") ||
          cur.classList.contains("qmdv-file-header"))) {
        return true;
      }
      cur = cur.parentElement;
    }
    return false;
  }

  function searchBlockOwner(node) {
    var cur = node.parentElement;
    while (cur && cur !== document.body) {
      var tag = (cur.tagName || "").toUpperCase();
      if (cur.classList && cur.classList.contains("lc")) {
        return cur;
      }
      if (tag === "P" || tag === "H1" || tag === "H2" || tag === "H3" ||
          tag === "H4" || tag === "H5" || tag === "H6" || tag === "LI" ||
          tag === "BLOCKQUOTE" || tag === "PRE" || tag === "TD" ||
          tag === "TH" || tag === "SUMMARY") {
        return cur;
      }
      cur = cur.parentElement;
    }
    return document.querySelector("main") || document.body;
  }

  function clearFindHits() {
    var marks = document.querySelectorAll("mark.qmdv-find-hit");
    var parents = [];
    for (var i = 0; i < marks.length; i++) {
      var mark = marks[i];
      var parent = mark.parentNode;
      if (!parent) { continue; }
      while (mark.firstChild) {
        parent.insertBefore(mark.firstChild, mark);
      }
      parent.removeChild(mark);
      if (parents.indexOf(parent) < 0) {
        parents.push(parent);
      }
    }
    for (var j = 0; j < parents.length; j++) {
      try { parents[j].normalize(); } catch (error) { /* ignore */ }
    }
    findHits = [];
    findActiveIndex = -1;
  }

  function activateFindHit(index) {
    if (findHits.length === 0) {
      findActiveIndex = -1;
      return;
    }
    if (findActiveIndex >= 0 && findActiveIndex < findHits.length) {
      var prevGroup = findHits[findActiveIndex];
      for (var p = 0; p < prevGroup.length; p++) {
        prevGroup[p].classList.remove("is-active");
      }
    }
    findActiveIndex = ((index % findHits.length) + findHits.length) % findHits.length;
    var activeGroup = findHits[findActiveIndex];
    for (var a = 0; a < activeGroup.length; a++) {
      activeGroup[a].classList.add("is-active");
    }
    if (activeGroup.length > 0 && activeGroup[0].scrollIntoView) {
      activeGroup[0].scrollIntoView({ block: "center" });
    }
  }

  function wrapMatchSegments(segments, matchStart, matchEnd, hitIndex) {
    var marks = [];
    for (var i = segments.length - 1; i >= 0; i--) {
      var seg = segments[i];
      if (seg.end <= matchStart || seg.start >= matchEnd) { continue; }
      var localStart = Math.max(0, matchStart - seg.start);
      var localEnd = Math.min(seg.node.nodeValue.length, matchEnd - seg.start);
      if (localEnd <= localStart) { continue; }
      var target = seg.node;
      if (localEnd < target.nodeValue.length) {
        target.splitText(localEnd);
      }
      if (localStart > 0) {
        target = target.splitText(localStart);
      }
      var mark = document.createElement("mark");
      mark.className = "qmdv-find-hit";
      mark.setAttribute("data-hit-idx", String(hitIndex));
      target.parentNode.insertBefore(mark, target);
      mark.appendChild(target);
      marks.unshift(mark);
    }
    return marks;
  }

  function escapeRegExp(str) {
    return str.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  }

  function readQuantifier(pattern, pos) {
    var ch = pattern.charAt(pos);
    if (ch === "*" || ch === "+") {
      return { end: pos + 1, repeating: true };
    }
    if (ch === "?") {
      return { end: pos + 1, repeating: false };
    }
    if (ch !== "{") { return null; }
    var i = pos + 1;
    var minStart = i;
    while (i < pattern.length) {
      var c = pattern.charCodeAt(i);
      if (c < 48 || c > 57) { break; }
      i++;
    }
    if (i === minStart) { return null; }
    var minVal = parseInt(pattern.slice(minStart, i), 10);
    var hasComma = false;
    var maxVal = minVal;
    if (i < pattern.length && pattern.charAt(i) === ",") {
      hasComma = true;
      i++;
      var maxStart = i;
      while (i < pattern.length) {
        var mc = pattern.charCodeAt(i);
        if (mc < 48 || mc > 57) { break; }
        i++;
      }
      if (i > maxStart) {
        maxVal = parseInt(pattern.slice(maxStart, i), 10);
      } else {
        maxVal = Infinity;
      }
    }
    if (i >= pattern.length || pattern.charAt(i) !== "}") { return null; }
    return { end: i + 1, repeating: hasComma ? maxVal >= 2 : minVal >= 2 };
  }

  function hasNestedQuantifier(pattern) {
    var stack = [];
    var inCharClass = false;
    var i = 0;
    while (i < pattern.length) {
      var ch = pattern.charAt(i);
      if (ch === "\\") {
        i += 2;
        continue;
      }
      if (inCharClass) {
        if (ch === "]") { inCharClass = false; }
        i++;
        continue;
      }
      if (ch === "[") {
        inCharClass = true;
        i++;
        if (i < pattern.length && pattern.charAt(i) === "^") { i++; }
        if (i < pattern.length && pattern.charAt(i) === "]") { i++; }
        continue;
      }
      if (ch === "(") {
        stack.push({ hasQuantifier: false });
        i++;
        continue;
      }
      if (ch === ")") {
        if (stack.length > 0) {
          var frame = stack.pop();
          var q = readQuantifier(pattern, i + 1);
          if (q && q.repeating && frame.hasQuantifier) {
            return true;
          }
          if (stack.length > 0 && (frame.hasQuantifier || (q && q.repeating))) {
            stack[stack.length - 1].hasQuantifier = true;
          }
          if (q) {
            i = q.end;
            if (i < pattern.length && pattern.charAt(i) === "?") { i++; }
            continue;
          }
        }
        i++;
        continue;
      }
      var tokenQ = readQuantifier(pattern, i);
      if (tokenQ) {
        if (tokenQ.repeating && stack.length > 0) {
          stack[stack.length - 1].hasQuantifier = true;
        }
        i = tokenQ.end;
        if (i < pattern.length && pattern.charAt(i) === "?") { i++; }
        continue;
      }
      i++;
    }
    return false;
  }

  function findMatchesInText(text, query, matcher, wholeWord) {
    var hits = [];
    if (matcher) {
      matcher.lastIndex = 0;
      var match;
      while ((match = matcher.exec(text)) !== null) {
        var mStart = match.index;
        var mLen = match[0].length;
        if (mLen === 0) {
          if (matcher.lastIndex >= text.length) { break; }
          var step = charAfter(text, matcher.lastIndex).length || 1;
          matcher.lastIndex += step;
          continue;
        }
        var mEnd = mStart + mLen;
        if (!wholeWord || isWholeWordMatch(text, mStart, mEnd)) {
          hits.push([mStart, mEnd]);
          if (hits.length >= QMDV_MAX_FIND_HITS) { break; }
        }
      }
      return hits;
    }
    if (!query) { return hits; }
    var cursor = 0;
    while (cursor <= text.length - query.length) {
      var found = text.indexOf(query, cursor);
      if (found < 0) { break; }
      var end = found + query.length;
      if (!wholeWord || isWholeWordMatch(text, found, end)) {
        hits.push([found, end]);
        if (hits.length >= QMDV_MAX_FIND_HITS) { break; }
      }
      cursor = end;
    }
    return hits;
  }

  window.qmdvFindClear = function () {
    clearFindHits();
    return { count: 0, active: -1, error: null };
  };

  window.qmdvFind = function (query, options) {
    clearFindHits();
    query = (query === null || query === undefined) ? "" : String(query);
    if (!query) {
      return { count: 0, active: -1, error: null };
    }
    var opts = options || {};
    var caseSensitive = !!opts.caseSensitive;
    var wholeWord = !!opts.wholeWord;
    var useRegex = !!opts.regex;
    var matcher = null;
    if (useRegex) {
      if (query.length > QMDV_MAX_REGEX_LENGTH) {
        return {
          count: 0,
          active: -1,
          error: "正規表現が長すぎます（最大 " + QMDV_MAX_REGEX_LENGTH + " 文字）"
        };
      }
      if (hasNestedQuantifier(query)) {
        return {
          count: 0,
          active: -1,
          error: "ネストされた量指定子を含む正規表現は使用できません"
        };
      }
      try {
        matcher = new RegExp(query, caseSensitive ? "g" : "gi");
      } catch (error) {
        return { count: 0, active: -1, error: String((error && error.message) || error) };
      }
    } else if (!caseSensitive) {
      try {
        matcher = new RegExp(escapeRegExp(query), "gi");
      } catch (error) {
        return { count: 0, active: -1, error: String((error && error.message) || error) };
      }
    }
    var container = document.querySelector("main") || document.body;
    if (!container || !document.createTreeWalker) {
      return { count: 0, active: -1, error: null };
    }
    var groups = [];
    var groupByBlock = null;
    var currentBlock = null;
    var currentGroup = null;
    var walker = document.createTreeWalker(container, NodeFilter.SHOW_TEXT, null);
    var node;
    while ((node = walker.nextNode())) {
      if (!node.nodeValue || isIgnoredSearchNode(node)) { continue; }
      var owner = searchBlockOwner(node);
      if (owner !== currentBlock) {
        currentBlock = owner;
        currentGroup = { text: "", segments: [] };
        groups.push(currentGroup);
      }
      var start = currentGroup.text.length;
      currentGroup.text += node.nodeValue;
      currentGroup.segments.push({ node: node, start: start, end: currentGroup.text.length });
    }
    groupByBlock = groups;
    for (var g = 0; g < groupByBlock.length; g++) {
      if (findHits.length >= QMDV_MAX_FIND_HITS) { break; }
      var group = groupByBlock[g];
      var matches = findMatchesInText(group.text, query, matcher, wholeWord);
      if (matches.length === 0) { continue; }
      var remaining = QMDV_MAX_FIND_HITS - findHits.length;
      if (matches.length > remaining) {
        matches = matches.slice(0, remaining);
      }
      // Allocate hit indices in forward order, then wrap DOM nodes in reverse
      // order so earlier segment offsets stay valid inside the same group.
      var baseIdx = findHits.length;
      for (var h = 0; h < matches.length; h++) {
        findHits.push([]);
      }
      for (var m = matches.length - 1; m >= 0; m--) {
        findHits[baseIdx + m] = wrapMatchSegments(
          group.segments,
          matches[m][0],
          matches[m][1],
          baseIdx + m
        );
      }
    }
    if (findHits.length > 0) {
      activateFindHit(0);
    }
    return { count: findHits.length, active: findActiveIndex, error: null };
  };

  window.qmdvFindNext = function () {
    if (findHits.length === 0) {
      return { count: 0, active: -1, error: null };
    }
    activateFindHit(findActiveIndex + 1);
    return { count: findHits.length, active: findActiveIndex, error: null };
  };

  window.qmdvFindPrev = function () {
    if (findHits.length === 0) {
      return { count: 0, active: -1, error: null };
    }
    activateFindHit(findActiveIndex - 1);
    return { count: findHits.length, active: findActiveIndex, error: null };
  };

  function initPage() {
    renderMath();
    initDiagrams();
  }

  // The bundled KaTeX/Mermaid scripts are deferred, so they are only ready by
  // DOMContentLoaded; the inline script itself runs while the body is parsed.
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initPage);
  } else {
    initPage();
  }
})();
