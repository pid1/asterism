# Update signing keys

| File | What it is |
|---|---|
| `ota-dev-DO-NOT-USE.pem` | The **development** private key. It is public (it is in this repository), so anyone can sign an image with it. Local builds and CI's dry runs use it. |
| `ota-dev-DO-NOT-USE.pub.pem` | Its public key: what a build embeds when `ASTERISM_OTA_PUBKEY_FILE` is not set. A board built with it accepts images anyone can sign, and logs a warning saying so at boot. |
| `ota-release.pub.pem` | The release public key, once the maintainer creates it (see docs/development.md, "Release signing"). Release builds embed it; the release workflow fails if it is missing or if an image holds the development key. Its private half lives only in the `release-signing` GitHub environment. |

Self-builders: make your own pair with `asterism-ota-tool keygen` and build
with `ASTERISM_OTA_PUBKEY_FILE=/path/to/your.pub.pem`. See
docs/security.md, "Signed updates".
