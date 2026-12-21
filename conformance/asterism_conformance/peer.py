"""Scripted IAX2 peer (asyncio UDP) that can play the client or the server role.

Behaviour is an independent reading of RFC 5456 plus Digium's public
"IAX2 Security" document (call tokens). Where the RFC is ambiguous, the choice
made here is noted inline with the tag ``AMBIGUITY`` and listed in README.md.

Usage from Python::

    async with ScriptedPeer(name="client") as peer:
        call, result = await peer.call(("127.0.0.1", 4569),
                                       CallOptions(username="demo-user", secret="s3cret"))
        await call.wait_answered()
        await call.send_tone(1000, 2.0)
        await call.hangup()

CLI: ``python -m asterism_conformance.peer {server,client} --help``.
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import hmac
import math
import os
import random
import secrets
import socket
import struct
import sys
import time
import wave
from collections import Counter, deque
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

from .iax2 import (
    IAX_DEFAULT_PORT,
    IE,
    SAMPLES_PER_FRAME,
    AuthMethod,
    CauseCode,
    ControlSubclass,
    FrameError,
    FrameType,
    FullFrame,
    IaxSubclass,
    InfoElements,
    MediaFormat,
    MetaFrame,
    MiniFrame,
    decode_frame,
    md5_matches,
    md5_response,
    tone_samples,
    ulaw_decode,
    ulaw_encode,
)
from .trace import Addr, Trace

DropHook = Callable[[str, bytes, Any], bool]
# (direction "rx"/"tx", raw bytes, decoded frame or None) -> extra delay in seconds (0 = none).
DelayHook = Callable[[str, bytes, Any], float]

LIVE_STATES = frozenset({"linked", "up"})
DEAD_STATES = frozenset({"down"})


# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------


@dataclass
class Timing:
    """Reliability timers.

    RFC 5456 7.2.1: the retransmit timer starts at twice the RTT measured by
    the last PING/PONG and backs off exponentially to a 10 s ceiling.
    Section 7: default retry limit 4, after which the call is torn down with no
    further interaction.

    AMBIGUITY: no initial RTO is given before any PING/PONG; we use
    ``initial_rto`` (0.5 s) and never go below ``min_rto`` (on loopback 2*RTT
    would be well under a millisecond).
    """

    initial_rto: float = 0.5
    min_rto: float = 0.1
    max_rto: float = 10.0
    max_retries: int = 4
    tick: float = 0.01
    linger: float = 5.0  # how long a destroyed call keeps answering INVAL / re-ACKing
    vnak_interval: float = 0.5  # rate limit for VNAKs we send


@dataclass
class CallOptions:
    """Client-side knobs. Defaults model a well-behaved IAX2 client."""

    called_number: str = "123456"
    calling_number: str | None = None
    calling_name: str | None = None
    called_context: str | None = None
    username: str | None = None
    secret: str | None = None
    capability: int = MediaFormat.ULAW
    format: int = MediaFormat.ULAW
    #: "normal": NEW with empty CALLTOKEN IE, then NEW with the token.
    #: "omit": NEW without any CALLTOKEN IE (misbehaviour).
    #: "empty_only": send the empty-IE NEW and stop when CALLTOKEN arrives.
    #: "override": first NEW already carries ``token_override`` (stale/foreign/garbage token).
    token_mode: str = "normal"
    token_override: bytes | None = None
    #: Debug knob: start the call clock here instead of 0 (lets tests cross the
    #: 16-bit mini-frame wrap in about a second). Violates "NEW starts at 0".
    initial_ts_ms: int = 0
    #: Send a full VOICE frame whenever the voice timestamp crosses a multiple
    #: of this. AMBIGUITY: RFC 5456 6.10 says every multiple of 32768, 8.1.2 says
    #: at the 16-bit wrap (65536). Default is the wrap; set 0x8000 for the other reading.
    full_voice_interval: int = 0x10000
    #: Frame type used for DTMF begin in "begin_end" mode (0x0C as seen from ASL3, see iax2.FrameType).
    dtmf_begin_frametype: int = FrameType.DTMF_BEGIN
    extra_ies: list[tuple[int, bytes]] = field(default_factory=list)


@dataclass
class ServerConfig:
    """Behaviour of the SERVER role (an "ASL-like" stand-in)."""

    require_calltoken: bool = True
    token_lifetime: float = 10.0  # Digium doc 4.1: Asterisk hard-codes 10 s
    #: "md5": every caller must pass MD5 for a user in ``users``.
    #: "open": callers naming a user in ``users`` must pass MD5, others are accepted.
    #: "none": no auth plugin: every NEW that passes the token check is rejected (fail closed).
    auth: str = "md5"
    users: dict[str, str] = field(default_factory=dict)
    numbers: set[str] | None = None  # accepted called numbers (None = any)
    #: "ringing_answer" | "answer_ringing" | "answer" | "none"
    answer: str = "ringing_answer"
    ring_delay: float = 0.05
    media: str = "echo"  # "echo" | "tone" | "silence" | "none"
    tone_hz: float = 1000.0
    record_dir: Path | None = None
    #: Source call number of stateless replies (CALLTOKEN, REJECT). The
    #: Digium call-token document says 0; ASL3 and Asterism send 1
    #: (reference/asl3/FINDINGS.md). Clients must ignore it either way.
    stateless_src_call: int = 0


@dataclass
class ConnectResult:
    outcome: str  # accepted | rejected | hangup | calltoken | timeout | failed
    cause: str | None = None
    causecode: int | None = None
    authreq: bool = False
    token: bytes | None = None
    detail: str = ""

    @property
    def accepted(self) -> bool:
        return self.outcome == "accepted"


@dataclass
class _Pending:
    frame: FullFrame
    due: float
    rto: float
    retries: int = 0
    first_sent: float = 0.0


# ---------------------------------------------------------------------------
# Call leg
# ---------------------------------------------------------------------------


class Call:
    """One call leg with full-frame reliability (oseqno/iseqno, ACK, retransmit)."""

    def __init__(self, peer: "ScriptedPeer", local_callno: int, addr: Addr, role: str, opts: CallOptions | None = None):
        self.peer = peer
        self.loop = asyncio.get_running_loop()
        self.local_callno = local_callno
        self.remote_callno = 0
        self.addr = addr
        self.role = role
        self.opts = opts or CallOptions()
        self.state = "init"
        self.end_reason: str | None = None
        self.ended_at: float | None = None
        self.result: ConnectResult | None = None
        self.cause: str | None = None
        self.causecode: int | None = None

        # reliability
        self.oseqno = 0
        self.iseqno = 0
        self.outstanding: dict[int, _Pending] = {}
        self.rto = peer.timing.initial_rto
        self._t0 = self.loop.time()
        self._ts_base = self.opts.initial_ts_ms
        self._last_tx_ts = -1
        self._last_rx_ts: int | None = None
        self._last_vnak = -1e9

        # what we received
        self.rx_frames: list[FullFrame] = []  # every full frame for this call, in arrival order
        self.received: list[FullFrame] = []  # in-order frames that were processed (no ACKs)
        self.stats: Counter[str] = Counter()
        self.anomalies: list[str] = []

        # call progress
        self.token: bytes | None = None
        self.token_rounds = 0
        self.authreq_seen = False
        self.challenge: str | None = None
        self.username: str | None = None
        self.called_number: str | None = None
        self.new_ies: InfoElements | None = None
        self.format: int | None = None
        self.ringing = False
        self.answered = False
        self.control_events: list[str] = []

        # liveness
        self._pings: dict[int, float] = {}
        self._pongs: dict[int, float] = {}
        self._lagrqs: dict[int, float] = {}
        self._lagrps: dict[int, int] = {}
        self.rtt: float | None = None
        self.lag_ms: int | None = None

        # media
        self.rx_format: int | None = None
        self.rx_audio: list[tuple[int, bytes]] = []
        #: Loop time each entry of rx_audio arrived.
        self.rx_audio_at: list[float] = []
        self._rx_voice_ref: int | None = None
        self.rx_ts_wraps = 0
        self.rx_dtmf: list[tuple[str, str]] = []  # (kind, digit)
        self.rx_text: list[str] = []
        self.tx_voice_last_ts: int | None = None
        self._tx_voice_fmt: int | None = None
        self._voice_next: int | None = None
        self.tx_voice_full_ts: list[int] = []
        self.on_voice: Callable[["Call", bytes], None] | None = None
        self.quelched = False

        self._evt = asyncio.Event()
        self.down_event = asyncio.Event()
        self._tasks: set[asyncio.Task] = set()

    # -- small utilities ----------------------------------------------------

    def __repr__(self) -> str:
        return f"<Call {self.role} local={self.local_callno} remote={self.remote_callno} {self.state}>"

    def _changed(self) -> None:
        self._evt.set()
        self._evt = asyncio.Event()

    async def wait_until(self, pred: Callable[[], bool], timeout: float) -> bool:
        deadline = self.loop.time() + timeout
        while not pred():
            remaining = deadline - self.loop.time()
            if remaining <= 0:
                return False
            evt = self._evt
            try:
                await asyncio.wait_for(evt.wait(), remaining)
            except asyncio.TimeoutError:
                return pred()
        return True

    def _spawn(self, coro) -> asyncio.Task:
        t = self.loop.create_task(coro)
        self._tasks.add(t)
        t.add_done_callback(self._tasks.discard)
        return t

    def ts_now(self) -> int:
        return self._ts_base + int((self.loop.time() - self._t0) * 1000)

    def _next_ts(self) -> int:
        """Timestamps of frames we originate are strictly increasing, so ACKs
        (which echo the timestamp, RFC 6.9.1) identify a single frame."""
        t = self.ts_now()
        if t <= self._last_tx_ts:
            t = self._last_tx_ts + 1
        self._last_tx_ts = t
        return t

    def event(self, kind: str, **fields: Any) -> None:
        self.peer.trace.event(kind, peer=self.peer.name, call=self.local_callno, **fields)

    @property
    def is_live(self) -> bool:
        return self.state in LIVE_STATES

    @property
    def is_down(self) -> bool:
        return self.state in DEAD_STATES

    # -- transmit -------------------------------------------------------------

    def send_full(
        self,
        frametype: int,
        subclass: int,
        payload: bytes = b"",
        *,
        ts: int | None = None,
        reliable: bool = True,
        increment: bool = True,
        dst: int | None = None,
    ) -> FullFrame:
        if ts is None:
            ts = self._next_ts()
        f = FullFrame(
            src_call=self.local_callno,
            dst_call=self.remote_callno if dst is None else dst,
            timestamp=ts,
            oseqno=self.oseqno,
            iseqno=self.iseqno,
            frametype=frametype,
            subclass=subclass,
            payload=payload,
        )
        if increment:
            self.oseqno = (self.oseqno + 1) & 0xFF
        if reliable:
            now = self.loop.time()
            self.outstanding[f.oseqno] = _Pending(f, due=now + self.rto, rto=self.rto, first_sent=now)
        self.stats["tx_full"] += 1
        self.peer._transmit(f.encode(), self.addr)
        return f

    def send_iax(self, subclass: int, ies: InfoElements | None = None, **kw) -> FullFrame:
        return self.send_full(FrameType.IAX, subclass, ies.encode() if ies else b"", **kw)

    def _send_ack(self, f: FullFrame) -> None:
        # RFC 6.9.1: ACK does not change sequence counters and echoes the timestamp.
        self.send_full(FrameType.IAX, IaxSubclass.ACK, ts=f.timestamp, reliable=False, increment=False)

    def _send_vnak(self) -> None:
        now = self.loop.time()
        if now - self._last_vnak < self.peer.timing.vnak_interval:
            return
        self._last_vnak = now
        self.stats["tx_vnak"] += 1
        self.send_full(FrameType.IAX, IaxSubclass.VNAK, reliable=False, increment=False)

    def _tick(self, now: float) -> None:
        if not self.outstanding:
            return
        timing = self.peer.timing
        for seq, p in sorted(self.outstanding.items(), key=lambda kv: kv[1].first_sent):
            if p.due > now or seq not in self.outstanding:
                continue
            if p.retries >= timing.max_retries:
                # RFC section 7: tear down without further interaction on this leg.
                self.event("retransmit_limit", frame=p.frame.name, oseq=seq)
                self._destroy(f"retransmit limit exceeded for {p.frame.name}", notify_result="failed")
                return
            p.retries += 1
            p.rto = min(p.rto * 2, timing.max_rto)
            p.due = now + p.rto
            p.frame.retransmit = True
            # AMBIGUITY: RFC does not say whether a retransmission refreshes
            # iseqno. We refresh it (it only ever acknowledges more).
            p.frame.iseqno = self.iseqno
            self.stats["tx_retransmit"] += 1
            self.peer._transmit(p.frame.encode(), self.addr)

    def _ack_through(self, iseqno: int) -> None:
        """A received iseqno acknowledges every frame we sent below it (RFC 7)."""
        for seq in list(self.outstanding):
            if ((seq - iseqno) & 0xFF) >= 0x80:
                del self.outstanding[seq]

    def _ack_ts(self, ts: int) -> None:
        for seq, p in list(self.outstanding.items()):
            if p.frame.timestamp == ts:
                del self.outstanding[seq]

    def _retransmit_from(self, iseqno: int) -> None:
        """VNAK: resend everything the peer has not received (RFC 6.9.3).

        AMBIGUITY: the RFC says frames "with a higher sequence number than the
        VNAK message's iseqno"; since iseqno is the *next expected* number, the
        frame equal to it is also missing, so we resend seq >= iseqno.
        """
        for seq, p in sorted(self.outstanding.items(), key=lambda kv: (kv[0] - iseqno) & 0xFF):
            if ((seq - iseqno) & 0xFF) < 0x80:
                p.frame.retransmit = True
                p.frame.iseqno = self.iseqno
                self.stats["tx_retransmit_vnak"] += 1
                self.peer._transmit(p.frame.encode(), self.addr)

    # -- receive ----------------------------------------------------------------

    def on_full(self, f: FullFrame) -> None:
        self.rx_frames.append(f)
        self.stats["rx_full"] += 1
        if f.retransmit:
            self.stats["rx_retransmitted"] += 1
        # Learn the remote call number from the call's first real frame, never
        # from a stateless CALLTOKEN: its source call number means nothing
        # (Digium call-token document; ASL3 and Asterism send 1). A duplicate
        # CALLTOKEN (the answer to a retransmitted empty NEW) can arrive just
        # after _send_new() has reset remote_callno; taking its number sent
        # the AUTHREP to call 1, which the server answers with INVAL (#58).
        if self.remote_callno == 0 and f.src_call != 0 and not f.is_iax(IaxSubclass.CALLTOKEN):
            self.remote_callno = f.src_call
            self.peer._index_remote(self)

        self._ack_through(f.iseqno)

        if f.is_iax(IaxSubclass.ACK):
            self._ack_ts(f.timestamp)
            self._changed()
            return
        if f.is_iax(IaxSubclass.INVAL):
            if not self.is_down:
                self.event("inval_received")
                self._destroy("INVAL received", notify_result="failed")
            return
        if f.is_iax(IaxSubclass.VNAK):
            self.stats["rx_vnak"] += 1
            self._retransmit_from(f.iseqno)
            return
        if f.is_iax(IaxSubclass.TXCNT, IaxSubclass.TXACC):
            return  # transfers not implemented; these don't touch sequencing
        if f.is_iax(IaxSubclass.CALLTOKEN):
            # Sent statelessly with source call 0; not part of the sequence space.
            self.received.append(f)
            self._on_calltoken(f)
            self._changed()
            return

        d = (f.oseqno - self.iseqno) & 0xFF
        if d != 0:
            if d >= 0x80:
                self.stats["rx_duplicate"] += 1
                self._send_ack(f)  # our earlier ACK may have been lost
            else:
                self.stats["rx_gap"] += 1
                self.event("sequence_gap", expected=self.iseqno, got=f.oseqno, frame=f.name)
                self._send_vnak()
            return
        self.iseqno = (self.iseqno + 1) & 0xFF
        self._check_ts_order(f)

        if self.is_down:
            # RFC 6.2.5: after HANGUP, messages on the leg are answered with INVAL.
            if f.is_iax(IaxSubclass.HANGUP):
                self._send_ack(f)
            else:
                self.send_full(FrameType.IAX, IaxSubclass.INVAL, ts=f.timestamp, reliable=False, increment=False)
            return
        if self.state == "closing" and f.is_iax(IaxSubclass.HANGUP, IaxSubclass.REJECT):
            self._send_ack(f)
            self._destroy("hangup crossed", notify_result="hangup")
            return

        self.received.append(f)
        try:
            self._dispatch(f)
        finally:
            self._changed()

    def _check_ts_order(self, f: FullFrame) -> None:
        # RFC 7: timestamps MUST be in order. Frames that echo a timestamp
        # (PONG, LAGRP) and stateless frames are excluded. We record anomalies
        # instead of dropping, so conformance reports can flag them.
        if f.is_iax(IaxSubclass.PONG, IaxSubclass.LAGRP) or f.src_call == 0:
            return
        if self._last_rx_ts is not None and f.timestamp < self._last_rx_ts and f.frametype != FrameType.VOICE:
            self.anomalies.append(f"timestamp went backwards: {self._last_rx_ts} -> {f.timestamp} ({f.name})")
            self.stats["rx_ts_backwards"] += 1
        if f.frametype != FrameType.VOICE:
            self._last_rx_ts = max(self._last_rx_ts or 0, f.timestamp)

    def _dispatch(self, f: FullFrame) -> None:
        ft = f.frametype
        if ft == FrameType.IAX:
            self._dispatch_iax(f)
        elif ft == FrameType.CONTROL:
            self._send_ack(f)
            self._on_control(f)
        elif ft == FrameType.VOICE:
            self._send_ack(f)  # RFC 6.10: media full frames are ACKed
            self.rx_format = f.subclass
            ref = self._rx_voice_ref
            if ref is None or f.timestamp > ref or ref - f.timestamp > 0x8000:
                self._rx_voice_ref = f.timestamp
            self._rx_voice(f.timestamp, f.payload)
        elif ft == FrameType.DTMF:
            self._send_ack(f)
            self.rx_dtmf.append(("dtmf", chr(f.subclass) if f.subclass < 128 else "?"))
        elif ft == self.opts.dtmf_begin_frametype:
            self._send_ack(f)
            self.rx_dtmf.append(("begin", chr(f.subclass) if f.subclass < 128 else "?"))
        elif ft == FrameType.TEXT:
            self._send_ack(f)
            self.rx_text.append(f.payload.decode("utf-8", errors="replace").rstrip("\x00"))
        else:
            self._send_ack(f)

    def _dispatch_iax(self, f: FullFrame) -> None:
        try:
            ies = f.ies
        except FrameError as e:
            self.anomalies.append(f"malformed IEs in {f.name}: {e}")
            self._send_ack(f)
            return
        s = f.subclass
        if s == IaxSubclass.NEW:
            if self.role == "server" and self.peer.server_logic:
                self.peer.server_logic.on_new(self, f, ies)
            else:
                self._send_ack(f)
        elif s == IaxSubclass.AUTHREQ:
            self._on_authreq(f, ies)
        elif s == IaxSubclass.AUTHREP:
            self._send_ack(f)
            if self.role == "server" and self.peer.server_logic:
                self.peer.server_logic.on_authrep(self, f, ies)
        elif s == IaxSubclass.ACCEPT:
            self._send_ack(f)
            # RFC 6.2.3: an ACCEPT for a call already started MUST be ignored.
            if self.role == "client" and self.state in ("token_wait", "waiting", "auth"):
                self.format = ies.get_int(IE.FORMAT)
                self.state = "linked"
                self.event("accepted", format=self.format)
                self._set_result(ConnectResult("accepted", authreq=self.authreq_seen, token=self.token))
        elif s == IaxSubclass.REJECT:
            self._send_ack(f)
            self.cause = ies.get_str(IE.CAUSE)
            self.causecode = ies.get_int(IE.CAUSECODE)
            self._destroy("rejected", notify_result="rejected")
        elif s == IaxSubclass.HANGUP:
            self._send_ack(f)
            self.cause = ies.get_str(IE.CAUSE)
            self.causecode = ies.get_int(IE.CAUSECODE)
            self._destroy("remote hangup", notify_result="hangup")
        elif s in (IaxSubclass.PING, IaxSubclass.POKE):
            # PONG echoes the PING timestamp (RFC 9.1) and needs an ACK (6.7.3).
            self.send_full(FrameType.IAX, IaxSubclass.PONG, ts=f.timestamp)
        elif s == IaxSubclass.PONG:
            self._send_ack(f)
            sent = self._pings.pop(f.timestamp, None)
            if sent is not None:
                rtt = self.loop.time() - sent
                self._pongs[f.timestamp] = rtt
                self.rtt = rtt
                t = self.peer.timing
                self.rto = min(max(2 * rtt, t.min_rto), t.max_rto)
        elif s == IaxSubclass.LAGRQ:
            self.send_full(FrameType.IAX, IaxSubclass.LAGRP, ts=f.timestamp)
        elif s == IaxSubclass.LAGRP:
            self._send_ack(f)
            sent = self._lagrqs.pop(f.timestamp, None)
            if sent is not None:
                # Same as comparing the LAGRQ timestamp with "now" on the call
                # clock (RFC 6.7.4), but immune to our +1 ms ordering bumps.
                lag = round((self.loop.time() - sent) * 1000)
                self._lagrps[f.timestamp] = lag
                self.lag_ms = lag
        elif s == IaxSubclass.QUELCH:
            self._send_ack(f)
            self.quelched = True
        elif s == IaxSubclass.UNQUELCH:
            self._send_ack(f)
            self.quelched = False
        elif s == IaxSubclass.UNSUPPORT:
            self._send_ack(f)
            self.anomalies.append(f"peer sent UNSUPPORT for {ies.get_int(IE.IAX_UNKNOWN)}")
        else:
            self._send_ack(f)
            unk = InfoElements().add_u8(IE.IAX_UNKNOWN, s & 0xFF)
            self.send_iax(IaxSubclass.UNSUPPORT, unk)

    def _on_control(self, f: FullFrame) -> None:
        try:
            name = ControlSubclass(f.subclass).name
        except ValueError:
            name = f"0x{f.subclass:02x}"
        self.control_events.append(name)
        if f.subclass == ControlSubclass.RINGING:
            self.ringing = True
        elif f.subclass == ControlSubclass.ANSWER:
            self.answered = True
            if self.state == "linked":
                self.state = "up"
            self.event("answered")
        elif f.subclass in (ControlSubclass.HANGUP, ControlSubclass.BUSY, ControlSubclass.CONGESTION):
            self.event("control_terminal", control=name)

    # -- client-side call setup ------------------------------------------------

    def _new_ies(self, token: bytes | None) -> InfoElements:
        o = self.opts
        ies = InfoElements()
        ies.add_u16(IE.VERSION, 2)  # MUST be first (RFC 6.2.2, 8.6.10)
        ies.add_str(IE.CALLED_NUMBER, o.called_number)
        if o.called_context:
            ies.add_str(IE.CALLED_CONTEXT, o.called_context)
        if o.calling_number is not None:
            ies.add_str(IE.CALLING_NUMBER, o.calling_number)
        if o.calling_name is not None:
            ies.add_str(IE.CALLING_NAME, o.calling_name)
        if o.username is not None:
            ies.add_str(IE.USERNAME, o.username)
        # RFC 6.2.2 table marks these Required. CALLINGTNS: 8.6.31 says two
        # octets; we send 0x0000 (no transit network).
        ies.add_u8(IE.CALLINGPRES, 0x00)
        ies.add_u8(IE.CALLINGTON, 0x00)
        ies.add_u16(IE.CALLINGTNS, 0x0000)
        # AMBIGUITY: CODEC PREFS is "Required" in the 6.2.2 table, MAY in 8.6.35,
        # and its encoding ("list of CODECs ... as UTF-8") is unspecified. We
        # omit it; 8.6.35 says negotiation then uses CAPABILITY and FORMAT.
        ies.add_u32(IE.FORMAT, o.format)
        ies.add_u32(IE.CAPABILITY, o.capability)
        for ie, v in o.extra_ies:
            ies.add(ie, v)
        if token is not None:
            ies.add(IE.CALLTOKEN, token)
        return ies

    def _send_new(self, token: bytes | None) -> None:
        # AMBIGUITY (call tokens): the Digium doc says the client "MUST send its
        # initial request again". We treat it as a fresh request: same source
        # call number, sequence numbers back to 0, call clock restarted.
        self.oseqno = 0
        self.iseqno = 0
        self.outstanding.clear()
        self.remote_callno = 0
        self._t0 = self.loop.time()
        self._last_tx_ts = -1
        self.state = "token_wait" if token == b"" else "waiting"
        self.send_iax(IaxSubclass.NEW, self._new_ies(token), dst=0)

    async def connect(self, timeout: float = 10.0) -> ConnectResult:
        o = self.opts
        mode = o.token_mode
        if mode in ("normal", "empty_only"):
            self._send_new(b"")
        elif mode == "omit":
            self._send_new(None)
        elif mode == "override":
            self._send_new(o.token_override if o.token_override is not None else b"")
        else:
            raise ValueError(f"unknown token_mode {mode!r}")
        ok = await self.wait_until(lambda: self.result is not None, timeout)
        if not ok:
            self._set_result(ConnectResult("timeout", authreq=self.authreq_seen, token=self.token,
                                           detail=f"no final response within {timeout}s (state {self.state})"))
            if not self.is_down:
                self._destroy("connect timeout", notify_result=None, quiet=True)
        assert self.result is not None
        return self.result

    def _on_calltoken(self, f: FullFrame) -> None:
        if self.role != "client" or self.state != "token_wait":
            self.anomalies.append(f"unexpected CALLTOKEN in state {self.state}")
            return
        try:
            tok = f.ies.get(IE.CALLTOKEN)
        except FrameError:
            tok = None
        self.event("calltoken_received", length=len(tok or b""), src=f.src_call)
        self.token = tok
        self.outstanding.clear()  # the stateless server keeps nothing to ACK
        if self.opts.token_mode == "empty_only":
            self._set_result(ConnectResult("calltoken", token=tok))
            self._destroy("calltoken received", notify_result=None, quiet=True)
            return
        if not tok:
            self._set_result(ConnectResult("failed", token=tok, detail="CALLTOKEN without a token value"))
            self._destroy("empty CALLTOKEN", notify_result=None, quiet=True)
            return
        self.token_rounds += 1
        if self.token_rounds > 3:
            self._set_result(ConnectResult("failed", token=tok, detail="server keeps sending CALLTOKEN"))
            self._destroy("token loop", notify_result=None, quiet=True)
            return
        self._send_new(tok)

    def _on_authreq(self, f: FullFrame, ies: InfoElements) -> None:
        self.authreq_seen = True
        methods = ies.get_int(IE.AUTHMETHODS) or 0
        self.challenge = ies.get_str(IE.CHALLENGE) or ""
        self.event("authreq", methods=methods, username=ies.get_str(IE.USERNAME))
        # "token_wait" too: a server without token support answers the
        # empty-token NEW directly (Digium doc 3.3.3).
        if self.role != "client" or self.state not in ("token_wait", "waiting", "auth"):
            self._send_ack(f)
            return
        if not methods & AuthMethod.MD5 or self.opts.secret is None:
            # RFC 6.2.7: answer AUTHREQ with AUTHREP or HANGUP.
            reason = "no secret configured" if self.opts.secret is None else "MD5 not offered"
            hu = InfoElements().add_str(IE.CAUSE, reason).add_u8(IE.CAUSECODE, CauseCode.FACILITY_REJECTED)
            self.send_iax(IaxSubclass.HANGUP, hu)
            self._set_result(ConnectResult("failed", authreq=True, token=self.token, detail=reason))
            self.state = "closing"
            self._spawn(self._finish_when_acked("auth not possible", 3.0))
            return
        result = md5_response(self.challenge, self.opts.secret)
        self.state = "auth"
        self.send_iax(IaxSubclass.AUTHREP, InfoElements().add_str(IE.MD5_RESULT, result))

    # -- teardown --------------------------------------------------------------

    def _set_result(self, r: ConnectResult) -> None:
        if self.result is None:
            self.result = r
            self._changed()

    def _destroy(self, reason: str, *, notify_result: str | None = None, quiet: bool = False) -> None:
        if self.is_down:
            return
        prev = self.state
        self.state = "down"
        self.end_reason = reason
        self.ended_at = self.loop.time()
        self.outstanding.clear()
        if notify_result and self.result is None:
            self._set_result(ConnectResult(notify_result, cause=self.cause, causecode=self.causecode,
                                           authreq=self.authreq_seen, token=self.token, detail=reason))
        if not quiet:
            self.event("call_down", reason=reason, prev_state=prev, cause=self.cause, causecode=self.causecode)
        for t in list(self._tasks):
            if t is not asyncio.current_task():
                t.cancel()
        self.down_event.set()
        self._changed()
        self.peer._call_down(self)

    async def _finish_when_acked(self, reason: str, timeout: float) -> None:
        await self.wait_until(lambda: not self.outstanding or self.is_down, timeout)
        if not self.is_down:
            self._destroy(reason)

    async def hangup(self, cause: str = "Normal Clearing", causecode: int = CauseCode.NORMAL_CLEARING,
                     timeout: float = 3.0) -> bool:
        """Send HANGUP and wait for its ACK. Returns True if it was acknowledged.

        AMBIGUITY: RFC 6.2.5 says the sender "MUST destroy the call" after
        HANGUP, but HANGUP is a reliable frame that MUST be ACKed. We keep the
        leg in a "closing" state that only retransmits HANGUP (and answers other
        frames) until the ACK arrives or retries run out, then destroy it.
        """
        if self.is_down:
            return False
        ies = InfoElements().add_str(IE.CAUSE, cause).add_u8(IE.CAUSECODE, causecode)
        self.send_iax(IaxSubclass.HANGUP, ies)
        self.state = "closing"
        await self.wait_until(lambda: not self.outstanding or self.is_down, timeout)
        acked = not self.outstanding and self.end_reason is None
        if not self.is_down:
            self._destroy("local hangup" if acked else "local hangup (unacknowledged)")
        return acked

    def reject(self, cause: str, causecode: int = CauseCode.CALL_REJECTED) -> None:
        ies = InfoElements().add_str(IE.CAUSE, cause).add_u8(IE.CAUSECODE, causecode)
        self.cause, self.causecode = cause, causecode
        self.send_iax(IaxSubclass.REJECT, ies)
        self.state = "closing"
        self.event("reject_sent", cause=cause, causecode=causecode)
        self._spawn(self._finish_when_acked(f"rejected: {cause}", 5.0))

    # -- liveness ----------------------------------------------------------------

    async def ping(self, timeout: float = 3.0) -> float | None:
        """PING and wait for PONG with the same timestamp. Returns RTT seconds."""
        f = self.send_iax(IaxSubclass.PING)
        self._pings[f.timestamp] = self.loop.time()
        await self.wait_until(lambda: f.timestamp in self._pongs or self.is_down, timeout)
        return self._pongs.get(f.timestamp)

    async def lagrq(self, timeout: float = 3.0) -> int | None:
        """LAGRQ and wait for LAGRP echoing its timestamp. Returns lag in ms."""
        f = self.send_iax(IaxSubclass.LAGRQ)
        self._lagrqs[f.timestamp] = self.loop.time()
        await self.wait_until(lambda: f.timestamp in self._lagrps or self.is_down, timeout)
        return self._lagrps.get(f.timestamp)

    async def wait_answered(self, timeout: float = 10.0) -> bool:
        await self.wait_until(lambda: self.answered or self.is_down, timeout)
        return self.answered and not self.is_down

    # -- media out ----------------------------------------------------------------

    def _next_voice_ts(self) -> int:
        now = self.ts_now()
        if self._voice_next is None or abs(now - self._voice_next) > 200:
            base = now - (now % 20)
            if self.tx_voice_last_ts is not None:
                base = max(base, self.tx_voice_last_ts + 20)
            self._voice_next = base
        ts = self._voice_next
        self._voice_next += 20
        return ts

    def send_voice(self, payload: bytes, ts: int | None = None) -> None:
        """Send one voice frame: full frame when required, otherwise a mini frame."""
        if ts is None:
            ts = self._next_voice_ts()
        fmt = self.format or self.opts.format
        iv = self.opts.full_voice_interval
        need_full = (
            self.tx_voice_last_ts is None
            or fmt != self._tx_voice_fmt
            or (ts // iv) != (self.tx_voice_last_ts // iv)
        )
        if need_full:
            self.send_full(FrameType.VOICE, fmt, payload, ts=ts)
            self._last_tx_ts = max(self._last_tx_ts, ts)
            self._tx_voice_fmt = fmt
            self.tx_voice_full_ts.append(ts)
            self.stats["tx_voice_full"] += 1
        else:
            self.peer._transmit(MiniFrame(self.local_callno, ts & 0xFFFF, payload).encode(), self.addr)
            self.stats["tx_mini"] += 1
        self.tx_voice_last_ts = ts

    async def play(self, ulaw: bytes) -> int:
        """Send mu-law audio paced in real time, 20 ms per frame. Returns frames sent."""
        n = math.ceil(len(ulaw) / SAMPLES_PER_FRAME)
        start = self.loop.time()
        sent = 0
        for i in range(n):
            if not self.is_live:
                break
            chunk = ulaw[i * SAMPLES_PER_FRAME : (i + 1) * SAMPLES_PER_FRAME]
            if len(chunk) < SAMPLES_PER_FRAME:
                chunk = chunk + b"\xff" * (SAMPLES_PER_FRAME - len(chunk))
            if not self.quelched:
                self.send_voice(chunk)
                sent += 1
            delay = start + (i + 1) * 0.020 - self.loop.time()
            if delay > 0:
                await asyncio.sleep(delay)
        return sent

    async def send_tone(self, freq_hz: float, seconds: float, amplitude: int = 8000) -> int:
        return await self.play(ulaw_encode(tone_samples(freq_hz, int(seconds * 8000), amplitude=amplitude)))

    async def send_silence(self, seconds: float) -> int:
        return await self.play(b"\xff" * int(seconds * 8000))

    async def send_dtmf(self, digits: str, mode: str = "rfc", duration: float = 0.1, gap: float = 0.1) -> None:
        """Send DTMF digits.

        mode "rfc": one DTMF full frame per digit (RFC 5456 8.2.1), subclass is
        the digit's ASCII code (AMBIGUITY: RFC says "the actual DTMF digit"; we
        read that as the character).
        mode "begin_end": DTMF_BEGIN (0x0C) then DTMF (0x01, end), as ASL3 does.
        """
        for d in digits:
            if d not in "0123456789ABCDabcd*#":
                raise ValueError(f"not a DTMF digit: {d!r}")
            code = ord(d.upper())
            if mode == "begin_end":
                self.send_full(self.opts.dtmf_begin_frametype, code)
                await asyncio.sleep(duration)
                self.send_full(FrameType.DTMF, code)
            elif mode == "rfc":
                self.send_full(FrameType.DTMF, code)
                await asyncio.sleep(duration)
            else:
                raise ValueError(f"unknown DTMF mode {mode!r}")
            await asyncio.sleep(gap)

    def send_text(self, text: str) -> None:
        self.send_full(FrameType.TEXT, 0, text.encode("utf-8"))

    # -- media in ------------------------------------------------------------------

    def on_mini(self, m: MiniFrame) -> None:
        self.stats["rx_mini"] += 1
        if self.is_down:
            return
        if self.rx_format is None or self._rx_voice_ref is None:
            # RFC 6.9.3: a mini frame before the first full voice frame -> VNAK.
            self.stats["rx_mini_before_full"] += 1
            if self.remote_callno:
                self._send_vnak()
            return
        ref = self._rx_voice_ref
        cand = (ref & ~0xFFFF) | m.timestamp
        if cand < ref - 0x8000:
            cand += 0x10000
            self.rx_ts_wraps += 1
            self.event("rx_mini_ts_wrap", ts32=cand)
        elif cand > ref + 0x8000:
            cand -= 0x10000  # late frame from before a wrap
        if cand > ref:
            self._rx_voice_ref = cand
        self._rx_voice(cand, m.payload)

    def _rx_voice(self, ts32: int, payload: bytes) -> None:
        self.rx_audio.append((ts32, payload))
        self.rx_audio_at.append(self.loop.time())
        if self.on_voice is not None:
            self.on_voice(self, payload)

    def rx_pcm(self) -> list[int]:
        """Received audio as linear samples, placed by timestamp (gaps -> silence)."""
        if not self.rx_audio:
            return []
        frames = {}
        for ts, p in self.rx_audio:
            frames.setdefault(ts, p)
        t0 = min(frames)
        end = max(ts + len(p) // 8 for ts, p in frames.items())
        out = [0] * ((end - t0) * 8)
        for ts, p in frames.items():
            pcm = ulaw_decode(p)
            off = (ts - t0) * 8
            out[off : off + len(pcm)] = pcm
        return out

    def rx_gaps(self, threshold_ms: int = 20) -> list[tuple[int, int]]:
        """(previous_ts, ts) pairs where consecutive received voice timestamps differ by more than threshold."""
        ts = sorted({t for t, _ in self.rx_audio})
        return [(a, b) for a, b in zip(ts, ts[1:]) if b - a > threshold_ms]

    def write_wav(self, path: str | Path) -> Path:
        path = Path(path)
        path.parent.mkdir(parents=True, exist_ok=True)
        pcm = self.rx_pcm()
        with wave.open(str(path), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(8000)
            w.writeframes(struct.pack(f"<{len(pcm)}h", *pcm))
        return path

    def dtmf_digits(self) -> str:
        return "".join(d for kind, d in self.rx_dtmf if kind == "dtmf")

    def summary(self) -> dict:
        return {
            "role": self.role,
            "local_callno": self.local_callno,
            "remote_callno": self.remote_callno,
            "state": self.state,
            "end_reason": self.end_reason,
            "cause": self.cause,
            "causecode": self.causecode,
            "username": self.username,
            "called_number": self.called_number,
            "answered": self.answered,
            "rx_voice_frames": len(self.rx_audio),
            "rx_dtmf": self.dtmf_digits(),
            "rtt_ms": None if self.rtt is None else round(self.rtt * 1000, 3),
            "lag_ms": self.lag_ms,
            "stats": dict(self.stats),
            "anomalies": self.anomalies,
        }


# ---------------------------------------------------------------------------
# Server role
# ---------------------------------------------------------------------------


class ServerLogic:
    """Inbound call handling for the SERVER role."""

    def __init__(self, peer: "ScriptedPeer", cfg: ServerConfig):
        self.peer = peer
        self.cfg = cfg
        self._token_key = secrets.token_bytes(32)
        self.calls: list[Call] = []
        self.counters: Counter[str] = Counter()

    # Call tokens. Format is ours (the Digium doc leaves it to the implementer):
    # "<unix ms>:<HMAC-SHA256(key, ip|port|ms)[:16 bytes] hex>", ASCII.
    def make_token(self, addr: Addr, now: float | None = None) -> bytes:
        ms = int((time.time() if now is None else now) * 1000)
        mac = hmac.new(self._token_key, f"{addr[0]}|{addr[1]}|{ms}".encode(), hashlib.sha256).hexdigest()[:32]
        return f"{ms}:{mac}".encode()

    def check_token(self, token: bytes, addr: Addr) -> tuple[bool, str]:
        try:
            ms_s, mac = token.decode("ascii").split(":", 1)
            ms = int(ms_s)
        except (UnicodeDecodeError, ValueError):
            return False, "unparseable"
        want = hmac.new(self._token_key, f"{addr[0]}|{addr[1]}|{ms}".encode(), hashlib.sha256).hexdigest()[:32]
        if not hmac.compare_digest(want, mac):
            return False, "bad mac (wrong source address or forged)"
        age = time.time() * 1000 - ms
        if age < -1000 or age > self.cfg.token_lifetime * 1000:
            return False, f"expired (age {age:.0f} ms)"
        return True, "ok"

    def stateless_reply(self, f: FullFrame, addr: Addr, subclass: int, ies: InfoElements) -> None:
        """Reply without allocating a call (Digium doc: source call number 0).

        AMBIGUITY: the doc does not give timestamp/sequence values for these
        frames. We echo the NEW's timestamp, send oseqno 0 and iseqno =
        NEW.oseqno + 1. Receivers should ignore them (the doc says the client
        must ignore the source call number).
        """
        r = FullFrame(self.cfg.stateless_src_call, f.src_call, f.timestamp, 0, (f.oseqno + 1) & 0xFF,
                      FrameType.IAX, subclass, ies.encode())
        self.peer._transmit(r.encode(), addr)

    def on_new_unallocated(self, f: FullFrame, addr: Addr) -> None:
        cfg = self.cfg
        try:
            ies = f.ies
        except FrameError as e:
            self.counters["new_malformed"] += 1
            self.peer.trace.event("new_malformed", peer=self.peer.name, error=str(e))
            return
        if cfg.require_calltoken:
            tok = ies.get(IE.CALLTOKEN)
            if tok is None:
                # Digium doc 3.3.2: REJECT "sent without allocating a call number".
                self.counters["reject_no_token"] += 1
                self.peer.trace.event("reject_no_token", peer=self.peer.name, remote=f"{addr[0]}:{addr[1]}")
                self.stateless_reply(f, addr, IaxSubclass.REJECT,
                                     InfoElements().add_str(IE.CAUSE, "CALLTOKEN support required")
                                     .add_u8(IE.CAUSECODE, CauseCode.CALL_REJECTED))
                return
            if tok == b"":
                self.counters["calltoken_sent"] += 1
                self.stateless_reply(f, addr, IaxSubclass.CALLTOKEN,
                                     InfoElements().add(IE.CALLTOKEN, self.make_token(addr)))
                return
            ok, why = self.check_token(tok, addr)
            if not ok:
                # Digium doc 3.2: invalid token -> drop, do not respond.
                self.counters["token_invalid"] += 1
                self.peer.trace.event("token_invalid", peer=self.peer.name, why=why, remote=f"{addr[0]}:{addr[1]}")
                return
        call = Call(self.peer, self.peer._alloc_callno(), addr, "server")
        call.remote_callno = f.src_call
        call.state = "new"
        self.peer._register(call)
        self.calls.append(call)
        self.counters["calls_allocated"] += 1
        call.on_full(f)

    def on_new(self, call: Call, f: FullFrame, ies: InfoElements) -> None:
        cfg = self.cfg
        call._send_ack(f)  # RFC 6.9.1 lists NEW among frames that MUST be ACKed
        call.new_ies = ies
        call.username = ies.get_str(IE.USERNAME)
        call.called_number = ies.get_str(IE.CALLED_NUMBER)
        call.event("new_call", username=call.username, called=call.called_number,
                   calling=ies.get_str(IE.CALLING_NUMBER), calling_name=ies.get_str(IE.CALLING_NAME))
        if not ies.items or ies.items[0][0] != IE.VERSION:
            call.anomalies.append("VERSION is not the first IE of NEW (RFC 5456 6.2.2)")
        if ies.get_int(IE.VERSION) != 2:
            return call.reject("Unsupported IAX version", CauseCode.INCOMPATIBLE_DESTINATION)
        if cfg.numbers is not None and call.called_number not in cfg.numbers:
            return call.reject("No such number", CauseCode.UNALLOCATED)
        offered = (ies.get_int(IE.CAPABILITY) or 0) | (ies.get_int(IE.FORMAT) or 0)
        if not offered & MediaFormat.ULAW:
            return call.reject("No compatible codec (mu-law required)", CauseCode.BEARER_CAPABILITY_NOT_AVAILABLE)
        if cfg.auth == "none":
            # Fail closed: no auth plugin -> every call rejected after the token check.
            return call.reject("No authentication available", CauseCode.CALL_REJECTED)
        if call.username is not None and call.username in cfg.users or cfg.auth == "md5":
            call.challenge = str(secrets.randbelow(10**9)).zfill(9)
            authreq = (InfoElements().add_str(IE.USERNAME, call.username or "")
                       .add_u16(IE.AUTHMETHODS, AuthMethod.MD5).add_str(IE.CHALLENGE, call.challenge))
            call.state = "auth"
            call.send_iax(IaxSubclass.AUTHREQ, authreq)
            return
        self.accept(call)

    def on_authrep(self, call: Call, f: FullFrame, ies: InfoElements) -> None:
        if call.state != "auth":
            return
        result = ies.get_str(IE.MD5_RESULT)
        secret = self.cfg.users.get(call.username or "")
        if secret is not None and result is not None and call.challenge is not None \
                and md5_matches(call.challenge, secret, result):
            self.counters["auth_ok"] += 1
            self.accept(call)
        else:
            self.counters["auth_fail"] += 1
            call.reject("Authentication failed", CauseCode.CALL_REJECTED)

    def accept(self, call: Call) -> None:
        call.format = MediaFormat.ULAW
        call.state = "linked"
        call.send_iax(IaxSubclass.ACCEPT, InfoElements().add_u32(IE.FORMAT, MediaFormat.ULAW))
        call.event("accept_sent")
        call._spawn(self._answer(call))

    async def _answer(self, call: Call) -> None:
        cfg = self.cfg
        ctl = FrameType.CONTROL
        if cfg.answer == "none":
            return
        if cfg.answer == "ringing_answer":
            call.send_full(ctl, ControlSubclass.RINGING)
            await asyncio.sleep(cfg.ring_delay)
        if call.state != "linked":
            return
        call.send_full(ctl, ControlSubclass.ANSWER)
        call.state = "up"
        call.answered = True
        if cfg.answer == "answer_ringing":
            call.send_full(ctl, ControlSubclass.RINGING)
        call._changed()
        if cfg.media == "echo":
            call.on_voice = lambda c, payload: c.send_voice(payload) if c.is_live and not c.quelched else None
        elif cfg.media == "tone":
            call._spawn(self._tone(call))
        elif cfg.media == "silence":
            call._spawn(self._silence(call))

    async def _tone(self, call: Call) -> None:
        phase = 0
        while call.is_live:
            await call.play(ulaw_encode(tone_samples(self.cfg.tone_hz, 8000, start=phase)))
            phase += 8000

    async def _silence(self, call: Call) -> None:
        while call.is_live:
            await call.send_silence(1.0)

    def call_down(self, call: Call) -> None:
        if self.cfg.record_dir and call.rx_audio:
            p = Path(self.cfg.record_dir) / f"server-call-{call.local_callno}-{int(time.time())}.wav"
            call.write_wav(p)
            call.event("recording_written", path=str(p))


# ---------------------------------------------------------------------------
# Peer (socket + dispatch)
# ---------------------------------------------------------------------------


class ScriptedPeer(asyncio.DatagramProtocol):
    """One UDP socket; any number of call legs; optional server role."""

    def __init__(
        self,
        *,
        host: str = "127.0.0.1",
        port: int = 0,
        name: str = "peer",
        trace: Trace | None = None,
        server: ServerConfig | None = None,
        timing: Timing | None = None,
        drop_hook: DropHook | None = None,
        delay_hook: DelayHook | None = None,
        loss: float = 0.0,
        loss_kinds: frozenset[str] = frozenset({"full"}),
        seed: int | None = None,
    ):
        self.host = host
        self.port = port
        self.name = name
        self.trace = trace or Trace(name=name)
        self.timing = timing or Timing()
        self.drop_hook = drop_hook
        self.delay_hook = delay_hook
        self.loss = loss
        self.loss_kinds = loss_kinds
        self.rng = random.Random(seed)
        self.server_logic = ServerLogic(self, server) if server else None
        self.transport: asyncio.DatagramTransport | None = None
        self.calls: dict[int, Call] = {}
        self.by_remote: dict[tuple[Addr, int], Call] = {}
        self.counters: Counter[str] = Counter()
        self.raw_rx: deque[tuple[float, Addr, bytes]] = deque(maxlen=10000)
        self._tick_task: asyncio.Task | None = None
        self._closed = False

    # lifecycle --------------------------------------------------------------
    async def start(self) -> "ScriptedPeer":
        loop = asyncio.get_running_loop()
        await loop.create_datagram_endpoint(lambda: self, local_addr=(self.host, self.port))
        self._tick_task = loop.create_task(self._ticker())
        self.trace.event("peer_start", peer=self.name, address=f"{self.address[0]}:{self.address[1]}",
                         server=self.server_logic is not None)
        return self

    async def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        for c in list(self.calls.values()):
            for t in list(c._tasks):
                t.cancel()
        if self._tick_task:
            self._tick_task.cancel()
            try:
                await self._tick_task
            except asyncio.CancelledError:
                pass
        if self.transport:
            self.transport.close()
        self.trace.event("peer_stop", peer=self.name, counters=dict(self.counters))
        self.trace.flush()

    async def __aenter__(self) -> "ScriptedPeer":
        return await self.start()

    async def __aexit__(self, *exc) -> None:
        await self.close()

    @property
    def address(self) -> Addr:
        assert self.transport is not None
        sock = self.transport.get_extra_info("sockname")
        return (sock[0], sock[1])

    # asyncio protocol --------------------------------------------------------
    def connection_made(self, transport) -> None:  # type: ignore[override]
        self.transport = transport

    def error_received(self, exc: Exception) -> None:
        self.trace.event("socket_error", peer=self.name, error=repr(exc))

    def datagram_received(self, data: bytes, addr) -> None:  # type: ignore[override]
        addr = (addr[0], addr[1])
        self.raw_rx.append((time.monotonic(), addr, data))
        try:
            fr = decode_frame(data)
        except FrameError:
            fr = None
        if self._should_drop("rx", data, fr):
            self.counters["rx_dropped"] += 1
            self.trace.frame("rx", self.address, addr, data, dropped=True, peer=self.name)
            return
        delay = self.delay_hook("rx", data, fr) if self.delay_hook else 0.0
        if delay > 0:
            self.counters["rx_delayed"] += 1
            asyncio.get_running_loop().call_later(delay, self._process_rx, data, addr, fr)
            return
        self._process_rx(data, addr, fr)

    def _process_rx(self, data: bytes, addr: Addr, fr: Any) -> None:
        if self._closed:
            return
        self.trace.frame("rx", self.address, addr, data, peer=self.name)
        self.counters["rx"] += 1
        if fr is None:
            self.counters["rx_malformed"] += 1
            return
        if isinstance(fr, MetaFrame):
            self.counters["rx_meta_unsupported"] += 1
            return
        if isinstance(fr, MiniFrame):
            call = self.by_remote.get((addr, fr.src_call))
            if call:
                call.on_mini(fr)
            else:
                self.counters["rx_mini_unknown_call"] += 1
            return
        f: FullFrame = fr
        if f.dst_call and f.dst_call in self.calls:
            call = self.calls[f.dst_call]
            if call.addr != addr:
                self.counters["rx_addr_mismatch"] += 1
                self.trace.event("addr_mismatch", peer=self.name, call=f.dst_call, got=f"{addr[0]}:{addr[1]}")
                return
            call.on_full(f)
            return
        if f.is_iax(IaxSubclass.NEW) and f.dst_call == 0:
            existing = self.by_remote.get((addr, f.src_call))
            if existing is not None:
                existing.on_full(f)  # retransmitted NEW
            elif self.server_logic:
                self.server_logic.on_new_unallocated(f, addr)
            else:
                self.counters["rx_unsolicited_new"] += 1
            return
        if f.is_iax(IaxSubclass.POKE) and f.dst_call == 0:
            r = FullFrame(0, f.src_call, f.timestamp, 0, (f.oseqno + 1) & 0xFF, FrameType.IAX, IaxSubclass.PONG)
            self._transmit(r.encode(), addr)
            return
        if f.is_iax(IaxSubclass.ACK, IaxSubclass.INVAL, IaxSubclass.VNAK):
            self.counters["rx_stray_ack"] += 1
            return
        # A frame for a call we do not know: INVAL (RFC 6.2.5).
        self.counters["tx_inval_unknown"] += 1
        r = FullFrame(f.dst_call, f.src_call, f.timestamp, f.iseqno, f.oseqno, FrameType.IAX, IaxSubclass.INVAL)
        self._transmit(r.encode(), addr)

    # transmit ---------------------------------------------------------------
    def _should_drop(self, direction: str, data: bytes, fr: Any) -> bool:
        if self.drop_hook and self.drop_hook(direction, data, fr):
            return True
        if self.loss > 0 and fr is not None:
            kind = "full" if isinstance(fr, FullFrame) else "mini" if isinstance(fr, MiniFrame) else "meta"
            if kind in self.loss_kinds and self.rng.random() < self.loss:
                return True
        return False

    def _transmit(self, data: bytes, addr: Addr) -> None:
        if self.transport is None or self._closed:
            return
        try:
            fr = decode_frame(data)
        except FrameError:
            fr = None
        if self._should_drop("tx", data, fr):
            self.counters["tx_dropped"] += 1
            self.trace.frame("tx", self.address, addr, data, dropped=True, peer=self.name)
            return
        delay = self.delay_hook("tx", data, fr) if self.delay_hook else 0.0
        if delay > 0:
            self.counters["tx_delayed"] += 1
            asyncio.get_running_loop().call_later(delay, self._send_now, data, addr)
            return
        self._send_now(data, addr)

    def _send_now(self, data: bytes, addr: Addr) -> None:
        if self.transport is None or self._closed:
            return
        self.counters["tx"] += 1
        self.trace.frame("tx", self.address, addr, data, peer=self.name)
        self.transport.sendto(data, addr)

    def send_raw(self, data: bytes, addr: Addr) -> None:
        """Send bytes as-is (bypasses reliability and drop hooks) for misbehaviour tests."""
        if self.transport is None:
            raise RuntimeError("peer not started")
        self.counters["tx_raw"] += 1
        self.trace.frame("tx", self.address, addr, data, peer=self.name)
        self.transport.sendto(data, addr)

    # call bookkeeping --------------------------------------------------------
    def _alloc_callno(self) -> int:
        for _ in range(1000):
            n = self.rng.randint(1, 0x7FFF)
            if n not in self.calls:
                return n
        raise RuntimeError("no free call numbers")

    def _register(self, call: Call) -> None:
        self.calls[call.local_callno] = call
        if call.remote_callno:
            self._index_remote(call)

    def _index_remote(self, call: Call) -> None:
        self.by_remote[(call.addr, call.remote_callno)] = call

    def _call_down(self, call: Call) -> None:
        if self.server_logic and call.role == "server":
            self.server_logic.call_down(call)

    async def _ticker(self) -> None:
        loop = asyncio.get_running_loop()
        while True:
            await asyncio.sleep(self.timing.tick)
            now = loop.time()
            for call in list(self.calls.values()):
                if call.is_down:
                    if call.ended_at is not None and now - call.ended_at > self.timing.linger:
                        self.calls.pop(call.local_callno, None)
                        if self.by_remote.get((call.addr, call.remote_callno)) is call:
                            self.by_remote.pop((call.addr, call.remote_callno), None)
                    continue
                call._tick(now)

    # client API -------------------------------------------------------------
    def new_call(self, target: Addr, opts: CallOptions | None = None) -> Call:
        call = Call(self, self._alloc_callno(), (target[0], target[1]), "client", opts)
        self._register(call)
        return call

    async def call(self, target: Addr, opts: CallOptions | None = None, timeout: float = 10.0) -> tuple[Call, ConnectResult]:
        c = self.new_call(target, opts)
        r = await c.connect(timeout=timeout)
        return c, r

    async def fetch_token(self, target: Addr, opts: CallOptions | None = None, timeout: float = 5.0) -> bytes | None:
        """Send NEW with an empty CALLTOKEN IE and return the token, without continuing."""
        o = CallOptions(**{**(opts or CallOptions()).__dict__, "token_mode": "empty_only"})
        _, r = await self.call(target, o, timeout=timeout)
        return r.token if r.outcome == "calltoken" else None


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def parse_hostport(s: str, default_port: int = IAX_DEFAULT_PORT) -> Addr:
    if s.startswith("["):
        host, _, rest = s[1:].partition("]")
        port = int(rest[1:]) if rest.startswith(":") else default_port
        return host, port
    host, sep, port = s.rpartition(":")
    if not sep:
        return s, default_port
    return host, int(port)


def resolve_target(s: str, default_port: int = IAX_DEFAULT_PORT) -> Addr:
    """host:port -> (IPv4 address, port). Replies are matched on the numeric
    source address, so names must be resolved up front. IPv4 only for now."""
    host, port = parse_hostport(s, default_port)
    infos = socket.getaddrinfo(host, port, socket.AF_INET, socket.SOCK_DGRAM)
    return infos[0][4][0], port


def _make_trace(args, name: str) -> Trace:
    return Trace(args.trace, args.pcap, name=name, keep=False)


async def _run_server(args) -> int:
    users = {}
    if args.user:
        if args.secret is None:
            print("--user needs --secret", file=sys.stderr)
            return 2
        users[args.user] = args.secret
    auth = args.auth or ("md5" if users else "open")
    cfg = ServerConfig(
        require_calltoken=not args.no_calltoken,
        auth=auth,
        users=users,
        numbers=set(args.number) if args.number else None,
        answer=args.answer,
        media=args.media,
        tone_hz=args.tone,
        record_dir=Path(args.record_dir) if args.record_dir else None,
    )
    trace = _make_trace(args, "server")
    peer = ScriptedPeer(host=args.bind, port=args.port, name="server", trace=trace, server=cfg)
    await peer.start()
    host, port = peer.address
    print(f"IAX2 scripted server listening on {host}:{port} (auth={auth}, calltoken={'required' if cfg.require_calltoken else 'off'}, media={cfg.media})",
          file=sys.stderr, flush=True)
    seen: set[int] = set()
    try:
        deadline = None if args.duration is None else asyncio.get_running_loop().time() + args.duration
        while deadline is None or asyncio.get_running_loop().time() < deadline:
            await asyncio.sleep(0.2)
            assert peer.server_logic
            for c in peer.server_logic.calls:
                if c.is_down and id(c) not in seen:
                    seen.add(id(c))
                    print(f"call {c.local_callno} from {c.addr[0]}:{c.addr[1]} user={c.username} "
                          f"number={c.called_number} ended: {c.end_reason}; rx_voice={len(c.rx_audio)} "
                          f"dtmf={c.dtmf_digits()!r}", file=sys.stderr, flush=True)
    except asyncio.CancelledError:
        pass
    finally:
        await peer.close()
        trace.close()
    return 0


async def _run_client(args) -> int:
    target = resolve_target(args.target)
    opts = CallOptions(
        called_number=args.number,
        calling_number=args.calling_number,
        calling_name=args.calling_name,
        username=args.user,
        secret=args.secret,
        token_mode="omit" if args.no_calltoken else "normal",
    )
    trace = _make_trace(args, "client")
    peer = ScriptedPeer(host=args.bind, port=args.port, name="client", trace=trace)
    await peer.start()
    rc = 1
    try:
        call, res = await peer.call(target, opts, timeout=args.timeout)
        print(f"connect: {res.outcome} cause={res.cause!r} authreq={res.authreq}", file=sys.stderr)
        if res.accepted:
            answered = await call.wait_answered(args.timeout)
            print(f"answered: {answered} ({', '.join(call.control_events)})", file=sys.stderr)
            if answered:
                t0 = asyncio.get_running_loop().time()
                if args.tone:
                    await call.send_tone(args.tone, args.seconds)
                else:
                    await call.send_silence(args.seconds)
                if args.dtmf:
                    await call.send_dtmf(args.dtmf, mode=args.dtmf_mode)
                rtt = await call.ping()
                lag = await call.lagrq()
                print(f"ping rtt: {None if rtt is None else round(rtt * 1000, 2)} ms, lag: {lag} ms", file=sys.stderr)
                remaining = args.seconds - (asyncio.get_running_loop().time() - t0)
                if remaining > 0:
                    await asyncio.sleep(remaining)
                if not call.is_down:
                    acked = await call.hangup()
                    print(f"hangup acked: {acked}", file=sys.stderr)
                    rc = 0 if acked else 1
                else:
                    print(f"remote ended the call: {call.end_reason} cause={call.cause!r}", file=sys.stderr)
            if args.record:
                call.write_wav(args.record)
                print(f"recorded {len(call.rx_audio)} frames to {args.record}", file=sys.stderr)
        print(f"stats: {dict(call.stats)}", file=sys.stderr)
    finally:
        await peer.close()
        trace.close()
    return rc


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="python -m asterism_conformance.peer", description="Scripted IAX2 peer")
    sub = p.add_subparsers(dest="role", required=True)

    def common(sp):
        sp.add_argument("--bind", default=None, help="local address (default 0.0.0.0 for server, 0.0.0.0 for client)")
        sp.add_argument("--trace", default=None, help="write JSON-lines frame trace here")
        sp.add_argument("--pcap", default=None, help="write a pcap capture here")
        sp.add_argument("--no-calltoken", action="store_true", help="server: don't require tokens; client: omit the IE")
        sp.add_argument("--user", default=None)
        sp.add_argument("--secret", default=None)

    s = sub.add_parser("server", help="listen for calls (ASL-like stand-in)")
    common(s)
    s.add_argument("--port", type=int, default=IAX_DEFAULT_PORT)
    s.add_argument("--auth", choices=["md5", "open", "none"], default=None,
                   help="md5 (default with --user), open (default without), none (reject everything)")
    s.add_argument("--number", action="append", help="accepted called number (repeatable; default any)")
    s.add_argument("--answer", choices=["ringing_answer", "answer_ringing", "answer", "none"], default="ringing_answer")
    s.add_argument("--media", choices=["echo", "tone", "silence", "none"], default="echo")
    s.add_argument("--tone", type=float, default=1000.0, help="tone frequency for --media tone")
    s.add_argument("--record-dir", default=None, help="write received audio of each call as WAV here")
    s.add_argument("--duration", type=float, default=None, help="exit after this many seconds")

    c = sub.add_parser("client", help="place one call")
    common(c)
    c.add_argument("--target", required=True, help="host:port")
    c.add_argument("--port", type=int, default=0, help="local port (default ephemeral)")
    c.add_argument("--number", default="123456", help="called number")
    c.add_argument("--calling-number", default=None)
    c.add_argument("--calling-name", default=None)
    c.add_argument("--tone", type=float, default=1000.0, help="tone Hz to send (0 = silence)")
    c.add_argument("--seconds", type=float, default=5.0, help="how long to stay up")
    c.add_argument("--dtmf", default=None, help="digits to send after the tone")
    c.add_argument("--dtmf-mode", choices=["rfc", "begin_end"], default="rfc")
    c.add_argument("--record", default=None, help="write received audio to this WAV")
    c.add_argument("--timeout", type=float, default=10.0)
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_arg_parser().parse_args(argv)
    if args.bind is None:
        args.bind = "0.0.0.0"
    runner = _run_server if args.role == "server" else _run_client
    try:
        return asyncio.run(runner(args))
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
