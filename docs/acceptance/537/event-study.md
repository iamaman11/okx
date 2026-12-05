# Independent event study — additive acceptance register (#537, #684)

| Action | Code | Draft CI witnesses | Ready CI | Installed | Physical MCP |
| --- | --- | --- | --- | --- | --- |
| `research.event_study` | Y | Pending | Pending | Pending | Pending |

A single pinned SPOT OHLCV port, one causal Boolean/Event condition, an independent future close-to-close return horizon, event/non-event/baseline summaries and authenticated row pagination. Export reexecutes all observations from SHA-verified data. No technical indicator requirement, position, order, economic model, statistical significance or historical publication-time claim. Evidence requires exact accepted HEAD and live numerical oracle separately.

Draft CI [47542043071](https://github.com/iamaman11/okx/actions/runs/47542043071) on `51f2034`: Rust event oracle, future invariance, pinned replay/export, pagination and service tests passed; overall failure at MCP tools/list description (verified capture versus caller bars). Corrected description without widening page budget or weakening schema checks; added independent synthetic 1h six-bar decline / 24-bar outcome oracle and manifest cohort partition rejection. New HEAD CI and physical acceptance remain pending.
