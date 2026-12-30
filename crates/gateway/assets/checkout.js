/* Guest checkout — totals, rail/option UX, copy, wallet poll, submit feedback. */
(function () {
  function $(sel, root) {
    return (root || document).querySelector(sel);
  }
  function $all(sel, root) {
    return Array.prototype.slice.call((root || document).querySelectorAll(sel));
  }

  function formatSats(sats) {
    sats = Number(sats) || 0;
    if (sats >= 100000000) {
      return (sats / 100000000).toFixed(8).replace(/\.?0+$/, "") + " BTC";
    }
    return sats.toLocaleString() + " sats";
  }

  function formatFiat(amount, currency, scale) {
    scale = scale || 100;
    if (scale === 1) return amount + " " + currency;
    var major = Math.floor(amount / scale);
    var minor = amount % scale;
    var body = major + "." + String(minor).padStart(2, "0") + " " + currency;
    if (String(currency).toUpperCase() === "USD") {
      return "$" + major + "." + String(minor).padStart(2, "0") + " USD";
    }
    return body;
  }

  function selectedRadio(name, root) {
    var el = root.querySelector('input[name="' + name + '"]:checked');
    return el ? el.value : "";
  }

  function initListingCheckout() {
    var root = $("#ob-checkout");
    if (!root) return;
    var dataEl = $("#ob-commerce-data");
    if (!dataEl) return;
    var data;
    try {
      data = JSON.parse(dataEl.textContent || "{}");
    } catch (e) {
      return;
    }

    var qty = $("#ob-qty");
    var variantSelect = $("#ob-variant");
    var itemsEl = $("#ob-sum-items");
    var shipEl = $("#ob-sum-shipping");
    var totalEl = $("#ob-sum-total");
    var fiatEl = $("#ob-sum-fiat");
    var submit = root.querySelector('button[type="submit"]');
    var busy = false;

    function selectedVariant() {
      if (!data.variants || !data.variants.length) return null;
      var id = variantSelect ? variantSelect.value : selectedRadio("variant", root);
      for (var i = 0; i < data.variants.length; i++) {
        if (data.variants[i].id === id) return data.variants[i];
      }
      return data.variants[0];
    }

    function selectedService() {
      if (!data.services || !data.services.length) return null;
      var value = selectedRadio("service", root);
      if (!value && $("#ob-service") && $("#ob-service").tagName === "SELECT") {
        value = $("#ob-service").value;
      }
      if (value === "pickup") return { price: 0, extraItem: 0, name: "Local pickup" };
      var idx = parseInt(value, 10);
      return data.services[idx] || data.services[0];
    }

    function recalc() {
      var q = Math.max(1, Math.min(99, parseInt((qty && qty.value) || "1", 10) || 1));
      if (qty) qty.value = String(q);
      var unit = data.priceSats || 0;
      var v = selectedVariant();
      if (v && v.priceSats) unit = v.priceSats;
      var items = unit * q;
      var shipping = 0;
      var svc = selectedService();
      if (svc) {
        shipping = Number(svc.price || 0) + Number(svc.extraItem || 0) * Math.max(0, q - 1);
      } else if (data.shippingSats) {
        shipping = Number(data.shippingSats);
        if (data.freeOverSats && items >= data.freeOverSats) shipping = 0;
      }
      if (data.freeOver && items >= data.freeOver && svc) shipping = 0;
      if (itemsEl) itemsEl.textContent = formatSats(items);
      if (shipEl) shipEl.textContent = formatSats(shipping);
      if (totalEl) totalEl.textContent = formatSats(items + shipping);
      if (fiatEl && data.fiat && data.fiat.amount) {
        var scale = data.fiat.scale || 100;
        var unitFiat =
          v && v.priceSats && data.priceSats
            ? Math.round((data.fiat.amount * v.priceSats) / data.priceSats)
            : data.fiat.amount;
        fiatEl.textContent =
          "≈ " +
          formatFiat(unitFiat * q, data.fiat.currency, scale) +
          " + shipping (exact crypto amount set at checkout)";
      }
    }

    ["change", "input"].forEach(function (ev) {
      if (qty) qty.addEventListener(ev, recalc);
      if (variantSelect) variantSelect.addEventListener(ev, recalc);
      root.addEventListener(ev, function (e) {
        var t = e.target;
        if (!t || !t.name) return;
        if (t.name === "variant" || t.name === "service" || t.name === "rail") recalc();
      });
    });
    recalc();

    root.addEventListener("submit", function (ev) {
      if (busy) {
        ev.preventDefault();
        return;
      }
      if (!root.checkValidity()) return;
      busy = true;
      if (!submit) return;
      submit.setAttribute("aria-busy", "true");
      submit.classList.add("is-busy");
      submit.innerHTML =
        '<span class="ob-spinner" aria-hidden="true"></span>' +
        '<span class="ob-busy-label">Placing order over Tor…</span>';
      setTimeout(function () {
        if (submit) submit.disabled = true;
      }, 0);
      setTimeout(function () {
        if (!submit || !submit.classList.contains("is-busy")) return;
        var label = submit.querySelector(".ob-busy-label");
        if (label) label.textContent = "Generating payment address…";
      }, 3500);
    });
  }

  function copyText(text, btn) {
    if (!text) return;
    function done() {
      if (!btn) return;
      var prev = btn.getAttribute("data-label") || btn.textContent;
      btn.setAttribute("data-label", prev);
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

  function initCopyButtons() {
    $all("[data-copy], [data-copy-text]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var direct = btn.getAttribute("data-copy-text");
        if (direct != null) {
          copyText(direct, btn);
          return;
        }
        var sel = btn.getAttribute("data-copy");
        var el = sel ? $(sel) : null;
        copyText(el ? el.textContent.trim() : "", btn);
      });
    });
  }

  function initStatusPoll() {
    var root = $("#ob-pay-status");
    if (!root) return;
    var token = root.getAttribute("data-token");
    if (!token) return;
    var label = $("#ob-status-label");
    var track = $("#ob-tracking");
    var inflight = false;

    function apply(data) {
      if (!data || data.error) return;
      if (label && data.statusLabel) label.textContent = data.statusLabel;
      root.setAttribute("data-state", data.status || "");
      var fiatLabel = $("#ob-fiat-state-label");
      if (fiatLabel && data.fiatCheckout && data.fiatCheckout.stateLabel) {
        fiatLabel.textContent = data.fiatCheckout.stateLabel;
      }
      if (track && data.fulfillment) {
        var carrier = data.fulfillment.carrier || "";
        var tracking = data.fulfillment.tracking || "";
        if (carrier || tracking) {
          track.hidden = false;
          track.textContent =
            "Shipped" +
            (carrier ? " via " + carrier : "") +
            (tracking ? " · " + tracking : "");
        }
      }
    }

    function poll() {
      if (inflight) return;
      inflight = true;
      fetch("/api/checkout/" + encodeURIComponent(token) + "?refresh=1", {
        headers: { Accept: "application/json" },
        credentials: "same-origin",
      })
        .then(function (r) {
          return r.json();
        })
        .then(apply)
        .catch(function () {})
        .then(function () {
          inflight = false;
        });
    }
    setInterval(poll, 12000);
    setTimeout(poll, 4000);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", function () {
      initListingCheckout();
      initCopyButtons();
      initStatusPoll();
    });
  } else {
    initListingCheckout();
    initCopyButtons();
    initStatusPoll();
  }
})();
