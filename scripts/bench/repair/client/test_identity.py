"""No process or SDK needed to check identity-study gates and ordering."""
import copy
import itertools
import unittest

import identity_plan as plan
import verify


class IdentityChecks(unittest.TestCase):
    def test_pairing_and_traces(self):
        cases = plan.schedule("full")
        self.assertEqual(len(cases), 16)
        blocks = [cases[i:i+4] for i in range(0, 16, 4)]
        orders = ["".join(c["arm"] for c in block) for block in blocks]
        self.assertEqual(orders, ["ABDC", "CDBA", "BCAD", "DACB"])
        self.assertEqual([block[0]["case"][2] for block in blocks], [1, 2, 3, 41004])
        self.assertCountEqual([s[i:i+2] for s in orders for i in range(3)],
                              ["".join(pair) for pair in itertools.permutations("ABCD", 2)])
        for column in zip(*orders):
            self.assertCountEqual(column, "ABCD")
        history = verify.source()
        for block in blocks:
            self.assertEqual(len({tuple(c["case"][1:]) for c in block}), 1)
            self.assertEqual(len(verify.delays(history, 1024, block[0]["case"][2])), 1024)
            self.assertCountEqual([(c["case"][0], c["identity"]) for c in block],
                                  list(itertools.product("gd", [True, False])))

    def test_warning_mapping_no_unfiltered_fields(self):
        message = b"primary worktree backend failed, using fallback "
        logs = (message+b"\x1b[3mtask\x1b[0m=opaque-id\n"+message+b"path=/private/opaque-id\n"
                +message+b"task=unexpected\n")
        result = plan.fallback_permits(logs, {b"opaque-id": 3})
        self.assertEqual(result, dict(create=[3], remove=[3]))

    def test_debug_quoted_task_matches_but_malformed_id_does_not(self):
        marker = b"primary worktree backend failed, using fallback "
        local = {b"opaque": 4}
        for token in (b'"opaque"', b'opaque'):
            self.assertEqual(plan.fallback_permits(marker+b"task="+token, local)["create"], [4])
        for token in (b'"opaque', b'opaque"', b'""opaque""', b'/other/opaque', b'"unrelated"'):
            self.assertEqual(plan.fallback_permits(marker+b"task="+token, local)["create"], [])

    def test_reject_false_backend_and_incomplete_checkouts(self):
        for cell in plan.schedule("smoke"):
            count = 0 if cell["identity"] else 2
            permits = list(range(1, count+1))
            sdk = cell["case"][0] == "g"
            data = dict(case=cell["case"], arm=cell["arm"], installed={}, outcome="complete",
                        fixture=plan.environment(cell["identity"]), rows=[1, 2], removed=True,
                        audit=dict(git_add=2, git_remove=2, fallbacks=dict(
                            unknown=0, create=count, remove=0, head_reflog=count)),
                        fallback_permits=dict(create=permits, remove=[]) if sdk else None,
                        snapshots={"1": {}, "2": {}} if sdk else {})
            plan.qualify(data, cell, {}, smoke=True)
            bad = copy.deepcopy(data)
            bad["fixture"]["effective"] = not cell["identity"]
            with self.assertRaises(ValueError):
                plan.qualify(bad, cell, {}, smoke=True)
            if sdk:
                data["fallback_permits"]["create"] = [1, 1]
            else:
                data["audit"]["git_remove"] = 1
            with self.assertRaises(ValueError):
                plan.qualify(data, cell, {}, smoke=True)

    def test_prelaunch_limits(self):
        ok = dict(load=8, free=10*1024**3, top=149, builds=0, total=599)
        self.assertTrue(plan.healthy(ok))
        for k, v in dict(load=8.01, free=10*1024**3-1, top=150, builds=1, total=600).items():
            self.assertFalse(plan.healthy(dict(ok, **{k: v})))
