//! HTML pages. Plain server-rendered HTML; every value is escaped. Status
//! is always a symbol and a word; the pages show state, never age.

use alloc::string::String;
use core::fmt::Write as _;

use crate::accounts::{Accounts, SecretStatus, Slot};
use crate::settings::{Field, Kind, Problem, SecretState, Section, Settings};
use crate::status::{Link, LinkKind, Registration, StatusView};
use crate::update::{UpdatePhase, UpdateStatus};

/// Appends `s` with `& < > " '` escaped.
pub fn esc(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// Which navigation entry is the current page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    /// Status.
    Status,
    /// Settings.
    Settings,
    /// Client accounts.
    Accounts,
    /// Admin password.
    Password,
    /// Firmware.
    Firmware,
    /// Log in.
    Login,
    /// None of them.
    None,
}

/// Navigation entries shown when logged in: `(path, label, entry)`.
const ADMIN_NAV: [(&str, &str, Nav); 5] = [
    ("/", "Status", Nav::Status),
    ("/settings", "Settings", Nav::Settings),
    ("/accounts", "Accounts", Nav::Accounts),
    ("/password", "Password", Nav::Password),
    ("/firmware", "Firmware", Nav::Firmware),
];

/// The frame around every page.
pub struct Chrome<'a> {
    /// Page title.
    pub title: &'a str,
    /// This node's number.
    pub node: Option<&'a str>,
    /// Current navigation entry.
    pub nav: Nav,
    /// The session's CSRF token (hex) when logged in.
    pub csrf: Option<&'a str>,
    /// The admin password is still the default.
    pub default_password: bool,
    /// Firmware version.
    pub version: &'a str,
    /// Board name.
    pub board: &'a str,
}

/// Writes a whole page: head, header and navigation, the default-password
/// warning, `body`, and the footer. `script` adds `app.js`.
pub fn page(out: &mut String, c: &Chrome<'_>, script: bool, body: impl FnOnce(&mut String)) {
    out.push_str(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"color-scheme\" content=\"light dark\"><title>",
    );
    esc(out, c.title);
    out.push_str(" \u{2013} Asterism");
    if let Some(n) = c.node {
        out.push(' ');
        esc(out, n);
    }
    out.push_str("</title><link rel=\"icon\" href=\"data:,\"><link rel=\"stylesheet\" href=\"/app.css\"></head><body>\
<header><div class=\"wrap\"><div class=\"brand\">Asterism");
    if let Some(n) = c.node {
        out.push_str(" <span>node ");
        esc(out, n);
        out.push_str("</span>");
    }
    out.push_str("</div><nav aria-label=\"Pages\"><ul>");
    match c.csrf {
        Some(csrf) => {
            for (path, label, nav) in ADMIN_NAV {
                nav_link(out, path, label, nav == c.nav);
            }
            out.push_str("<li><form method=\"post\" action=\"/logout\"><input type=\"hidden\" name=\"csrf\" value=\"");
            esc(out, csrf);
            out.push_str("\"><button type=\"submit\">Log out</button></form></li>");
        }
        None => {
            nav_link(out, "/", "Status", c.nav == Nav::Status);
            nav_link(out, "/login", "Log in", c.nav == Nav::Login);
        }
    }
    out.push_str("</ul></nav></div></header><main class=\"wrap\">");
    if c.default_password {
        out.push_str("<div class=\"banner\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> \
Warning: the admin password is still the default.</strong> Anyone on this network can log in and change this node's settings. \
<a href=\"/password\">Change the admin password</a></div>");
    }
    body(out);
    out.push_str("</main><footer class=\"wrap\">Asterism ");
    esc(out, c.version);
    out.push_str(" on ");
    esc(out, c.board);
    out.push_str(". This page is served on the local network only.</footer>");
    if script {
        out.push_str("<script src=\"/app.js\"></script>");
    }
    out.push_str("</body></html>\n");
}

/// The "From the internet" row: whether other nodes can connect in.
fn reachability(out: &mut String, v: &StatusView) {
    use crate::status::Reachability;
    let port = v.iax_port;
    let note = |out: &mut String, s: &str| {
        out.push_str("<br><span class=\"muted\">");
        out.push_str(s);
        out.push_str("</span>");
    };
    match v.reachability() {
        Reachability::Unknown => return,
        Reachability::Confirmed => {
            out.push_str("<dt>From the internet</dt><dd>");
            state(out, "ok", "\u{2713}", "Reachable");
            note(out, "A call from the internet has reached this node.");
        }
        Reachability::Public => {
            out.push_str("<dt>From the internet</dt><dd>");
            state(out, "ok", "\u{2713}", "Public address");
            note(out, "Nothing to forward.");
        }
        Reachability::PortChanged { seen } => {
            out.push_str("<dt>From the internet</dt><dd>");
            state(out, "warn", "!", "Probably not reachable");
            let _ = write!(
                out,
                "<br><span class=\"muted\">Your router changed the port to {seen}. Forward UDP port {port} to this board. Behind carrier-grade NAT (common on cellular) inbound can not work. Links out work either way.</span>"
            );
        }
        Reachability::BehindNat => {
            out.push_str("<dt>From the internet</dt><dd>");
            state(out, "muted", "?", "Not confirmed yet");
            let _ = write!(
                out,
                "<br><span class=\"muted\">Behind a router: other nodes can connect in only if UDP port {port} is forwarded to this board (never behind carrier-grade NAT, common on cellular). Links out work either way.</span>"
            );
        }
    }
    out.push_str("</dd>");
}

fn nav_link(out: &mut String, path: &str, label: &str, current: bool) {
    out.push_str("<li><a href=\"");
    out.push_str(path);
    out.push('"');
    if current {
        out.push_str(" aria-current=\"page\"");
    }
    out.push('>');
    out.push_str(label);
    out.push_str("</a></li>");
}

fn state(out: &mut String, class: &str, symbol: &str, word: &str) {
    let _ = write!(
        out,
        "<span class=\"state {class}\"><span class=\"sym\" aria-hidden=\"true\">{symbol}</span> {word}</span>"
    );
}

