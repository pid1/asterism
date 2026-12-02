// Asterism web UI: keeps state current without a refresh button, uploads
// firmware with progress, copies a new secret, and reconnects after a
// restart. No other scripts; nothing leaves the LAN.
(function () {
  "use strict";
  function $(sel, root) { return (root || document).querySelector(sel); }

  // Parts of a page that refresh themselves ([data-live] = their URL).
  var live = $("[data-live]");
  var note = $("#live-note");
  if (live) {
    var poll = function () {
      if (document.hidden) return;
      fetch(live.getAttribute("data-live"), { cache: "no-store", credentials: "same-origin" })
        .then(function (r) { if (!r.ok || r.redirected) throw new Error(); return r.text(); })
        .then(function (t) { live.innerHTML = t; if (note) note.hidden = true; })
        .catch(function () { if (note) note.hidden = false; });
    };
    setInterval(poll, 5000);
    document.addEventListener("visibilitychange", poll);
  }

  // Firmware upload: the body is the file, so the CSRF token goes in a
  // header; progress is what the browser has sent.
  Array.prototype.forEach.call(document.querySelectorAll("[data-upload]"), function (box) {
    box.hidden = false;
    var file = $("input[type=file]", box), prog = $(".progress", box), bar = $("progress", box);
    var ptext = $(".progress-text", box), result = $(".result", box), older = $(".confirm-older", box);
    var accept = $("[data-role=accept]", box), go = $("[data-action=upload]", box);
    var kb = function (n) { return Math.round(n / 1024); };
    var show = function (msg, ok) {
      result.textContent = (ok ? "✓ " : "✗ ") + msg;
      result.hidden = false;
    };
    var send = function (allowOlder, replace) {
      var f = file.files && file.files[0];
      if (!f) { show("Choose a file first."); return; }
      if (f.size > Number(box.getAttribute("data-max"))) { show("This file is too large for the update slot."); return; }
      var q = "?older=" + (allowOlder ? "1" : "0") + (replace ? "&replace=1" : "");
      if (box.getAttribute("data-unsigned")) {
        if (!accept.checked) { show("Tick the box above the button to confirm first."); return; }
        if (!window.confirm(go.getAttribute("data-confirm"))) return;
        q += "&unsigned=1&confirm_unsigned=1";
      }
      var x = new XMLHttpRequest();
      x.open("POST", box.getAttribute("data-upload") + q);
      x.setRequestHeader("X-CSRF-Token", box.getAttribute("data-csrf"));
      x.setRequestHeader("Content-Type", "application/octet-stream");
      x.upload.onprogress = function (e) {
        if (!e.lengthComputable) return;
        bar.value = Math.floor(100 * e.loaded / e.total);
        ptext.textContent = "Sent " + kb(e.loaded) + " of " + kb(e.total) + " KB";
      };
      x.onload = function () {
        var r;
        try { r = JSON.parse(x.responseText); } catch (err) { r = { ok: false, message: "The node gave an unexpected answer." }; }
        prog.hidden = true;
        go.disabled = false;
        show(r.message, r.ok);
        older.hidden = r.needs !== "older";
        if (r.needs === "replace" && window.confirm(go.getAttribute("data-confirm-replace"))) {
          send(allowOlder, true);
          return;
        }
        if (r.ok) setTimeout(function () { location.reload(); }, 2000);
      };
      x.onerror = function () { prog.hidden = true; go.disabled = false; show("The upload stopped: the connection to the node was lost."); };
      result.hidden = true;
      older.hidden = true;
      prog.hidden = false;
      bar.value = 0;
      ptext.textContent = "Sending";
      go.disabled = true;
      x.send(f);
    };
    go.addEventListener("click", function () { send(false); });
    $("[data-action=upload-older]", box).addEventListener("click", function () { send(true); });
  });

  // Copy a secret shown once.
  Array.prototype.forEach.call(document.querySelectorAll("[data-copy]"), function (b) {
    if (!navigator.clipboard) return;
    b.hidden = false;
    b.addEventListener("click", function () {
      var t = document.getElementById(b.getAttribute("data-copy")).textContent;
      navigator.clipboard.writeText(t).then(function () { b.textContent = "✓ Copied"; });
    });
  });

  var restarting = document.getElementById("restarting");
  if (restarting) {
    var down = false, started = Date.now();
    var check = function () {
      fetch("/status/live", { cache: "no-store" })
        .then(function (r) {
          if (r.ok && (down || Date.now() - started > 60000)) location.href = "/";
        })
        .catch(function () { down = true; });
    };
    setInterval(check, 2000);
  }
})();
