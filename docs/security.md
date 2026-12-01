# Security

What a node exposes and what it protects, as the code stands today. Short on
purpose. To report a vulnerability, see [SECURITY.md](../SECURITY.md).

## What the node exposes

- **One UDP port** for IAX2 (default 4569), to the internet through your
  port forward.
- **A second listener, on your local network only:** the
  [web UI](configuration.md#the-web-ui) on TCP port 80, on by default
  (`webui = "false"` turns it off). It refuses every request that does not
  come from a private or link-local address. There is no shell and no other
  remote management.
- **Outbound only:** HTTPS to the AllStarLink registration and app-auth
  services, and DNS. GitHub (HTTPS, `github.com` and
  `*.githubusercontent.com`) only when an update is asked for, or daily if
  you turn automatic updates on (off by default). See [Updates](updates.md).

## Who can connect

- **Fails closed.** A build with no authentication plugin accepts no inbound
  calls at all.
- **Call tokens** are required on every new call, so a spoofed source address
  cannot open one.
- **Other nodes** are looked up in AllStarLink DNS and must call from the
  address they are registered at (or pass the
  [same-NAT rule](configuration.md#same-nat)).
- **App users** are checked against AllStarLink's own app-auth service.
- **IAX clients** each have their own account: a username, a secret of at
  least 24 characters (`provision` generates random ones) and whether it
  may send link commands. There is no shared or default secret, and
  revoking one account leaves the others alone. See
  [Client accounts](configuration.md#client-accounts).
- **MD5 challenge-response** is the strongest method the protocol offers
  for clients. It is weak by modern standards: someone who captures a
  login can guess short secrets offline. Use long random secrets.
- **Inbound node lists** (`inbound_allow`, `inbound_deny`) limit which
  nodes may link in; deny wins over allow. See
  [Inbound node lists](configuration.md#inbound-node-lists).
- **Password guessing is rate limited**: 5 failed logins from one IPv4
  address or IPv6 /64 within a minute block it for a minute, and other
  sources cannot flush a block. Many sources (a botnet) still get 5 guesses
  a minute each. See [Failed logins](configuration.md#failed-logins).
- **A bad setting fails closed, item by item.** An unusable client account
  is disabled; an unusable inbound list refuses every node link in. The
  node keeps serving everything else and reports the problem. See
  [When a setting is unusable](configuration.md#when-a-setting-is-unusable).
- **Audio is not encrypted.** IAX2 voice crosses the internet in the clear,
  as it does on any AllStarLink node. Amateur radio rules expect that.

## The web UI

- **LAN only.** Requests from public addresses, carrier-grade NAT
  (100.64.0.0/10) and anything else that is not RFC 1918 private or
  link-local are refused before anything else is looked at, so an accidental
  port forward exposes nothing. Requests must also name the board by IP
  address or a local name (`.local`, `.lan`, `.home.arpa`, `.internal`, a
  single label), which stops a web page on the internet from reaching it
  through your browser by DNS rebinding.
- **Bounded request bodies.** A page request's body is read only up to
  8 KiB. A request with a larger body, or one no page handles, is answered
  and its connection closed without reading the body, so a large upload to
  the wrong place cannot keep the web server busy.
- **Plain HTTP.** Traffic on your LAN, including the admin password when you
  log in, is not encrypted: anyone who can watch your Wi-Fi could read it.
  HTTPS is a possible later option.
- **The admin password** starts as `asterism` on every board. Until it is
  changed every page warns, and firmware update and any unsigned-image
  override are unavailable. It is stored as PBKDF2-HMAC-SHA256 with a random
  16-byte salt; the login limit, not the hash, is the defence against
  guessing. Five wrong passwords from one device pause its logins for 10
  minutes; twenty from all devices together pause every login.
- **The hash's cost.** 20 000 iterations. On the board the ESP32-S3's SHA
  accelerator computes it (through ESP-IDF's mbedTLS, shared safely with
  TLS); in pure Rust it took about 2.1 s there, which is why it no longer
  does. The aim is about 250 ms per hash, so a login (one hash, none while
  the password is the default) and a password change (two: check the
  current password, hash the new one) each finish well under a second.
  When the web UI starts, the board checks its accelerated hash against a
  shared test vector and times it: if 20 000 iterations take more than
  300 ms, new passwords get the count that takes about 250 ms (never fewer
  than 5 000), stored in the record; existing records are always checked at
  their own count. The boot log says which. **Measured on an E290:** the
  accelerated hash took 1336 ms for 20 000 iterations, so new passwords
  there use 5 000 iterations (about 330 ms); a password change caused no
  watchdog reset. Fewer iterations make an offline guess at a stolen
  record cheaper; the record is only on the board's flash (readable with
  the board in hand, as NVS is not encrypted yet). Either way the hash runs in
  slices of 256 iterations with a 1 ms sleep between them, so it never
  holds core 0 for more than a few milliseconds and cannot starve other
  tasks or trip the watchdog; the node's audio runs on core 1. The default
  password is recognised by a constant-time comparison, never by hashing.
- **Sessions:** a random 128-bit token in an `HttpOnly`, `SameSite=Strict`
  cookie; at most four at once; each ends after 30 minutes idle or 12 hours.
  Every form carries a CSRF token, and a form posted from another site is
  refused. Changing the password ends every other session.
- **Secrets are write-only.** No page, export or response contains the
  Wi-Fi passphrase, node password, test client secret or admin password.
- **Anyone on your LAN** can read the status page (registration, the
  address AllStarLink sees, links, counters). If you do not trust your LAN,
  turn the web UI off.

## Updates

- **Signed.** A board installs an update only if its manifest is signed
  with the Ed25519 key the running firmware was built with, names this
  board, fits, and its image matches the manifest's SHA-256. A bad image is
  rolled back by itself after a failed self-test. Details:
  [Updates](updates.md).
- **Not Secure Boot.** The signature is checked by the application before
  it switches slots. No eFuses are burned, and anyone with the board and a
  USB cable can still flash any firmware.
- **The development key is public.** A board you build yourself without
  setting `ASTERISM_OTA_PUBKEY_FILE` accepts updates signed with
  `firmware/keys/ota-dev-DO-NOT-USE.pem`, which anyone can use; it warns at
  boot. Build with your own key ([how](updates.md#your-own-key)). Release
  builds embed the release key, and the release workflow fails if an image
  holds the development key.
- **The release key** is a GitHub Actions secret in the `release-signing`
  environment, which needs the maintainer's approval for each run. Only the
  signing job can read it; that job runs OpenSSL and one short script, and
  the key is never printed.
- **The override** lets a logged-in admin (password changed) install an
  unsigned or differently signed image. It trusts the file instead of a
  key: use it only for your own builds. Unattended updates never use it.
- **Locked while the password is the default.** No update from the web UI,
  signed or not, while its admin password is the default.
- **No anti-rollback.** An admin can install an older signed release after
  confirming; nothing stops that, by design (no eFuses).
- **No new calls during an update.** An update starts only when no call or
  link is up, and the node refuses new calls and links (a REJECT saying
  maintenance is in progress) until it ends, 15 minutes at most. Someone
  who can start updates can therefore keep the node unreachable for that
  long, once per update; the web UI needs the admin password for that.

## What is not protected yet

- **Stored settings are not encrypted.** Anyone holding the board can read
  its Wi-Fi passphrase and node password out of flash. Erase a board before
  you give it away. See [#15](https://github.com/pid1/asterism/issues/15).
- **No security review.** Nobody independent has audited this code.

Passwords are never printed by the firmware or the tools, and release images
contain no credentials.