/// The open status page; for a logged-in admin, with link controls.
/// `notice` is what the last link command did (`Err`: why it did nothing).
pub fn status_page(
    out: &mut String,
    c: &Chrome<'_>,
    v: &StatusView,
    notice: Option<Result<&str, &str>>,
) {
    page(out, c, true, |out| {
        out.push_str("<h1>Status</h1>");
        match notice {
            Some(Ok(m)) => {
                out.push_str("<p class=\"notice\" role=\"status\"><span class=\"sym\" aria-hidden=\"true\">\u{2713}</span> The node says: ");
                esc(out, m);
                out.push_str(".</p>");
            }
            Some(Err(m)) => {
                out.push_str("<p class=\"errors\" role=\"alert\"><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not done: ");
                esc(out, m);
                out.push_str(".</p>");
            }
            None => {}
        }
        // Locked while the password is the default; the banner says how to
        // change it.
        if let Some(csrf) = c.csrf.filter(|_| !c.default_password) {
            link_form(out, csrf);
        }
        out.push_str("<p id=\"live-note\" class=\"errors\" role=\"status\" hidden>\
<span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> Not updating: the node did not answer. This page will catch up when it does.</p>\
<div id=\"live\" data-live=\"/status/live\">");
        status_fragment(out, v);
        out.push_str("</div>");
        if c.csrf.is_none() {
            out.push_str("<p><a href=\"/login\">Log in</a> to link nodes and change settings.</p>");
        }
    });
}

/// The admin's link controls. Outside the part of the page that refreshes
/// itself, so typing is never interrupted.
fn link_form(out: &mut String, csrf: &str) {
    out.push_str("<form class=\"card link-form\" method=\"post\" action=\"/links\" aria-labelledby=\"h-link\"><h2 id=\"h-link\">Link a node</h2>");
    hidden_csrf(out, csrf);
    out.push_str(
        "<label for=\"node\">Node number</label>\
<input type=\"text\" id=\"node\" name=\"node\" inputmode=\"numeric\" pattern=\"[0-9]{4,6}\" maxlength=\"6\" autocomplete=\"off\" required aria-describedby=\"link-help\">\
<p class=\"help\" id=\"link-help\">Listen only (monitor) sends the other node nothing. Two-way (transceive) sends it what this node's callers say.</p>\
<div class=\"actions\"><button type=\"submit\" name=\"action\" value=\"monitor\">Listen only</button>\
<button type=\"submit\" class=\"secondary\" name=\"action\" value=\"transceive\">Two-way</button>\
<button type=\"submit\" class=\"secondary\" name=\"action\" value=\"disconnect\">Disconnect</button>\
<button type=\"submit\" class=\"secondary\" name=\"action\" value=\"disconnect-all\" formnovalidate>Disconnect all</button></div></form>",
    );
}

/// The part of the status page that refreshes itself.
pub fn status_fragment(out: &mut String, v: &StatusView) {
    if v.refusing_new {
        out.push_str("<div class=\"banner\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{23f8}</span> Not taking new calls or links:</strong> ");
        match &v.maintenance {
            Some(m) => {
                esc(out, m);
                out.push_str(" is in progress.");
            }
            None => out.push_str("maintenance is in progress."),
        }
        out.push_str(" Calls already up continue; new ones are accepted again when it ends.</div>");
    }
    if v.config_problems > 0 {
        let _ = write!(
            out,
            "<div class=\"banner\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> {} setting{} not in use.</strong> \
The node started without part of its configuration (an account or a node list it could not use; refused node lists refuse every inbound link). \
<a href=\"/settings\">Review the settings</a> and <a href=\"/accounts\">accounts</a>.</div>",
            v.config_problems,
            if v.config_problems == 1 { "" } else { "s" }
        );
    }
    out.push_str("<section class=\"card\" aria-labelledby=\"h-node\"><h2 id=\"h-node\">Node</h2><dl class=\"facts\">");
    out.push_str("<dt>Node number</dt><dd>");
    match &v.node_number {
        Some(n) => esc(out, n),
        None => out.push_str("Not set"),
    }
    out.push_str("</dd>");
    if let Some(cs) = &v.callsign {
        out.push_str("<dt>Callsign</dt><dd>");
        esc(out, cs);
        out.push_str("</dd>");
    }
    out.push_str("<dt>Registration</dt><dd>");
    match &v.registration {
        None => state(out, "muted", "\u{2026}", "Starting"),
        Some(Registration::NoPassword) => {
            state(out, "warn", "\u{2013}", "Not registered");
            out.push_str(
                "<br><span class=\"muted\">No node password: reachable on this network only</span>",
            );
        }
        Some(Registration::NotSupported) => {
            state(out, "warn", "\u{2013}", "Not registered");
            out.push_str("<br><span class=\"muted\">This build does not register</span>");
        }
        Some(Registration::Pending) => state(out, "muted", "\u{2026}", "Registering"),
        Some(Registration::Registered { .. }) => state(out, "ok", "\u{2713}", "Registered"),
        Some(Registration::Failed { reason }) => {
            state(out, "bad", "\u{2717}", "Registration failed");
            out.push_str("<br><span class=\"muted\">");
            esc(out, reason);
            out.push_str("</span>");
        }
    }
    out.push_str("</dd>");
    if let Some(Registration::Registered { address: Some(a) }) = &v.registration {
        out.push_str("<dt>Address seen by AllStarLink</dt><dd>");
        esc(out, a);
        out.push_str("</dd>");
    }
    out.push_str("<dt>Address on this network</dt><dd>");
    match &v.lan_address {
        Some(a) => esc(out, a),
        None => out.push_str("Not connected"),
    }
    let _ = write!(out, "</dd><dt>IAX2 port</dt><dd>{}</dd>", v.iax_port);
    reachability(out, v);
    if let Some(m) = &v.port_mapping {
        out.push_str("<dt>Port forwarding</dt><dd>");
        esc(out, m);
        out.push_str("</dd>");
    }
    if let Some(m) = &v.mesh {
        out.push_str("<dt>Mesh messages</dt><dd>");
        esc(out, m);
        out.push_str("</dd>");
    }
    out.push_str("</dl></section>");

    out.push_str(
        "<section class=\"card\" aria-labelledby=\"h-links\"><h2 id=\"h-links\">Links</h2>",
    );
    if v.links.is_empty() && v.connecting.is_empty() {
        out.push_str("<p>No links.</p>");
    } else {
        out.push_str("<ul class=\"links\">");
        for l in &v.links {
            link(out, l);
        }
        for n in &v.connecting {
            out.push_str("<li><span class=\"name\">");
            esc(out, n);
            out.push_str(
                "</span><span class=\"what\">Node link, outgoing</span><span class=\"act\">",
            );
            state(out, "muted", "\u{2026}", "Connecting");
            out.push_str("</span></li>");
        }
        out.push_str("</ul>");
    }
    if let Some(s) = &v.startup_link {
        out.push_str("<p class=\"muted\">Startup link: ");
        esc(out, &s.node);
        out.push_str(if s.transceive {
            ", transceive. "
        } else {
            ", monitor only. "
        });
        out.push_str(if s.stopped {
            "Stopped until the next restart.</p>"
        } else {
            "The node links to it again if it is lost.</p>"
        });
    }
    out.push_str("</section>");

    out.push_str("<section class=\"card\" aria-labelledby=\"h-counters\"><h2 id=\"h-counters\">Counters</h2>");
    match &v.counters {
        None => out.push_str("<p class=\"muted\">The node has not started yet.</p>"),
        Some(c) => {
            out.push_str("<dl class=\"facts\">");
            for (label, n) in [
                ("Datagrams received", c.datagrams),
                ("Failed logins", c.auth_failures),
                ("Calls refused: bad call token", c.bad_tokens),
                ("Calls refused: rate limit", c.rate_limited),
                ("Calls refused: source blocked", c.blocked),
                ("Unreadable datagrams", c.parse_errors),
            ] {
                let _ = write!(out, "<dt>{label}</dt><dd>{n}</dd>");
            }
            out.push_str("</dl>");
        }
    }
    out.push_str("</section>");
}

