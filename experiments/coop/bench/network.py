"""Loopback UDP relay for the co-op game server. Datagrams stay opaque."""

import heapq
import random
import select
import socket
import threading
import time
from contextlib import ExitStack
from itertools import count

LOCAL = "127.0.0.1"
MAX_CLIENTS = 32
MAX_PENDING = 4096
# Client↔server RTT in ms, independent loss % per packet, RTT jitter in ms.
# Each leg gets (RTT + uniform(-jitter, jitter)) / 2. Jitter can reorder UDP.
PROFILES = {
    "direct": (0, 0, 0),
    "lan": (2, 0, 0),
    "good": (30, 0, 0),
    "typical": (80, 0.5, 15),
    "poor": (150, 2, 30),
    "stress": (250, 5, 50),
}


class Relay:
    """One loopback socket per client keeps the server's peer identities distinct."""

    def __init__(self, profile, seed, *, port=27002, backend=27003):
        self.rtt, self.loss, self.jitter = PROFILES[profile]
        self.seed = seed
        self.address = (LOCAL, port)
        self.server = (LOCAL, backend)
        self._front = None
        self._stop = threading.Event()
        self._active = False
        self._error = None
        self._counts = {d: dict(attempted=0, dropped=0, delivered=0) for d in ("up", "down")}

    def __enter__(self):
        if self._front is not None:
            raise RuntimeError("use a fresh relay for each run")
        self._front = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            self._front.bind(self.address)
            self._front.setblocking(False)
            self.address = self._front.getsockname()
            if self.address == self.server:
                raise ValueError("the relay and game server need different ports")
            self._thread = threading.Thread(target=self._run, daemon=True)
            self._thread.start()
        except BaseException:
            self._front.close()
            raise
        return self

    def __exit__(self, *exc):
        self._stop.set()
        self._thread.join()
        self._front.close()
        self.check()

    def check(self):
        if self._error is not None:
            raise RuntimeError("co-op UDP relay failed") from self._error

    def enable(self):
        self.check()
        self._active = True

    def disable(self):
        self._active = False
        self.check()

    def stats(self):
        """Only datagrams admitted while enabled. Pending sends finish on exit."""
        self.check()
        return {d: counts.copy() for d, counts in self._counts.items()}

    def _run(self):
        try:
            with ExitStack() as sockets:
                self._forward(sockets)
        except Exception as exc:
            self._error = exc

    def _delay(self, rng):
        if rng.random() * 100 < self.loss:
            return None
        return (self.rtt + rng.uniform(-self.jitter, self.jitter)) / 2000

    def _forward(self, sockets):
        clients = {}
        upstream = {}
        pending = []
        sequence = count()
        while True:
            while pending and pending[0][0] <= time.monotonic():
                _, _, sock, target, data, counts = heapq.heappop(pending)
                if sock.sendto(data, target) != len(data):
                    raise OSError("short UDP send")
                if counts is not None:
                    counts["delivered"] += 1
            timeout = min(0.02, max(0, pending[0][0] - time.monotonic())) if pending else 0.02
            if self._stop.is_set():
                if not pending:
                    return
                time.sleep(timeout)
                continue
            ready, _, _ = select.select([self._front, *upstream], [], [], timeout)
            for sock in ready:
                data, source = sock.recvfrom(65535)
                if sock is self._front:
                    if source[0] != LOCAL or source in (self.server, self.address):
                        continue
                    if source not in clients:
                        if len(clients) >= MAX_CLIENTS:
                            raise RuntimeError("too many game endpoints")
                        peer = sockets.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                        peer.bind((LOCAL, 0))
                        peer.setblocking(False)
                        # Stable per-peer streams keep one client's timing out of another's RNG.
                        key = f"{self.seed}:{len(clients)}:"
                        clients[source] = (peer, random.Random(key + "up"))
                        upstream[peer] = (source, random.Random(key + "down"))
                    out, rng = clients[source]
                    target, direction = self.server, "up"
                else:
                    if source != self.server:
                        continue
                    target, rng = upstream[sock]
                    out, direction = self._front, "down"

                due = time.monotonic()
                counts = None
                if self._active:
                    counts = self._counts[direction]
                    counts["attempted"] += 1
                    delay = self._delay(rng)
                    if delay is None:
                        counts["dropped"] += 1
                        continue
                    due += delay
                if len(pending) >= MAX_PENDING:
                    raise RuntimeError("UDP delay queue overflow")
                heapq.heappush(pending, (due, next(sequence), out, target, data, counts))
