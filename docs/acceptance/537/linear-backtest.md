# Linear backtest — acceptance register (#537, #684)

| Action | Code | Draft CI witnesses | Ready CI | Installed | Physical MCP |
| --- | --- | --- | --- | --- | --- |
| `research.linear_backtest` | Y | Native PASS, Edge pending | Pending | Pending | Pending |
| `research.mixed_backtest` | Y | Native PASS, Edge pending | Pending | Pending | Pending |
| `research.dated_source` | Y | Pending | Pending | Pending | Pending |
| `research.dated_backtest` | Y | Pending | Pending | Pending | Pending |

Same-quote Linear-only scenario. SHA-pinned experiment inputs with captured reference and observed funding events. Signed contract quantities, modeled variation settlement, explicit margin assumptions, closed-bar funding proxy, independent chronological partitions and full semantic replay. No venue liquidation or trading authority. Native proof at ca89ab6; new public contract acceptance pending.

Mixed study uses the same capital and clock for cash-backed SPOT and Linear SWAP, with no SPOT collateral assumption. Draft #47578734634 at `8eeff1e` passed the native mixed ledger oracle, native durable job/replay fixture, protocol fixtures and Edge strict action validation. Full Edge check failed in the overview fixture; no installed or physical acceptance claimed.

2026-12-06 physical regression: actual OKX ordinary Linear FUTURES uses `BTC-USD_UM-261225`, family `BTC-USD_UM`, underlying `BTC-USD`, settlement `USD`, `ruleType=normal`, `ctVal=0.01 BTC`, `ctMult=1`, `lotSz=0.01`. The previous contract rejected this symbol before admission. The corrected shared dated identity preserves venue family and symbol separately from quote currency; raw reference must verify family, underlying, normal rule, unit and settlement. XPERP is excluded. No implicit USD/USDT conversion or changes to SPOT/SWAP validators. Physical acceptance pending new CI and forward deployment; live capture not claimed.