fn link(out: &mut String, l: &Link) {
    out.push_str("<li><span class=\"name\">");
    esc(out, &l.name);
    out.push_str("</span><span class=\"what\">");
    out.push_str(match l.kind {
        LinkKind::NodeOut => "Node link, outgoing",
        LinkKind::NodeIn => "Node link, incoming",
        LinkKind::Client => "Client",
        LinkKind::Local => "Local test leg",
    });
    out.push_str(if l.transceive {
        ", transceive"
    } else {
        ", monitor only"
    });
    out.push_str("</span><span class=\"act\">");
    match (l.receiving, l.sending) {
        (true, true) => state(out, "ok", "\u{2195}", "Both ways"),
        (true, false) => state(out, "ok", "\u{2193}", "Receiving"),
        (false, true) => state(out, "ok", "\u{2191}", "Sending"),
        (false, false) => state(out, "muted", "\u{00b7}", "Idle"),
    }
    out.push_str("</span>");
    if let Some(j) = l.jitter {
        let _ = write!(
            out,
            "<span class=\"jitter\">Jitter buffer {} ms \u{00b7} late {} \u{00b7} lost {} \u{00b7} concealed {} \u{00b7} dropped {}</span>",
            j.target_ms, j.late, j.lost, j.concealed, j.dropped
        );
    }
    out.push_str("</li>");
}

/// The login form. `token` is the login CSRF token (also in a cookie).
pub fn login_page(out: &mut String, c: &Chrome<'_>, token: &str, error: Option<&str>) {
    page(out, c, false, |out| {
        out.push_str("<h1>Log in</h1>");
        if let Some(e) = error {
            out.push_str("<div class=\"errors\" role=\"alert\"><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> ");
            esc(out, e);
            out.push_str("</div>");
        }
        out.push_str("<form class=\"card\" method=\"post\" action=\"/login\"><input type=\"hidden\" name=\"csrf\" value=\"");
        esc(out, token);
        out.push_str("\"><label for=\"f-password\">Admin password</label>\
<input type=\"password\" id=\"f-password\" name=\"password\" autocomplete=\"current-password\" required autofocus>\
<button type=\"submit\">Log in</button></form>");
    });
}

fn errors(out: &mut String, problems: &[Problem]) {
    if problems.is_empty() {
        return;
    }
    out.push_str("<div class=\"errors\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not saved.</strong><ul>");
    for p in problems {
        out.push_str("<li>");
        if let Some(f) = crate::settings::field(p.field) {
            out.push_str("<a href=\"#f-");
            out.push_str(f.name);
            out.push_str("\">");
            esc(out, f.label);
            out.push_str("</a>: ");
        }
        esc(out, &p.message);
        out.push_str("</li>");
    }
    out.push_str("</ul></div>");
}

fn hidden_csrf(out: &mut String, csrf: &str) {
    out.push_str("<input type=\"hidden\" name=\"csrf\" value=\"");
    esc(out, csrf);
    out.push_str("\">");
}

