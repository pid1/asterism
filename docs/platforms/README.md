# Platforms

A platform is **supported** when CI builds its firmware on every pull request,
the conformance harness passes on that hardware, and it has a page here.
Anything short of all three is a candidate.

| Platform | Status | Page |
|---|---|---|
| Heltec Vision Master E290 (ESP32-S3R8) | Reference board. Runs as a registered node on real hardware: client calls, bridge, HTTPS registration; no node links yet | [heltec-e290.md](heltec-e290.md) |
| ESP32-S3, generic (16 MB flash, 8 MB octal PSRAM) | Builds in CI; hardware verification pending. The release build | [esp32-s3-generic.md](esp32-s3-generic.md) |
| Host (Linux, macOS) | For CI and the conformance harness, not a deployment target | [Development](../development.md) |
| RP2350 / Pico 2 W, STM32 + Ethernet, nRF | Candidates, not committed | |

No platform is fully supported yet. The conformance harness's implemented
scenarios (TOK-02, CLI-01, HAR-CALL-01) pass against the E290 over a LAN, but
most of the catalog is still planned.
