"""End-to-end unittest suite for the Tapehelm PyO3 Python SDK."""

from __future__ import annotations

import pathlib
import unittest

import tapehelm


class RecordingStrategy:
    """Deterministic zero-float strategy recording callbacks."""

    def __init__(self) -> None:
        self.ticks_seen: int = 0
        self.bars_seen: int = 0
        self.fills_seen: list[tapehelm.Fill] = []
        self._submitted: bool = False

    def on_tick(self, tick: tapehelm.Tick) -> list[tapehelm.OrderIntent]:
        self.ticks_seen += 1
        if not self._submitted and self.ticks_seen == 3 and tick.best_ask_e4 > 0:
            self._submitted = True
            return [
                tapehelm.OrderIntent(
                    client_order_id="py-sdk-buy-1",
                    symbol="NIFTY26DECCE",
                    side="BUY",
                    qty=5,
                )
            ]
        return []

    def on_bar(self, bar: tapehelm.Bar) -> list[tapehelm.OrderIntent]:
        self.bars_seen += 1
        return []

    def on_fill(self, fill: tapehelm.Fill) -> None:
        self.fills_seen.append(fill)


class TapehelmSdkTests(unittest.TestCase):
    def test_replay_runner_determinism_and_callbacks(self) -> None:
        runner = tapehelm.ReplayRunner()
        s1 = RecordingStrategy()
        s2 = RecordingStrategy()

        r1 = runner.run_chaos("expiry-gamma-spike", ticks=200, seed=42, strategy=s1)
        r2 = runner.run_chaos("expiry-gamma-spike", ticks=200, seed=42, strategy=s2)

        self.assertEqual(r1.final_state_hash, r2.final_state_hash)
        self.assertEqual(r1.net_pnl_paise, r2.net_pnl_paise)
        self.assertEqual(r1.fees_paise, r2.fees_paise)
        self.assertEqual(r1.orders_submitted, r2.orders_submitted)
        self.assertEqual(r1.fills, r2.fills)
        self.assertGreaterEqual(r1.orders_submitted, 1)
        self.assertGreaterEqual(r1.fills, 1)
        self.assertEqual(s1.ticks_seen, r1.ticks)
        self.assertGreater(s1.bars_seen, 0)
        self.assertEqual(len(s1.fills_seen), 1)
        self.assertEqual(s1.fills_seen[0].client_order_id, "py-sdk-buy-1")

    def test_run_audit_csv_matches_daily_loss_cap_delta(self) -> None:
        fixture = pathlib.Path(__file__).resolve().parents[2] / "tests" / "fixtures" / "sample_console_tradebook.csv"
        report = tapehelm.run_audit_csv(str(fixture), max_daily_loss_inr=3000)

        self.assertEqual(report["revenge_trades"], 2)
        cfs = {entry["rule"]: entry for entry in report["counterfactuals"]}
        self.assertIn("DailyLossCap", cfs)
        self.assertEqual(cfs["DailyLossCap"]["delta_paise"], 849325)

    def test_unknown_chaos_scenario_raises_runtime_error(self) -> None:
        runner = tapehelm.ReplayRunner()
        with self.assertRaises(RuntimeError):
            runner.run_chaos("nonexistent-scenario", ticks=10, seed=1, strategy=RecordingStrategy())

    def test_run_parquet_is_deterministic(self) -> None:
        import tempfile

        runner = tapehelm.ReplayRunner()
        with tempfile.TemporaryDirectory() as td:
            pq_path = runner.write_sample_parquet(td, ticks=40, seed=2026)
            s1 = RecordingStrategy()
            s2 = RecordingStrategy()
            r1 = runner.run_parquet(pq_path, strategy=s1)
            r2 = runner.run_parquet(pq_path, strategy=s2)
            self.assertEqual(r1.ticks, 40)
            self.assertEqual(r1.final_state_hash, r2.final_state_hash)
            self.assertEqual(r1.fills, r2.fills)
            self.assertEqual(r1.fills, 1)


if __name__ == "__main__":
    unittest.main()