/// What the settings page says above the form.
pub enum SettingsNotice<'a> {
    /// Nothing.
    None,
    /// Saved (or imported) and stored.
    Saved,
    /// Not stored, with the problems.
    Problems(&'a [Problem]),
    /// The store failed.
    StoreFailed,
    /// Not stored: other maintenance is running (why, for the page).
    Busy(&'a str),
}

/// The settings page.
pub fn settings_page(
    out: &mut String,
    c: &Chrome<'_>,
    s: &Settings,
    notice: SettingsNotice<'_>,
    restart_needed: bool,
    can_restart: bool,
    updates_unlocked: bool,
) {
    let csrf = c.csrf.unwrap_or("");
    page(out, c, false, |out| {
        out.push_str("<h1>Settings</h1>");
        match notice {
            SettingsNotice::None => {}
            SettingsNotice::Saved => out.push_str("<div class=\"notice\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2713}</span> Saved.</strong></div>"),
            SettingsNotice::Problems(p) => errors(out, p),
            SettingsNotice::StoreFailed => out.push_str("<div class=\"errors\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not saved:</strong> the settings could not be written to flash. Nothing was changed.</div>"),
            SettingsNotice::Busy(why) => {
                out.push_str("<div class=\"errors\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not saved:</strong> ");
                esc(out, why);
                out.push_str(". Nothing was changed.</div>");
            }
        }
        if restart_needed {
            out.push_str("<div class=\"banner\" role=\"status\"><strong>Restart to apply.</strong> The node reads its settings when it starts, so saved changes take effect after a restart.");
            if can_restart {
                out.push_str("<form method=\"post\" action=\"/restart\">");
                hidden_csrf(out, csrf);
                out.push_str("<button type=\"submit\">Restart now</button></form>");
            } else {
                out.push_str(" This build cannot restart itself: restart it by hand.");
            }
            out.push_str("</div>");
        }
        out.push_str("<p>Every setting here is read when the node starts: save, then restart. Passwords and secrets are never shown; leave a secret empty to keep it. \
A wrong Wi-Fi setting takes the node off the network, and then it takes <code>provision</code> over USB, or Bluetooth setup, to fix it.</p>\
<p>Saving writes to flash, which pauses the node for a moment, so the board saves only while no call or link is up.</p>\
<form method=\"post\" action=\"/settings\">");
        hidden_csrf(out, csrf);
        for section in Section::ALL {
            if section == Section::Mesh && !s.has_mesh() {
                continue;
            }
            out.push_str("<fieldset><legend>");
            out.push_str(section.title());
            out.push_str("</legend>");
            for f in s.fields().filter(|f| f.section == section) {
                field_html(out, f, s, updates_unlocked);
            }
            out.push_str("</fieldset>");
        }
        out.push_str("<button type=\"submit\">Save settings</button></form>");

        out.push_str("<section class=\"card\" aria-labelledby=\"h-export\"><h2 id=\"h-export\">Export and import</h2>\
<p>The export holds every setting except the Wi-Fi passphrase, the node password and the client accounts, which stay as they are on import.</p>\
<p><a class=\"button secondary\" href=\"/config.json\" download=\"asterism-config.json\">Download the settings</a></p>\
<form method=\"post\" action=\"/config/import\">");
        hidden_csrf(out, csrf);
        out.push_str(
            "<label for=\"f-import\">Paste an export to import it</label>\
<textarea id=\"f-import\" name=\"json\" required spellcheck=\"false\"></textarea>\
<button type=\"submit\" class=\"secondary\">Import</button></form></section>",
        );

        if can_restart && !restart_needed {
            out.push_str("<section class=\"card\" aria-labelledby=\"h-restart\"><h2 id=\"h-restart\">Restart</h2>\
<p>Drops every link and call for about ten seconds.</p><form method=\"post\" action=\"/restart\">");
            hidden_csrf(out, csrf);
            out.push_str(
                "<button type=\"submit\" class=\"secondary\">Restart now</button></form></section>",
            );
        }
    });
}

fn field_html(out: &mut String, f: &Field, s: &Settings, updates_unlocked: bool) {
    let id = |out: &mut String| {
        out.push_str("f-");
        out.push_str(f.name);
    };
    match f.kind {
        Kind::AutoUpdate => {
            // Only where the platform has an update service.
            if s.get(f.name).is_none() {
                return;
            }
            if !updates_unlocked {
                out.push_str("<p class=\"stored\"><strong>");
                out.push_str(f.label);
                out.push_str(":</strong> ");
                state(out, "muted", "\u{25cb}", "Off");
                out.push_str(". It can be turned on once the <a href=\"/password\">admin password</a> has been changed.</p>");
                return;
            }
            out.push_str("<label class=\"check\" for=\"");
            id(out);
            out.push_str("\"><input type=\"checkbox\" id=\"");
            id(out);
            out.push_str("\" name=\"");
            out.push_str(f.name);
            out.push('"');
            if s.flag(f.name) {
                out.push_str(" checked");
            }
            out.push('>');
            out.push_str(f.label);
            out.push_str("</label>");
        }
        Kind::Choice(values) => {
            out.push_str("<label for=\"");
            id(out);
            out.push_str("\">");
            out.push_str(f.label);
            out.push_str("</label><select id=\"");
            id(out);
            out.push_str("\" name=\"");
            out.push_str(f.name);
            out.push_str("\">");
            let current = s.text(f.name).unwrap_or("");
            out.push_str("<option value=\"\"");
            if current.is_empty() {
                out.push_str(" selected");
            }
            out.push_str(">Default</option>");
            for v in values {
                out.push_str("<option value=\"");
                out.push_str(v);
                out.push('"');
                if *v == current {
                    out.push_str(" selected");
                }
                out.push('>');
                out.push_str(v);
                out.push_str("</option>");
            }
            out.push_str("</select>");
        }
        Kind::Flag { .. } => {
            out.push_str("<label class=\"check\" for=\"");
            id(out);
            out.push_str("\"><input type=\"checkbox\" id=\"");
            id(out);
            out.push_str("\" name=\"");
            out.push_str(f.name);
            out.push('"');
            if s.flag(f.name) {
                out.push_str(" checked");
            }
            out.push('>');
            out.push_str(f.label);
            out.push_str("</label>");
        }
        Kind::Secret => {
            out.push_str("<label for=\"");
            id(out);
            out.push_str("\">");
            out.push_str(f.label);
            out.push_str("</label><p class=\"stored\">");
            match s.secret(f.name) {
                SecretState::Set => state(out, "ok", "\u{25cf}", "Set"),
                SecretState::Empty => state(out, "muted", "\u{25cb}", "Empty (open network)"),
                SecretState::NotSet => state(out, "muted", "\u{25cb}", "Not set"),
            }
            out.push_str("</p><input type=\"password\" id=\"");
            id(out);
            out.push_str("\" name=\"");
            out.push_str(f.name);
            out.push_str("\" autocomplete=\"new-password\" placeholder=\"New value, or leave empty to keep\">");
            out.push_str("<label class=\"check\"><input type=\"checkbox\" name=\"");
            out.push_str(f.name);
            out.push_str("_clear\">");
            out.push_str(if f.name == "wifi_pass" {
                "Open network (no passphrase)"
            } else {
                "Clear it"
            });
            out.push_str("</label>");
        }
        Kind::Text | Kind::Port | Kind::Gpio => {
            out.push_str("<label for=\"");
            id(out);
            out.push_str("\">");
            out.push_str(f.label);
            if f.required {
                out.push_str(" <span class=\"muted\">(required)</span>");
            }
            out.push_str("</label><input type=\"");
            out.push_str(if f.kind == Kind::Text {
                "text"
            } else {
                "number"
            });
            out.push_str("\" id=\"");
            id(out);
            out.push_str("\" name=\"");
            out.push_str(f.name);
            out.push_str("\" value=\"");
            match f.kind {
                Kind::Port => {
                    if s.get(f.name).is_some() {
                        let _ = write!(out, "{}", s.iax_port());
                    }
                }
                Kind::Gpio => {
                    if let Some(g) = s.gpio(f.name) {
                        let _ = write!(out, "{g}");
                    }
                }
                _ => {
                    if let Some(crate::settings::Value::Text(t)) = s.get(f.name) {
                        esc(out, t);
                    }
                }
            }
            out.push('"');
            if f.kind == Kind::Port {
                out.push_str(" min=\"1\" max=\"65535\" inputmode=\"numeric\" placeholder=\"4569\"");
            }
            if f.kind == Kind::Gpio {
                out.push_str(" min=\"1\" max=\"48\" inputmode=\"numeric\"");
            }
            if f.name == "node_number" {
                out.push_str(" inputmode=\"numeric\"");
            }
            out.push_str(" autocapitalize=\"off\" spellcheck=\"false\">");
        }
    }
    out.push_str("<p class=\"help\">");
    esc(out, f.help);
    out.push_str("</p>");
}

/// What the password page says above the form.
pub enum PasswordNotice<'a> {
    /// Nothing.
    None,
    /// Changed.
    Changed,
    /// Not changed, and why.
    Error(&'a str),
}

/// The change-password page.
pub fn password_page(out: &mut String, c: &Chrome<'_>, notice: PasswordNotice<'_>) {
    let csrf = c.csrf.unwrap_or("");
    page(out, c, false, |out| {
        out.push_str("<h1>Admin password</h1>");
        match notice {
            PasswordNotice::None => {}
            PasswordNotice::Changed => out.push_str("<div class=\"notice\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2713}</span> Password changed.</strong> Other sessions were logged out.</div>"),
            PasswordNotice::Error(e) => {
                out.push_str("<div class=\"errors\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not changed:</strong> ");
                esc(out, e);
                out.push_str("</div>");
            }
        }
        out.push_str("<p>The admin password protects the settings and, later, firmware updates. Use at least 8 characters; it is stored as a salted hash, never as text.</p>\
<form class=\"card\" method=\"post\" action=\"/password\">");
        hidden_csrf(out, csrf);
        out.push_str("<label for=\"f-current\">Current password</label>\
<input type=\"password\" id=\"f-current\" name=\"current\" autocomplete=\"current-password\" required>\
<label for=\"f-new\">New password</label>\
<input type=\"password\" id=\"f-new\" name=\"new\" autocomplete=\"new-password\" minlength=\"8\" maxlength=\"128\" required>\
<label for=\"f-confirm\">New password again</label>\
<input type=\"password\" id=\"f-confirm\" name=\"confirm\" autocomplete=\"new-password\" minlength=\"8\" maxlength=\"128\" required>\
<button type=\"submit\">Change password</button></form>");
    });
}

/// The firmware page: what runs, the update in progress, and (once the
/// admin password has been changed) upload, fetch, automatic updates and the
/// unsigned-image override. `unlocked`: the admin password is not the
/// default. `status`: the update service, if this build has one.
pub fn firmware_page(
    out: &mut String,
    c: &Chrome<'_>,
    unlocked: bool,
    status: Option<&UpdateStatus>,
    notice: Option<Result<&str, &str>>,
) {
    let csrf = c.csrf.unwrap_or("");
    page(out, c, true, |out| {
        out.push_str("<h1>Firmware</h1>");
        match notice {
            Some(Ok(m)) => {
                out.push_str("<div class=\"notice\" role=\"status\"><span class=\"sym\" aria-hidden=\"true\">\u{2713}</span> ");
                esc(out, m);
                out.push_str("</div>");
            }
            Some(Err(m)) => {
                out.push_str("<div class=\"errors\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not done:</strong> ");
                esc(out, m);
                out.push_str("</div>");
            }
            None => {}
        }
        out.push_str("<section class=\"card\" aria-labelledby=\"h-running\"><h2 id=\"h-running\">Running</h2><dl class=\"facts\"><dt>Version</dt><dd>Asterism ");
        match status {
            Some(s) => esc(out, &s.running_version),
            None => esc(out, c.version),
        }
        out.push_str("</dd>");
        if let Some(s) = status {
            if let Some(slot) = &s.slot {
                out.push_str("<dt>App slot</dt><dd>");
                esc(out, slot);
                out.push_str("</dd>");
            }
            out.push_str("<dt>Board id</dt><dd>");
            esc(out, &s.board);
            out.push_str("</dd><dt>Accepts updates signed with key</dt><dd>");
            esc(out, &s.key_id);
            out.push_str("</dd><dt>Hardening</dt><dd>");
            match s.hardening {
                crate::update::Hardening::Off => {
                    state(out, "muted", "\u{2013}", "Off.");
                    out.push_str(" No flash encryption, no Secure Boot: both are opt-in (<code>harden</code>, see the security docs).");
                }
                crate::update::Hardening::FlashEncryption => {
                    state(out, "ok", "\u{2713}", "Flash encryption.");
                    out.push_str(" Settings encrypted. Secure Boot off: it is opt-in (<code>harden --secure-boot</code>).");
                }
                crate::update::Hardening::SecureBoot => {
                    state(out, "ok", "\u{2713}", "Flash encryption and Secure Boot.");
                    out.push_str(
                        " Settings encrypted; only firmware signed with the owner's key boots.",
                    );
                }
            }
            out.push_str("</dd>");
        } else {
            out.push_str("<dt>Board</dt><dd>");
            esc(out, c.board);
            out.push_str("</dd>");
        }
        out.push_str("</dl>");
        if let Some(s) = status {
            if s.development_key {
                out.push_str("<p class=\"stored\">");
                state(out, "bad", "\u{26a0}", "Development key.");
                out.push_str(" Anyone can sign updates this board accepts. Build with your own key for a node you keep on the air.</p>");
            }
            if s.unconfirmed {
                out.push_str("<p class=\"stored\">");
                state(out, "muted", "\u{2026}", "New firmware: self-test running.");
                out.push_str(" Updates wait until it passes.</p>");
            }
        }
        out.push_str("</section>");
        let Some(s) = status else {
            out.push_str(
                "<p>This build cannot update itself. Use <code>flash</code> over USB.</p>",
            );
            return;
        };
        out.push_str("<section class=\"card\" aria-labelledby=\"h-update\"><h2 id=\"h-update\">Update</h2>\
<p>An update starts only when no call or link is up, and the node takes no new calls or links until it ends (at most 15 minutes). An update that has not finished by then is abandoned and nothing changes.</p><div id=\"live\" data-live=\"/firmware/live\">");
        firmware_state(out, csrf, Some(s));
        out.push_str("</div></section>");
        if !unlocked {
            out.push_str("<div class=\"banner\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> Firmware updates need the admin password changed first.</strong> \
While the password is the default, firmware cannot be installed from this page and the automatic update stays off. <a href=\"/password\">Change the admin password</a></div>");
            return;
        }
        let max_kb = s.max_upload / 1024;
        // Upload: needs the script (the body is the file itself).
        out.push_str("<section class=\"card\" aria-labelledby=\"h-upload\"><h2 id=\"h-upload\">Install from a file</h2>\
<noscript><p>Installing from a file needs JavaScript in this browser. Fetching the latest release below works without it.</p></noscript>\
<div class=\"upload\" data-upload=\"/firmware/upload\" data-csrf=\"");
        esc(out, csrf);
        let _ = write!(out, "\" data-max=\"{}\" hidden>", s.max_upload);
        let _ = write!(
            out,
            "<p>An update package for board <strong>{}</strong> (<code>…-ota.bin</code> from a release), at most {} KB.</p>",
            Esc(&s.board),
            max_kb
        );
        out.push_str("<label for=\"f-file\">Update package</label><input type=\"file\" id=\"f-file\" accept=\".bin,application/octet-stream\">\
<div class=\"actions\"><button type=\"button\" data-action=\"upload\" data-confirm-replace=\"An update is already installed and waiting for a restart. Replace it with this file?\">Install</button></div>\
<div class=\"progress\" hidden><progress max=\"100\" value=\"0\"></progress><p class=\"progress-text\" role=\"status\"></p></div>\
<p class=\"result\" role=\"status\" hidden></p>\
<div class=\"confirm-older\" hidden><p><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> This package is older than the running firmware</strong> (or its version is unknown). Installing it is a downgrade.</p>\
<button type=\"button\" class=\"secondary\" data-action=\"upload-older\">Install the older version</button></div></div></section>");
        // Fetch.
        out.push_str("<section class=\"card\" aria-labelledby=\"h-fetch\"><h2 id=\"h-fetch\">Install the latest release</h2>");
        if s.can_fetch {
            out.push_str("<p>Downloads the latest release for this board from GitHub (github.com), checks its signature and installs it.</p><form method=\"post\" action=\"/firmware/fetch\">");
            hidden_csrf(out, csrf);
            out.push_str("<label class=\"check\"><input type=\"checkbox\" name=\"older\">Install it even if it is older than this firmware</label>\
<button type=\"submit\">Fetch and install</button></form>");
        } else {
            out.push_str(
                "<p>This build cannot download releases; install from a file instead.</p>",
            );
        }
        out.push_str("</section>");
        // Automatic updates.
        out.push_str("<section class=\"card\" aria-labelledby=\"h-auto\"><h2 id=\"h-auto\">Automatic updates</h2>\
<p>When on, the board asks GitHub (github.com) once a day for a newer release and installs it while no call is up. When off, it never contacts GitHub on its own.</p>\
<form method=\"post\" action=\"/firmware/auto\">");
        hidden_csrf(out, csrf);
        out.push_str("<label class=\"check\"><input type=\"checkbox\" name=\"auto_update\"");
        if s.auto_update {
            out.push_str(" checked");
        }
        out.push_str(">Install new releases automatically</label><button type=\"submit\" class=\"secondary\">Save</button></form><p class=\"stored\">Now: ");
        if s.auto_update {
            state(out, "ok", "\u{25cf}", "On");
        } else {
            state(out, "muted", "\u{25cb}", "Off");
        }
        out.push_str("</p></section>");
        // The override.
        out.push_str("<section class=\"card\" aria-labelledby=\"h-override\"><h2 id=\"h-override\">Unsigned image (override)</h2>\
<details><summary>Install an image this board cannot verify</summary>\
<div class=\"banner\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> Warning.</strong> An unsigned image, or one signed with another key, can do anything on this board, including sending your node password and Wi-Fi passphrase elsewhere. Install one only if you built it yourself.</div>\
<div class=\"upload\" data-upload=\"/firmware/upload\" data-unsigned=\"1\" data-csrf=\"");
        esc(out, csrf);
        let _ = write!(out, "\" data-max=\"{}\" hidden>", s.max_upload);
        out.push_str("<label for=\"f-file-unsigned\">Image or package</label><input type=\"file\" id=\"f-file-unsigned\" accept=\".bin,application/octet-stream\">\
<label class=\"check\"><input type=\"checkbox\" data-role=\"accept\">I built this image, and I accept that this board will run code no key vouches for</label>\
<div class=\"actions\"><button type=\"button\" class=\"secondary\" data-action=\"upload\" data-confirm=\"Install an image this board cannot verify?\" data-confirm-replace=\"An update is already installed and waiting for a restart. Replace it with this image?\">Install the unsigned image</button></div>\
<div class=\"progress\" hidden><progress max=\"100\" value=\"0\"></progress><p class=\"progress-text\" role=\"status\"></p></div>\
<p class=\"result\" role=\"status\" hidden></p>\
<div class=\"confirm-older\" hidden><p><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> This image is older than the running firmware</strong> (or its version is unknown).</p>\
<button type=\"button\" class=\"secondary\" data-action=\"upload-older\">Install it anyway</button></div></div></details></section>");
    });
}

/// The update state part of the firmware page, which refreshes itself.
pub fn firmware_state(out: &mut String, csrf: &str, status: Option<&UpdateStatus>) {
    let Some(s) = status else {
        out.push_str("<p>This build cannot update itself.</p>");
        return;
    };
    out.push_str("<p class=\"stored\">");
    match &s.phase {
        UpdatePhase::Idle => state(out, "muted", "\u{00b7}", "No update running"),
        UpdatePhase::Checking => state(out, "muted", "\u{2026}", "Checking for the latest release"),
        UpdatePhase::Receiving { received, total } => {
            state(out, "muted", "\u{2193}", "Receiving");
            match total {
                Some(t) => {
                    let _ = write!(out, " {} of {} KB", received / 1024, t / 1024);
                }
                None => {
                    let _ = write!(out, " {} KB", received / 1024);
                }
            }
        }
        UpdatePhase::Installed { version } => {
            state(out, "ok", "\u{2713}", "Installed");
            match version {
                Some(v) => {
                    out.push_str(": Asterism ");
                    esc(out, v);
                }
                None => out.push_str(": an image without a version"),
            }
            out.push_str(". It runs after a restart.");
        }
        UpdatePhase::Failed { error } => {
            state(out, "bad", "\u{2717}", "Last update failed");
            out.push_str(": ");
            esc(out, error);
        }
    }
    out.push_str("</p>");
    if let Some(l) = &s.last_result {
        out.push_str("<p class=\"help\">Last result: ");
        esc(out, l);
        out.push_str("</p>");
    }
    if matches!(s.phase, UpdatePhase::Installed { .. }) {
        out.push_str("<form method=\"post\" action=\"/firmware/restart\">");
        hidden_csrf(out, csrf);
        out.push_str("<button type=\"submit\">Restart into the new firmware</button></form>");
    }
}

/// `Display` that escapes.
struct Esc<'a>(&'a str);

