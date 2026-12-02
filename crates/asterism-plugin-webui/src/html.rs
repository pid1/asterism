//! HTML pages. Plain server-rendered HTML; every value is escaped. Status
//! is always a symbol and a word; the pages show state, never age.

use alloc::string::String;
use core::fmt::Write as _;

use crate::settings::{Field, Kind, Problem, SecretState, Section, Settings, FIELDS};
use crate::status::{Link, LinkKind, Registration, StatusView};
use crate::UpdateGate;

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
///
/// EXTENSION POINT (issue #27, client accounts): the client accounts page
/// adds its entry here, between Settings and Password, and its routes in
/// `WebUi::route_admin` (look for the same marker). Its secrets follow the
/// same rule as the settings page: write-only, shown as set or not set.
const ADMIN_NAV: [(&str, &str, Nav); 4] = [
    ("/", "Status", Nav::Status),
    ("/settings", "Settings", Nav::Settings),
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

/// The open status page.
pub fn status_page(out: &mut String, c: &Chrome<'_>, v: &StatusView) {
    page(out, c, true, |out| {
        out.push_str("<h1>Status</h1><p id=\"live-note\" class=\"errors\" role=\"status\" hidden>\
<span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> Not updating: the node did not answer. This page will catch up when it does.</p>\
<div id=\"live\">");
        status_fragment(out, v);
        out.push_str("</div>");
        if c.csrf.is_none() {
            out.push_str("<p><a href=\"/login\">Log in</a> to change settings.</p>");
        }
    });
}

/// The part of the status page that refreshes itself.
pub fn status_fragment(out: &mut String, v: &StatusView) {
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
    let _ = write!(
        out,
        "</dd><dt>IAX2 port</dt><dd>{}</dd></dl></section>",
        v.iax_port
    );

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
    out.push_str("</span></li>");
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
A wrong Wi-Fi setting takes the node off the network, and then only <code>provision</code> over USB can fix it.</p>\
<p>Saving writes to flash, which pauses the node for a moment, so the board saves only while no call or link is up.</p>\
<form method=\"post\" action=\"/settings\">");
        hidden_csrf(out, csrf);
        for section in Section::ALL {
            out.push_str("<fieldset><legend>");
            out.push_str(section.title());
            out.push_str("</legend>");
            for f in FIELDS.iter().filter(|f| f.section == section) {
                field_html(out, f, s);
            }
            out.push_str("</fieldset>");
        }
        out.push_str("<button type=\"submit\">Save settings</button></form>");

        out.push_str("<section class=\"card\" aria-labelledby=\"h-export\"><h2 id=\"h-export\">Export and import</h2>\
<p>The export holds every setting except the secrets (Wi-Fi passphrase, node password, test client secret), which stay as they are on import.</p>\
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

fn field_html(out: &mut String, f: &Field, s: &Settings) {
    let id = |out: &mut String| {
        out.push_str("f-");
        out.push_str(f.name);
    };
    match f.kind {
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

/// The firmware page: today only the gate, as firmware update arrives with
/// the OTA work.
pub fn firmware_page(out: &mut String, c: &Chrome<'_>, gate: UpdateGate) {
    page(out, c, false, |out| {
        out.push_str("<h1>Firmware</h1><section class=\"card\"><dl class=\"facts\"><dt>Running</dt><dd>Asterism ");
        esc(out, c.version);
        out.push_str("</dd><dt>Board</dt><dd>");
        esc(out, c.board);
        out.push_str("</dd></dl></section>");
        match gate {
            UpdateGate::DefaultPassword => out.push_str("<div class=\"banner\" role=\"status\"><strong><span class=\"sym\" aria-hidden=\"true\">\u{26a0}</span> Firmware updates need the admin password changed first.</strong> \
While the password is the default, firmware cannot be updated from this page. <a href=\"/password\">Change the admin password</a></div>"),
            UpdateGate::Allowed => out.push_str("<p>Updating the firmware from this page is not available in this version yet. Use <code>flash</code> over USB.</p>"),
        }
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
