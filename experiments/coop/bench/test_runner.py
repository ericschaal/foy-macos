import hashlib
import json
from pathlib import Path
import tempfile
import unittest

import fixture
import report
import run


class BenchTests(unittest.TestCase):
    def test_pinned_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "fixture"
            path.write_bytes(b"fixture")
            digest = hashlib.sha256(b"fixture").hexdigest()
            self.assertEqual(fixture.checked(path, digest), b"fixture")
            path.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                fixture.checked(path, digest)

    def test_schedule(self):
        self.assertEqual(list(run.trials(case=["logic"])), [])
        runs = list(run.trials(case=["inventory"], repeat=2))
        self.assertEqual([(r["variant"], r["seed"]) for r in runs],
                         [("stock", 7), ("guest", 7), ("guest", 8), ("stock", 8)])
        self.assertTrue(all(r["pieces"] == r["rows"] == 0 for r in runs))
        for invalid in [dict(players=4), dict(rows=-1), dict(pieces=0), dict(repeat=101), dict(case=["joining"], pieces=50),
                        dict(case=["restore"], pieces=50), dict(case=["restore"], players=3),
                        dict(case=["rejoin"], rows=0)]:
            with self.assertRaises(ValueError):
                list(run.trials(**invalid))

    def test_packed_variant_requires_two_live_peers_and_time_for_the_request(self):
        for case in ("world", "items", "ownership", "inventory", "rejoin", "logic"):
            with self.assertRaisesRegex(ValueError, "live scene"):
                list(run.trials(case=[case], variant=["packed"]))
        for case in ("joining", "restore", "stalled"):
            with self.assertRaisesRegex(ValueError, "640 pieces"):
                list(run.trials(case=[case], variant=["packed"], pieces=350))
            self.assertEqual(next(run.trials(case=[case]))["pieces"], 210)
        runs = list(run.trials(case=["adaptive"], variant=["both", "packed"], pieces=351))
        self.assertEqual([r["variant"] for r in runs], ["both", "packed"])
        self.assertTrue(all(run.patched(role, "packed") for role in ("host", "guest1")))

    def test_packed_room_rate_counts_requests_and_deliveries(self):
        stats = {d: dict(attempted=1, delivered=1, dropped=0) for d in ("up", "down")}
        logs = dict(host='PEER {"peakSends":200}', guest1='PEER {"peakSends":50}')
        with self.assertRaisesRegex(ValueError, "500 application messages"):
            run.summarize(logs, "adaptive", "packed", 350, stats)

    def test_unity_scene_compares_the_same_two_patched_players(self):
        pair = list(run.trials(case=["scene"], repeat=2))
        self.assertEqual([r["variant"] for r in pair], ["both", "packed", "packed", "both"])
        self.assertTrue(all((r["pieces"], r["rows"]) == (350, 0) for r in pair))
        large, = run.trials(case=["scene"], pieces=5053, variant=["packed"])
        self.assertEqual(large["pieces"], 5053)
        multi, = run.trials(case=["scene"], players=3, variant=["packed"])
        self.assertEqual(multi["players"], 3)
        for invalid in [dict(players=3), dict(pieces=30), dict(variant=["stock"]), dict(pieces=5053),
                        dict(pieces=10001, variant=["packed"])]:
            with self.assertRaises(ValueError):
                list(run.trials(case=["scene"], **invalid))

    def test_scene_tracks_assembly_and_exact_receipts(self):
        host = dict(batches=88, digest="same", maxBytes=602, pending=16, pongs=1)
        guest = dict(batches=88, digest="same", created=350, online=197, drainMs=2100, peakDispatch=4)
        run.check_scene(host, guest, "packed", 350)
        control = {**host, "batches": 0}
        run.check_scene(control, {**guest, "batches": 0}, "both", 350)
        with self.assertRaisesRegex(ValueError, "pacing"):
            run.check_scene({**host, "pongs": 0}, guest, "packed", 350)
        with self.assertRaisesRegex(ValueError, "dispatch"):
            run.check_scene(control, {**guest, "batches": 0, "peakDispatch": 1}, "both", 350)
        with self.assertRaisesRegex(ValueError, "Control"):
            run.check_scene(host, guest, "both", 350)
        for key, value in (("batches", 87), ("digest", "other"), ("created", 349), ("online", 196), ("drainMs", 0)):
            with self.assertRaises(ValueError):
                run.check_scene(host, {**guest, key: value}, "packed", 350)
        for key, value in (("maxBytes", 1000), ("pending", 17)):
            with self.assertRaises(ValueError):
                run.check_scene({**host, key: value}, guest, "packed", 350)

    def test_matrix_requires_one_complete_build(self):
        records = [dict(**r, peers=dict.fromkeys(range(r["players"])), patch="a", server="b")
                   for r in run.baseline()]
        self.assertEqual(len(records), 222)
        report.groups(records, full=True)
        with self.assertRaisesRegex(ValueError, "full baseline"):
            report.groups(records[:-1], full=True)
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            report.groups(records + records[:1])
        records[-1]["server"] = "other"
        with self.assertRaisesRegex(ValueError, "one server"):
            report.groups(records)

    def test_reports_require_matching_clocks_counts_and_patches(self):
        stats = {d: dict(attempted=5, delivered=4, dropped=1) for d in ("up", "down")}

        def log(patched, stamps, times, samples):
            peer = dict(patched=patched, extra=int(patched), peak=1, resends=2, p99TickMs=0.1)
            world = dict(stamps=stamps, extraBuildings=int(patched), motionTimes=times, motionSent=3, movements=samples,
                         scans=0, pongs=0, lastRttMs=0, waits=10)
            return "PEER " + json.dumps(peer) + "\nWORLD " + json.dumps(world)

        logs = dict(host=log(False, [10] * 14, [0, 200, 400], []),
                    guest1=log(True, [20] * 7 + [50] * 7, [10, 450], [0, 2]))

        def result():
            return run.summarize(logs, "world", "guest", 2, stats)

        trial = result()
        peer = trial["peers"]["guest1"]
        self.assertEqual((peer["createSpanMs"], peer["p95Ms"], peer["motionGapMs"]), (30, 40, 440))
        trial["peers"]["guest2"] = dict(peer, createSpanMs=80, motionReceived=3)
        summary = report.metrics([trial])
        self.assertEqual((summary["spanMs"], summary["motionMissed"], summary["drops"]), (80, 1, 2))
        for failure, bad in [("clocks", log(True, [0] * 14, [], [])),
                             ("movement", log(True, [20] * 14, [700], [-1])),
                             ("movement", log(True, [20] * 14, [500, 700], [2, 2])),
                             ("counts", log(True, [20] * 13, [], [])),
                             ("patch", log(False, [20] * 14, [], [])),
                             ("disabled", logs["guest1"] + "\n[FoyCoop] Support ordering disabled after Exception"),
                             ("one PEER", logs["guest1"] + "\nPEER {}")]:
            logs["guest1"] = bad
            with self.assertRaisesRegex(ValueError, failure):
                result()
        stats["up"]["attempted"] += 1
        with self.assertRaisesRegex(ValueError, "unaccounted"):
            result()

    def test_item_physics_checks_arrival_order_and_temporary_falls_on_all_peers(self):
        self.assertEqual([r["variant"] for r in run.trials(["items"])], ["stock", "host", "both"])
        self.assertEqual(next(run.trials(["items"], players=4))["players"], 4)
        peers = {role: dict(host=role == "host", owner=2, earlyY=.065, lateY=.065, minY=.065,
                            topY=.135, bottomY=.065, floorFirst=True, dropSeconds=3.5)
                 for role in ("guest1", "guest2", "host")}
        run.check_items(peers, "host")
        for role, key, wrong in (("guest1", "floorFirst", False), ("host", "owner", 1), ("guest1", "minY", -.003),
                                 ("guest2", "floorFirst", False), ("guest1", "topY", .065), ("host", "bottomY", .135),
                                 ("host", "dropSeconds", 0), ("guest1", "dropSeconds", 10),
                                 ("guest1", "lateY", -2.965), ("host", "earlyY", -2.965)):
            good = peers[role][key]
            peers[role][key] = wrong
            with self.assertRaises(ValueError):
                run.check_items(peers, "both")
            peers[role][key] = good
        for peer in peers.values():
            peer.update(earlyY=-2.965, lateY=-2.965, minY=-2.965, floorFirst=False, gap=.5)
        run.check_items(peers, "guest")
        peers["guest1"]["gap"] = .1
        with self.assertRaisesRegex(ValueError, "250 ms"):
            run.check_items(peers, "stock")

    def test_split_requires_late_floor_transfer_and_real_release(self):
        with self.assertRaisesRegex(ValueError, "players 3"):
            list(run.trials(case=["split"]))
        with self.assertRaisesRegex(ValueError, "30 pieces"):
            list(run.trials(case=["split"], players=3, pieces=29))
        for requested, expected in ((None, 90), (990, 990)):
            trial = next(run.trials(case=["split"], players=3, pieces=requested))
            self.assertEqual((trial["pieces"], trial["rows"]), (expected, 0))
        for variant, target in (("sender", "guest1"), ("receiver", "guest2")):
            with self.assertRaisesRegex(ValueError, "split"):
                list(run.trials(case=["items"], variant=[variant], players=3))
            roles = ("host", "guest1", "guest2")
            self.assertEqual([r for r in roles if run.patched(r, variant)], [target])
        plank = dict(owner=3, earlyY=.065, lateY=-2.965, minY=.065, floorFirst=False, gap=.7)
        peers = {role: plank.copy() for role in ("host", "guest1", "guest2")}
        run.check_split(peers, "both")
        for role, key, wrong in (("guest2", "floorFirst", True), ("guest2", "minY", -.2),
                                 ("guest1", "lateY", .065), ("host", "owner", 2), ("guest1", "minY", -.1),
                                 ("guest2", "gap", .1), ("guest1", "earlyY", -2.965)):
            with self.assertRaises(ValueError):
                run.check_split({**peers, role: {**plank, key: wrong}}, "guest")
        for peer in peers.values():
            peer["earlyY"] = -2.965
        run.check_split(peers, "host")

    def test_demolition_depends_on_owner_motion_and_final_delivery(self):
        body = dict(owner=2, gap=.23, earlyY=.065, lateY=-2.965, sleptInAir=False, landingReceived=True)
        peers = dict(host=body.copy(), guest1=body.copy())
        run.check_demolition(peers, "guest")
        for role, key, wrong in (("guest1", "gap", .5), ("guest1", "sleptInAir", True),
                                 ("host", "landingReceived", False), ("host", "lateY", -.26)):
            with self.assertRaises(ValueError):
                run.check_demolition({**peers, role: {**body, key: wrong}}, "both")
        with self.assertRaisesRegex(ValueError, "Unpatched"):
            run.check_demolition(peers, "stock")
        peers["guest1"].update(sleptInAir=True, lateY=-.26)
        run.check_demolition(peers, "host")

    def test_join_handoff(self):
        host = [dict(Request=t+10, Grant=t+12, Confirm=t+90, Resumed=0) for t in (100, 800)]
        guest = [dict(Ask=t, Apply=t+60, Usable=t+170, Queue=11) for t in (100, 800)]
        def result():
            logs = dict(host="JOIN " + json.dumps(host), guest1="JOIN " + json.dumps(guest))
            return run.join_times(logs, [20] * 7 + [300] * 7, [50] * 7 + [380] * 7)
        self.assertEqual(result()["early"], dict(queue=11, requestMs=10, hostMs=2, replyMs=48, grantMs=60,
                                                 usableMs=170, confirmMs=90, hostResumed=False, overlapMs=0))
        host[1].update(Resumed=2812, Confirm=2912)
        self.assertEqual(result()["late"]["overlapMs"], 100)
        host[1]["Confirm"] = 0
        with self.assertRaisesRegex(ValueError, "Incomplete"):
            result()
        guest[0]["Ask"] = 310
        with self.assertRaisesRegex(ValueError, "active"):
            result()


if __name__ == "__main__":
    unittest.main()
