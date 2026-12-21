# Mesh messages read aloud

A Heltec E290 has a LoRa radio beside its Wi-Fi. With the mesh listener on,
it receives one [MeshCore](https://github.com/meshcore-dev/MeshCore) channel
and reads its messages, in an [ElevenLabs](https://elevenlabs.io) voice, to
the clients connected to the node.

It **only listens**. The LoRa driver has no command that transmits, and
nothing you say on the node goes to the mesh.

Off by default, twice: it needs a build with `--features mesh`, and the
`mesh` setting. Releases don't include it. Meshtastic is planned
([#40](https://github.com/pid1/asterism/issues/40)); the radio can listen to
one network at a time.

## Before you turn it on

- **Linked nodes never hear it.** Messages play only to clients and speakers
  on this node, even with `announce_mode = "all"`, because a linked node may be
  on the air. **Don't connect a client that feeds a transmitter.** Repeating
  other people's messages from a non-amateur network over amateur radio raises
  third-party traffic and content questions that this project doesn't answer.
- **Strangers can make your node talk.** The key of the `Public` channel is
  published, and a `#name` channel's key comes from its name. Anyone in range
  can write anything there, under any name. For words you can trust, use a
  private channel.
- **ElevenLabs gets the text** of every message read out, and the sender's
  name, and charges your account. Nothing is sent while no client is
  connected.
- **The API key and the channel key are stored like the Wi-Fi passphrase**:
  readable by anyone holding the board, unless you
  [harden it](security.md#hardening). Give the API key only the Text to
  Speech permission, and a credit limit.

## Setting it up

1. Attach the LoRa antenna.
2. Build and flash: `flash e290 --features display,mesh`.
3. In the web UI, open **Settings**, **Mesh messages**, fill in the channel and
   the ElevenLabs key, tick **Read mesh messages aloud**, save and restart. Or
   use the same names in `firmware/secrets.toml` with `provision`.

| Setting | What it is |
|---|---|
| `mesh` | On or off. Default off |
| `mesh_channel` | `Public`, a `#name` channel, or the name you gave a private channel |
| `mesh_key` | A private channel's key, in hex or base64 as the MeshCore app shows it. Leave it empty for the others |
| `mesh_radio` | `MHz,kHz,spreading factor,coding rate`. Empty: `910.525,62.5,7,5`, MeshCore's preset for the USA and Canada. Must match your mesh |
| `tts_key` | Your ElevenLabs API key |
| `tts_voice` | An ElevenLabs voice ID. Empty: "Bill" |

From a program, `nodectl set mesh=true mesh_channel=#example` changes the
settings that aren't secret, and `nodectl restart` applies them. The two keys
are write-only: set them in the web UI or with `provision`, never on a command
line. `nodectl status`, the status page and `mesh` in `/status.json` say what
the listener is doing.

## What is read out

"Mesh message. *Sender* says: *text*", when nobody has been talking for a
second. If someone keys up, it stops and is not repeated.

| Limit | Value |
|---|---|
| Between two messages | At least 15 s |
| Waiting at once | 3; the oldest gives way, and none waits over 2 minutes |
| Age, by the sender's clock | At most 10 minutes, once the node knows the time |
| Length | 200 characters, then 30 s of speech |
| Characters a day | 5 000 |

Copies of a message that arrive by other paths are dropped. Web addresses are
read as "a link", and emoji and symbols are left out.

If ElevenLabs can't be reached, is refused or takes over 15 seconds, you hear
two short beeps, and the status says why. Because it waits for quiet, a message
that can't start within 15 seconds of being ready is dropped.

## What the status means

- **noise**: the signal strength when nobody is sending, usually -90 to -125
  dBm. Well outside that points at the antenna or the radio.
- **packets**: everything heard with these radio settings, on any channel.
  Zero for a long time on a busy mesh means the radio settings or the antenna
  are wrong.
- **messages**: those on your channel. Packets but no messages means the
  channel name or key is wrong, or nobody has written there.

Logs never hold a message's text, its sender or a key. A private channel's
name isn't shown on the status page, which needs no login.

## Tested

On a host: the decoder against packets made by a separate encoder and MeshCore's
documented `#test` key; every single-bit change to a packet is refused; the
limits above; that speech never reaches a linked node; and that the radio driver
sends no command that transmits.

On an E290 with its screen on (2026-12-21), with a MeshCore companion node
(firmware 1.14.0) in the same house sending on a `#name` channel:

- its advert was received and ignored, and both of its two channel messages
  were received, decoded and read out;
- ElevenLabs answered in 0.7 and 0.9 s with 5.5 and 7.2 s of speech; a client
  heard the first of it 2.2 s after the sender was asked to send, with no gaps,
  and a person heard it in Pocket Shack;
- no 20 ms tick was late (worst 1.5 ms), and internal RAM peaked at 217 KiB used
  (114 KiB free). The speech thread had 8 KB of its 12 KB stack to spare.

**Not tested yet:** `Public` and private channels over the air, a message relayed
by a repeater, a weak signal, the beeps when ElevenLabs fails, and hours of
running on a busy mesh.