impl core::fmt::Display for Esc<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut s = String::new();
        esc(&mut s, self.0);
        f.write_str(&s)
    }
}

/// What the accounts page says above the list.
pub enum AccountsNotice<'a> {
    /// Nothing.
    None,
    /// Done.
    Done(&'a str),
    /// Refused.
    Error(&'a str),
}

fn restart_banner(out: &mut String, csrf: &str, restart_needed: bool, can_restart: bool) {
    if !restart_needed {
        return;
    }
    out.push_str("<div class=\"banner\" role=\"status\"><strong>Restart to apply.</strong> The node reads settings and accounts when it starts, so saved changes take effect after a restart.");
    if can_restart {
        out.push_str("<form method=\"post\" action=\"/restart\">");
        hidden_csrf(out, csrf);
        out.push_str("<button type=\"submit\">Restart now</button></form>");
    } else {
        out.push_str(" This build cannot restart itself: restart it by hand.");
    }
    out.push_str("</div>");
}

/// The client accounts page.
pub fn accounts_page(
    out: &mut String,
    c: &Chrome<'_>,
    accounts: &Accounts,
    notice: AccountsNotice<'_>,
    restart_needed: bool,
    can_restart: bool,
) {
    let csrf = c.csrf.unwrap_or("");
    page(out, c, false, |out| {
        out.push_str("<h1>Client accounts</h1>");
        match notice {
            AccountsNotice::None => {}
            AccountsNotice::Done(m) => {
                out.push_str("<div class=\"notice\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2713}</span> ");
                esc(out, m);
                out.push_str("</strong></div>");
            }
            AccountsNotice::Error(m) => {
                out.push_str("<div class=\"errors\" role=\"alert\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2717}</span> Not saved:</strong> ");
                esc(out, m);
                out.push_str("</div>");
            }
        }
        restart_banner(out, csrf, restart_needed, can_restart);
        out.push_str("<p>IAX clients (phone apps, softphones) log in with a username and a secret. Every change here takes effect when the node restarts; until then the node keeps the accounts it started with, and a client that is connected stays connected. Secrets are never shown again after they are set.</p>");
        let _ = write!(
            out,
            "<section class=\"card\" aria-labelledby=\"h-list\"><h2 id=\"h-list\">Accounts</h2><p class=\"help\">{} of {} slots in use.</p>",
            accounts.used_slots(),
            crate::accounts::MAX_ACCOUNTS
        );
        if accounts.list().next().is_none() {
            out.push_str("<p>No accounts.</p>");
        }
        for a in accounts.list() {
            out.push_str("<div class=\"account\"><p class=\"name\">");
            match &a.username {
                Some(u) => esc(out, u),
                None => out.push_str("(no username)"),
            }
            out.push_str("</p><dl class=\"facts\"><dt>Secret</dt><dd>");
            match a.secret {
                SecretStatus::Set => state(out, "ok", "\u{25cf}", "Set"),
                SecretStatus::NotSet => state(out, "muted", "\u{25cb}", "Not set"),
                SecretStatus::Unusable(_) => state(out, "bad", "\u{2717}", "Set but unusable"),
            }
            out.push_str("</dd><dt>DTMF commands</dt><dd>");
            if a.may_command {
                state(out, "ok", "\u{2713}", "Allowed");
            } else {
                state(out, "muted", "\u{2013}", "Not allowed");
            }
            out.push_str("</dd>");
            if let Some(p) = accounts.problem(a) {
                out.push_str("<dt>State</dt><dd>");
                state(out, "bad", "\u{26a0}", "Disabled");
                out.push_str("<br><span class=\"muted\">");
                out.push_str(problem_words(p));
                out.push_str("</span></dd>");
            }
            if a.slot == Slot::Legacy {
                out.push_str("<dt>Stored as</dt><dd><span class=\"muted\">the test client of earlier provisioning</span></dd>");
            }
            out.push_str(
                "</dl><div class=\"actions\"><form method=\"post\" action=\"/accounts/command\">",
            );
            hidden_csrf(out, csrf);
            let _ = write!(
                out,
                "<input type=\"hidden\" name=\"slot\" value=\"{}\"><input type=\"hidden\" name=\"on\" value=\"{}\"><button type=\"submit\" class=\"secondary\">{}</button></form>",
                a.slot.id(),
                if a.may_command { "0" } else { "1" },
                if a.may_command { "Stop DTMF commands" } else { "Allow DTMF commands" }
            );
            out.push_str("<form method=\"post\" action=\"/accounts/revoke\">");
            hidden_csrf(out, csrf);
            let _ = write!(
                out,
                "<input type=\"hidden\" name=\"slot\" value=\"{}\"><button type=\"submit\" class=\"secondary\">Revoke</button></form></div></div>",
                a.slot.id()
            );
        }
        out.push_str("</section>");
        out.push_str("<section class=\"card\" aria-labelledby=\"h-add\"><h2 id=\"h-add\">Add an account</h2>");
        if accounts.used_slots() >= crate::accounts::MAX_ACCOUNTS {
            out.push_str(
                "<p>All 8 account slots are in use: revoke one to add another.</p></section>",
            );
            return;
        }
        out.push_str("<form method=\"post\" action=\"/accounts/add\">");
        hidden_csrf(out, csrf);
        out.push_str("<label for=\"f-user\">Username</label><input type=\"text\" id=\"f-user\" name=\"username\" maxlength=\"32\" required autocapitalize=\"off\" spellcheck=\"false\">\
<p class=\"help\">1 to 32 letters, digits, dots, underscores or dashes. Not radio or allstar-public.</p>\
<fieldset><legend>Secret</legend>\
<label class=\"check\"><input type=\"radio\" name=\"secret_mode\" value=\"generate\" checked>Make a random secret here (recommended)</label>\
<label class=\"check\"><input type=\"radio\" name=\"secret_mode\" value=\"typed\">Use the secret I type</label>\
<label for=\"f-secret\">Secret to use</label><input type=\"password\" id=\"f-secret\" name=\"secret\" autocomplete=\"new-password\" minlength=\"24\" maxlength=\"128\" placeholder=\"Only with \u{201c}Use the secret I type\u{201d}\">\
<p class=\"help\">24 to 128 printable characters, no spaces.</p></fieldset>\
<label class=\"check\"><input type=\"checkbox\" name=\"may_command\">May run DTMF commands (link and unlink nodes)</label>\
<button type=\"submit\">Add account</button></form></section>");
    });
}

fn problem_words(p: asterism_device_config::ClientProblem) -> &'static str {
    use asterism_device_config::ClientProblem as P;
    match p {
        P::Incomplete => "It has a username or a secret, not both.",
        P::BadUsername => "Its username has characters the board cannot use.",
        P::ReservedUsername => "Its username is reserved for node links or web logins.",
        P::SecretLength => "Its secret is not 24 to 128 characters long.",
        P::SecretCharacters => "Its secret has spaces or characters the board cannot use.",
        P::DuplicateUsername => "Another account has the same username.",
    }
}

