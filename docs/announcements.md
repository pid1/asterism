# Announcements: tones, CW and your own voice clips

Asterism tells you what it did as audio: `*70` status, and node links
coming up, going down or failing (behaviour, audience and settings:
[Configuration: Announcements](configuration.md#announcements)).

**Asterism ships no voice audio.** Out of the box every board and
`asterism-host` announce with **tones and CW** (20 WPM, 800 Hz, peaking
12 dB below full scale). To hear words instead you build a *phrase bank*
yourself from the AllStarLink sound files on your own ASL3 node (the same
recordings your ASL3 node plays, copied from it and packed on your machine)
and write it to your board.

The bank is for your own node. Do not commit it, or the clips
it is made from, to Asterism or redistribute them with it.

A phrase bank holds one clip per phrase in
`crates/asterism-plugin-announce/phrases.txt` (digits, "node",
"connected", "disconnected", "connection failed", "linked to", "no links",
"monitor", "transceive"). An announcement is spoken only if the bank has
every phrase it needs; otherwise that announcement is tones and CW (never a
mix). Speech is never louder than the tones: every clip's peak is kept at
or below -12 dBFS.

## Building a bank from your ASL3 node's sounds

The `asl3-asterisk` package installs them in
`/usr/share/asterisk/sounds/en/` (`digits/`, `letters/`, `rpt/`). Their
licence is not stated by that package, which is why Asterism does not
include them: you copy them from your own node.

1. Copy the directory from your node (read-only; any user can read it, no
   `sudo`), into the git-ignored `target/` of your checkout:

   ```sh
   rsync -a --delete <you>@<your-asl3-node>:/usr/share/asterisk/sounds/en/ target/asl-sounds/en/
   # or: scp -r <you>@<your-asl3-node>:/usr/share/asterisk/sounds/en target/asl-sounds/
   ```

2. Build the bank (in `devenv shell`):

   ```sh
   build-phrases --from-asl target/asl-sounds/en
   ```

   It writes `target/phrases-asl.bin` and prints which file it used for
   each phrase and which phrases have none. `--listen file.wav` also writes
   a status announcement and every clip to listen to.

3. Write it to the board: `flash-phrases target/phrases-asl.bin`. After the
   board restarts, its boot log says ``phrase bank in flash partition
   `phrases`: version 1, 17 clips, … CRC ok``. (Not on the Adafruit MagTag:
   its 4 MB layout has no `phrases` partition, so it stays on tones and CW.)

`build-phrases` decodes raw μ-law (`.ulaw`, and `.pcm`, which holds μ-law
too) and GSM 06.10 (`.gsm`, through ffmpeg, which devenv provides; without
devenv install ffmpeg, then run `python firmware/tools/build_phrases.py
--from-asl …`). It sets each clip's voiced level to -20 dBFS RMS unless that
would push a peak above -12 dBFS (the AllStar recordings are loud, so in
practice their peaks are brought down to -12 dBFS), and trims silence to
20 ms at each end.

Which file each phrase comes from (checked against ASL3 as installed on
the reference VM, December 2026):

| Phrase | AllStar file | Note |
|---|---|---|
| zero to nine | `digits/0.ulaw` … `digits/9.ulaw` | |
| node | `rpt/node.gsm` | |
| connected | `rpt/connected.gsm` | |
| disconnected | `rpt/remote_disc.gsm` | Says "disconnected" |
| connection failed | `rpt/connection_failed.gsm` | |
| linked to | `rpt/connected-to.gsm` | Says "connected to": a status report is "node 1 2 3 4 5 6, connected to, node 1 9 9 8 transceive" |
| no links | none | A status report with no links is CW (`NIL`) |
| monitor | `rpt/monitor.ulaw` | |
| transceive | `rpt/transceive.ulaw` | |

With the reference VM's files the bank is 17 clips, 98,666 bytes: 38 % of
the 256 KiB `phrases` partition.

## Taking it off again

`flash-phrases --erase` erases the partition: the node goes back to tones
and CW. Firmware updates never touch the partition, so a bank stays until
you erase or replace it.

## On asterism-host

Set `phrase_bank` in `[announce]` to the bank file (for example
`target/phrases-asl.bin`); without it the host uses tones and CW.
