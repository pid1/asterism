# Speech corpus for AUD-01

Four sentences by four speakers from the CMU ARCTIC databases
(<http://www.festvox.org/cmu_arctic/>), Copyright (c) 2003 Carnegie Mellon
University, whose terms ([COPYING](COPYING)) allow use, modification and
redistribution for any purpose.

**Modified from the originals:** resampled from 16 kHz to 8 kHz and scaled to a
peak of 12000 (−8.7 dBFS). 16-bit mono WAV.

| File | Speaker | Sentence |
|---|---|---|
| `bdl_a0001.wav` | bdl, male | Author of the danger trail, Philip Steels, etc. |
| `slt_a0002.wav` | slt, female | Not at this particular case, Tom, apologized Whittemore. |
| `rms_a0003.wav` | rms, male | For the twentieth time that evening the two men shook hands. |
| `clb_a0004.wav` | clb, female | Lord, but I'm glad to see you again, Phil. |

These are the only recorded voices in the repository. Asterism itself ships no
voice audio, and AllStar sound files must never be added
([Announcements](../../docs/announcements.md)). `test_audio.py` checks the
files' SHA-256.
