"""Use ephemeral loopback sockets only. No Photon, server binary or saves."""

import random
import socket
import time
import unittest
from unittest.mock import patch

from network import PROFILES, Relay


class NetworkTests(unittest.TestCase):
    def endpoint(self):
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.addCleanup(sock.close)
        sock.bind(("127.0.0.1", 0))
        sock.settimeout(2)
        return sock

    def setUp(self):
        self.server = self.endpoint()
        self.backend = self.server.getsockname()[1]

    def test_direct_and_independent_peers(self):
        clients = [self.endpoint() for _ in range(4)]
        with Relay("direct", 1, port=0, backend=self.backend) as relay:
            relay.enable()
            peers = []
            for i, client in enumerate(clients):
                client.sendto(bytes([i]), relay.address)
                data, peer = self.server.recvfrom(1024)
                self.assertEqual(data, bytes([i]))
                self.assertEqual(peer[0], "127.0.0.1")
                peers.append(peer)
            self.assertEqual(len(set(peers)), 4)
            for i in reversed(range(4)):
                self.server.sendto(bytes([i, 255]), peers[i])
            for i, client in enumerate(clients):
                self.assertEqual(client.recvfrom(1024), (bytes([i, 255]), relay.address))
        for direction in ("up", "down"):
            self.assertEqual(relay.stats()[direction], dict(attempted=4, dropped=0, delivered=4))
        with self.assertRaisesRegex(RuntimeError, "fresh relay"):
            with relay:
                pass

    def test_round_trip(self):
        client = self.endpoint()
        with Relay("good", 1, port=0, backend=self.backend) as relay:
            relay.enable()
            start = time.monotonic()
            client.sendto(b"ping", relay.address)
            data, peer = self.server.recvfrom(1024)
            self.server.sendto(data, peer)
            self.assertEqual(client.recv(1024), b"ping")
            self.assertGreaterEqual(time.monotonic() - start, 0.030)
            relay.disable()
            client.sendto(b"quit", relay.address)
            self.assertEqual(self.server.recvfrom(1024), (b"quit", peer))
        self.assertEqual(relay.stats()["up"]["attempted"], 1)

    def test_repeated_handshake_and_endpoint_isolation(self):
        client, newcomer = self.endpoint(), self.endpoint()
        with Relay("direct", 1, port=0, backend=self.backend) as relay:
            relay.enable()
            client.sendto(b"join", relay.address)
            data, peer = self.server.recvfrom(1024)
            for _ in range(3):
                client.sendto(b"join", relay.address)
                self.assertEqual(self.server.recvfrom(1024), (data, peer))
            # Only the game server may reply to an upstream socket.
            newcomer.sendto(b"unrelated", peer)
            newcomer.sendto(b"join", relay.address)
            _, new_peer = self.server.recvfrom(1024)
            self.assertNotEqual(peer, new_peer)
            self.server.sendto(b"ready", peer)
            self.assertEqual(client.recv(1024), b"ready")
        self.assertEqual(relay.stats()["up"]["attempted"], 5)
        self.assertEqual(relay.stats()["down"]["attempted"], 1)

    def test_profile_bounds(self):
        for name, (rtt, loss, jitter) in PROFILES.items():
            relay = Relay(name, 1)
            rng = random.Random(12)
            samples = [relay._delay(rng) for _ in range(2048)]
            self.assertEqual(None in samples, loss != 0)
            delays = {v for v in samples if v is not None}
            self.assertGreaterEqual(min(delays), (rtt - jitter) / 2000)
            self.assertLessEqual(max(delays), (rtt + jitter) / 2000)
            self.assertEqual(len(delays) > 1, jitter != 0)

    def stress(self, seed):
        client = self.endpoint()
        with Relay("stress", seed, port=0, backend=self.backend) as relay:
            client.sendto(b"hello", relay.address)
            _, peer = self.server.recvfrom(1024)
            relay.enable()
            for i in range(100):
                client.sendto(bytes([i]), relay.address)
                self.server.sendto(bytes([i]), peer)
            deadline = time.monotonic() + 2
            while any(c["attempted"] < 100 for c in relay.stats().values()):
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.005)
            relay.disable()
        # Exiting the context drains delayed packets without losing them.
        delivered = {}
        for direction, sock in [("up", self.server), ("down", client)]:
            stats = relay.stats()[direction]
            self.assertEqual(stats["attempted"], 100)
            self.assertGreater(stats["dropped"], 0)
            self.assertEqual(stats["delivered"] + stats["dropped"], 100)
            ids = [sock.recv(1)[0] for _ in range(stats["delivered"])]
            self.assertEqual(len(set(ids)), len(ids))
            # Scheduling can change arrival order. Only the loss pattern is reproducible.
            delivered[direction] = set(ids)
        return delivered

    def test_seeded_loss_and_jitter(self):
        packets = self.stress(11)
        self.assertNotEqual(packets["up"], packets["down"])
        self.assertEqual(packets, self.stress(11))
        self.assertNotEqual(packets, self.stress(12))

    def test_capacity_failures_abort_the_run(self):
        for cap in ("MAX_CLIENTS", "MAX_PENDING"):
            with self.subTest(cap=cap), patch("network." + cap, 0):
                with self.assertRaisesRegex(RuntimeError, "relay failed"):
                    with Relay("direct", 1, port=0, backend=self.backend) as relay:
                        self.endpoint().sendto(b"join", relay.address)
                        relay._thread.join(timeout=2)


if __name__ == "__main__":
    unittest.main()
