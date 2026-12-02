// Asterism web UI: keeps state current without a refresh button, uploads
// firmware with progress, copies a new secret, and reconnects after a
// restart. No other scripts; nothing leaves the LAN.
(function () {
  "use strict";
  function $(sel, root) { return (root || document).querySelector(sel); }

  // Parts of a page that refresh themselves ([data-live] = their URL).
  var live = $("[data-live]");
  var note = $("#live-note");
  var poll = function () {};
  if (live) {
    poll = function () {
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
    var reset = function () { prog.hidden = true; go.disabled = false; };
    // The board's answer (upload or check): the message, and the
    // confirmation it asks for, if any.
    var answer = function (r, allowOlder, replace, again) {
      show(r.message, r.ok);
      older.hidden = r.needs !== "older";
      if (r.needs === "replace" && !replace && window.confirm(go.getAttribute("data-confirm-replace"))) {
        again(allowOlder, true);
      }
    };
    var parse = function (x) {
      try { return JSON.parse(x.responseText); } catch (err) { return null; }
    };
    // The file itself, once the board has said it would take it.
    var upload = function (f, q, allowOlder, replace) {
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
        var r = parse(x);
        reset();
        if (!r) {
          show("The node's answer was lost; its last result is shown above.");
          poll();
          return;
        }
        answer(r, allowOlder, replace, send);
        if (r.ok) setTimeout(function () { location.reload(); }, 2000);
      };
      // A refusal the browser could not read (it was still sending): the
      // board's own status says what happened.
      x.onerror = function () {
        reset();
        show("The upload stopped: the node closed the connection. Its last result is shown above.");
        poll();
      };
      ptext.textContent = "Sending";
      x.send(f);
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
      result.hidden = true;
      older.hidden = true;
      prog.hidden = false;
      bar.value = 0;
      ptext.textContent = "Checking";
      go.disabled = true;
      // First the board's decision from the file's first bytes (manifest and
      // image header), so a refusal or a confirmation can be shown before
      // the file is sent: a browser still sending cannot read the upload's
      // own early refusal. The upload is checked again in full.
      f.slice(0, 264).arrayBuffer().then(function (head) {
        var c = new XMLHttpRequest();
        var url = box.getAttribute("data-upload").replace(/upload$/, "check");
        c.open("POST", url + q + "&size=" + f.size + "&csrf=" + encodeURIComponent(box.getAttribute("data-csrf")));
        c.setRequestHeader("Content-Type", "application/octet-stream");
        c.onload = function () {
          var r = parse(c);
          if (!r) { reset(); show("The node gave an unexpected answer."); return; }
          if (!r.ok) { reset(); answer(r, allowOlder, replace, send); return; }
          upload(f, q, allowOlder, replace);
        };
        c.onerror = function () { reset(); show("Could not reach the node."); };
        c.send(head);
      }, function () { reset(); show("Could not read the file."); });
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
