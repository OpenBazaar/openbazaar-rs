/* Progressive enhancement for openbazaar:// "Open in OpenBazaar" buttons. */
(function () {
  function $(sel, root) {
    return (root || document).querySelector(sel);
  }
  function $all(sel, root) {
    return Array.prototype.slice.call((root || document).querySelectorAll(sel));
  }

  function copyText(text, btn) {
    if (!text) return;
    function done() {
      if (!btn) return;
      var prev = btn.textContent;
      btn.textContent = "Copied!";
      setTimeout(function () {
        btn.textContent = prev;
      }, 1400);
    }
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(done).catch(function () {
        fallback();
      });
    } else {
      fallback();
    }
    function fallback() {
      var ta = document.createElement("textarea");
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      try {
        document.execCommand("copy");
        done();
      } catch (e) {}
      document.body.removeChild(ta);
    }
  }

  function initCopyButtons(root) {
    $all("[data-copy-text]", root).forEach(function (btn) {
      if (btn.__obCopyBound) return;
      btn.__obCopyBound = true;
      btn.addEventListener("click", function () {
        copyText(btn.getAttribute("data-copy-text") || "", btn);
      });
    });
  }

  function revealFallback(anchor) {
    var wrap = anchor.closest(".ob-open-app") || anchor.parentElement;
    if (!wrap) return;
    var fallback = wrap.querySelector(".ob-deeplink-fallback");
    if (!fallback) return;
    // Only treat the app as having handled the link if this document actually
    // left the foreground. Unregistered custom schemes often blur focus
    // without hiding the page — ignore focus and watch visibility / pagehide.
    var left = false;
    function markLeft() {
      left = true;
    }
    function onVis() {
      if (document.visibilityState === "hidden") markLeft();
    }
    document.addEventListener("visibilitychange", onVis);
    window.addEventListener("pagehide", markLeft);
    window.setTimeout(function () {
      document.removeEventListener("visibilitychange", onVis);
      window.removeEventListener("pagehide", markLeft);
      if (left) return;
      if (document.visibilityState === "hidden") return;
      fallback.hidden = false;
      initCopyButtons(fallback);
    }, 1200);
  }

  function initDeepLinkFallback() {
    $all("a[data-ob-deeplink]").forEach(function (anchor) {
      if (anchor.__obDeepBound) return;
      anchor.__obDeepBound = true;
      anchor.addEventListener("click", function () {
        revealFallback(anchor);
      });
    });
    initCopyButtons(document);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initDeepLinkFallback);
  } else {
    initDeepLinkFallback();
  }
})();
