"""Small counterexamples for the public scorer. No DSH or network access."""

import unittest

from report import score, summarize

CASE = dict(id="pallets__flask-5014", issue=5010, visible=[1], held=[2])


def trial(lane, visible, replay):
    return dict(
        lane=lane,
        stage="passed" if visible == ".." else "test",
        patch="present",
        visible=visible,
        replay=replay,
        miss=100,
        hit=50,
        output=10,
        tokens=160,
    )


def pair(first, second, choice="minimal"):
    return dict(
        candidates=[trial("minimal", *first), trial("robust", *second)],
        targets=1,
        winner=choice,
        arm="P",
        responses=[None, None],
        delivery_us=50,
        e2e_us=100,
    )


class Decision(unittest.TestCase):
    def test_replay_cannot_switch_to_a_better_patch(self):
        raw = pair(("..", "..F"), ("..", "..."))
        row = score(CASE, raw)
        self.assertEqual(
            (row["any_pass"], row["final_pass"], row["regressions"]), (1, 0, 1)
        )
        with self.assertRaises(AssertionError):
            score(CASE, dict(raw, winner="robust"))

    def test_previously_failing_target_is_not_a_regression(self):
        row = score(CASE, pair(("F.", "F.."), ("..", "..."), "robust"))
        self.assertEqual((row["any_regression"], row["final_pass"]), (0, 1))

    def test_abstention_keeps_both_costs_and_observed_regressions(self):
        row = score(CASE, pair(("F.", "F.."), (".F", ".F."), None))
        self.assertEqual(
            (row["selected"], row["regressions"], row["any_regression"]), (0, 0, 1)
        )
        self.assertEqual(
            (row["tokens"], row["cost_units"], row["uncached_units"]),
            (320, 28200, 38000),
        )
        self.assertEqual(summarize([row] * 20)["e2e_us"], 2000)

    def test_incomplete_check_cannot_count_as_pass(self):
        row = score(CASE, pair(("..", "..?"), ("F.", "F..")))
        self.assertEqual(
            (row["unknown"], row["final_pass"], row["regressions"]), (1, 0, 0)
        )

    def test_skipped_lane_costs_nothing(self):
        raw = pair(("..", "..."), ("F.", "F.."))
        raw["arm"] = "A"
        raw["responses"].pop()
        raw["candidates"][1] = dict(
            lane="robust", stage="skipped", visible=None, replay=None, patch=None
        )
        self.assertEqual(score(CASE, raw)["requests"], 1)

    def test_p95_is_the_nineteenth_of_twenty(self):
        row = score(CASE, pair(("..", "..."), ("..", "...")))
        times = summarize([dict(row, e2e_us=i) for i in range(20, 0, -1)])
        self.assertEqual((times["median_us"], times["p95_us"]), (10.5, 19))


if __name__ == "__main__":
    unittest.main()
