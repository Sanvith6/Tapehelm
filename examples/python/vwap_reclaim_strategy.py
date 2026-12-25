"""Zero-float integer VWAP reclaim strategy example for Tapehelm Python SDK."""

import tapehelm


class VwapReclaimStrategy:
    def __init__(self, symbol: str = "NIFTY26DECCE", qty: int = 10) -> None:
        self.symbol = symbol
        self.qty = qty
        self.cum_pv = 0
        self.cum_v = 0
        self.position = 0
        self.seq = 0

    def on_tick(self, tick: tapehelm.Tick) -> list[tapehelm.OrderIntent]:
        self.cum_pv += tick.last_price_e4 * max(1, tick.volume % 100)
        self.cum_v += max(1, tick.volume % 100)
        vwap_e4 = self.cum_pv // self.cum_v
        self.seq += 1
        if self.position == 0 and tick.last_price_e4 > vwap_e4 + 5000:
            self.position = self.qty
            return [tapehelm.OrderIntent(f"vr-buy-{self.seq}", self.symbol, "BUY", self.qty)]
        if self.position > 0 and tick.last_price_e4 < vwap_e4 - 5000:
            sell_qty = self.position
            self.position = 0
            return [tapehelm.OrderIntent(f"vr-sell-{self.seq}", self.symbol, "SELL", sell_qty)]
        return []

    def on_bar(self, bar: tapehelm.Bar) -> list[tapehelm.OrderIntent]:
        return []

    def on_fill(self, fill: tapehelm.Fill) -> None:
        print(f"fill id={fill.client_order_id} qty={fill.fill_qty} px_e4={fill.fill_price_e4} fee_p={fill.fee_paise}")


if __name__ == "__main__":
    runner = tapehelm.ReplayRunner()
    for scenario in ("expiry-gamma-spike", "rate-limit-429-storm"):
        report = runner.run_chaos(scenario, ticks=500, seed=20260401, strategy=VwapReclaimStrategy())
        print(f"[{scenario}] fills={report.fills} net_pnl_p={report.net_pnl_paise} p99_ns={report.p99_ns} hash={report.final_state_hash[:16]}")
