// Asterism web UI: keeps the status page current without a refresh button,
// and reconnects after a restart. No other scripts; nothing leaves the LAN.
(function () {
  "use strict";
  var live = document.getElementById("live");
  var note = document.getElementById("live-note");
  if (live) {
    var poll = function () {
      if (document.hidden) return;
      fetch("/status/live", { cache: "no-store", credentials: "same-origin" })
        .then(function (r) { if (!r.ok) throw new Error(); return r.text(); })
        .then(function (t) { live.innerHTML = t; if (note) note.hidden = true; })
        .catch(function () { if (note) note.hidden = false; });
    };
    setInterval(poll, 5000);
    document.addEventListener("visibilitychange", poll);
  }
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
