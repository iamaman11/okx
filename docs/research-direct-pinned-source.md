# Direct pinned analytical sources (#667)

`research.pin_dataset` accepts a SPOT or SWAP symbol and a bounded exact closed candle grid (30–8192 bars, supported native timeframes). A SWAP candidate requires the current public live Linear reference before the first candle GET. Inverse or unsupported contracts fail closed; dated futures use existing `dated_source`. No strategy, funding capture, simulated trade, account or Engine is needed.

The existing immutable dataset manifest owns the verified OHLCV page digests, source identity and (for Linear SWAP) the linked raw reference capture. The existing public reference decoder independently rechecks the retained raw bytes; metadata and contract units must agree. SPOT volume is base asset, Linear volume is contracts. Funding is absent, not a measured zero. Current reference is not proof of historical contract specifications or first venue publication time.

Use the dataset artifact from the pin job's summary, not its job-result wrapper, as an analytical source port. Summary and export expose the economic basis and reference verification. Event, multivariate and hypothesis studies reuse the same graph source reader. The existing economic experiment inputs remain separately verified for economic replay; a direct source cannot bypass funding or execution requirements, and existing SPOT-only readers remain restricted. No new schema registry, service, dependency or storage. Existing reachability follows the dataset's reference link and pages.

Acceptance: exact-grid and recorded public GET tests, raw reference verification, direct event study semantic replay, restart, source reachability, forged reference/unit denial, inverse denial before candle I/O, MCP owner and schema parity. Full CI and physical acceptance remain pending.
