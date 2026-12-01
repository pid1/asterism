# Security

What a node exposes and what it protects, as the code stands today. Short on
purpose. To report a vulnerability, see [SECURITY.md](../SECURITY.md).

## What the node exposes

- **One UDP port** for IAX2 (default 4569). Nothing else listens: there is no
  web page, no shell and no remote management.
- **Outbound only:** HTTPS to the AllStarLink registration and app-auth
  services, and DNS.

## Who can connect

- **Fails closed.** A build with no authentication plugin accepts no inbound
  calls at all.
- **Call tokens** are required on every new call, so a spoofed source address
  cannot open one.
- **Other nodes** are looked up in AllStarLink DNS and must call from the
  address they are registered at (or pass the
  [same-NAT rule](configuration.md#same-nat)).
- **App users** are checked against AllStarLink's own app-auth service.
- **IAX clients** use MD5 challenge-response, the strongest method the
  protocol offers. It is weak by modern standards: someone who captures a
  login can guess short secrets offline. Use long random secrets.
- **Audio is not encrypted.** IAX2 voice crosses the internet in the clear,
  as it does on any AllStarLink node. Amateur radio rules expect that.

## What is not protected yet

- **Stored settings are not encrypted.** Anyone holding the board can read
  its Wi-Fi passphrase and node password out of flash. Erase a board before
  you give it away. See [#15](https://github.com/pid1/asterism/issues/15).
- **No signed updates.** Firmware is installed over USB only. See
  [#14](https://github.com/pid1/asterism/issues/14).
- **No security review.** Nobody independent has audited this code.

Passwords are never printed by the firmware or the tools, and release images
contain no credentials.