/// The page after an account was added with a generated secret: the only
/// time that secret is ever shown.
pub fn account_created_page(out: &mut String, c: &Chrome<'_>, username: &str, secret: &str) {
    page(out, c, true, |out| {
        out.push_str("<h1>Account added</h1><div class=\"notice\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{2713}</span> ");
        esc(out, username);
        out.push_str(" was added.</strong> It can log in after the node restarts.</div>\
<section class=\"card\" aria-labelledby=\"h-secret\"><h2 id=\"h-secret\">Its secret</h2>\
<p><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> It will not be shown again.</strong> Enter it in the client now, or copy it somewhere safe.</p><code class=\"secret\" id=\"new-secret\">");
        esc(out, secret);
        out.push_str("</code><div class=\"actions\"><button type=\"button\" data-copy=\"new-secret\" hidden>Copy the secret</button><a class=\"button secondary\" href=\"/accounts\">Done</a></div></section>");
    });
}

/// Asks before revoking an account.
pub fn revoke_confirm_page(out: &mut String, c: &Chrome<'_>, slot: Slot, username: &str) {
    let csrf = c.csrf.unwrap_or("");
    page(out, c, false, |out| {
        out.push_str("<h1>Revoke ");
        esc(out, username);
        out.push_str("?</h1><p>The account and its secret are deleted. It can no longer log in once the node restarts; a client that is connected now stays connected until then.</p><div class=\"actions\"><form method=\"post\" action=\"/accounts/revoke\">");
        hidden_csrf(out, csrf);
        let _ = write!(
            out,
            "<input type=\"hidden\" name=\"slot\" value=\"{}\"><input type=\"hidden\" name=\"confirm\" value=\"1\"><button type=\"submit\">Revoke</button></form><a class=\"button secondary\" href=\"/accounts\">Cancel</a></div>",
            slot.id()
        );
    });
}

/// A short page with a heading and one paragraph.
pub fn message_page(
    out: &mut String,
    c: &Chrome<'_>,
    heading: &str,
    text: &str,
    link: Option<(&str, &str)>,
) {
    page(out, c, false, |out| {
        out.push_str("<h1>");
        esc(out, heading);
        out.push_str("</h1><p>");
        esc(out, text);
        out.push_str("</p>");
        if let Some((href, label)) = link {
            out.push_str("<p><a href=\"");
            esc(out, href);
            out.push_str("\">");
            esc(out, label);
            out.push_str("</a></p>");
        }
    });
}

/// Shown while the node restarts; `app.js` returns to the status page when
/// the node answers again.
pub fn restarting_page(out: &mut String, c: &Chrome<'_>) {
    page(out, c, true, |out| {
        out.push_str("<h1>Restarting</h1><p id=\"restarting\" role=\"status\"><span class=\"sym\" aria-hidden=\"true\">\u{2026}</span> \
The node is restarting. This page returns to the status page when it is back, usually within half a minute.</p>");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping() {
        let mut s = String::new();
        esc(&mut s, "<a href=\"x\">'&'</a>");
        assert_eq!(s, "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
    }
}
