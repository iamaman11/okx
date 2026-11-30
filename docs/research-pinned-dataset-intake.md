# P1-C3 — public closed-SPOT candle intake for immutable Research datasets

Governing capability scope: [#537](https://github.com/iamaman11/okx/issues/537)
and [#684](https://github.com/iamaman11/okx/issues/684). The preceding
two-instrument portfolio and frozen transfer contracts remain in
[`research-portfolio-validation.md`](research-portfolio-validation.md) and
[`research-portfolio-anchor-transfer.md`](research-portfolio-anchor-transfer.md).

**Acceptance status: P1-C3 CODE, Research-only Windows CI, CONTROL installation,
Edge and authenticated physical canary PASS on 2026-11-30.** See the
[exact-tree CI](https://github.com/iamaman11/okx/actions/runs/46337314646),
[Research-only CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7266565922),
[Edge deployment](https://github.com/iamaman11/okx/actions/runs/46337884486) and
[physical proof](https://github.com/iamaman11/okx/issues/537#issuecomment-7266621762).
This is **not** proof of historical profitability or actual venue execution.

## User operation

An analyst requests exactly one native, completed OKX public SPOT OHLCV
window through `research.pin_dataset`. Research retrieves the source, checks
that every bar is individually exchange-confirmed closed (`confirm=1`),
validates the native time grid, and publishes bounded, immutable, SHA-256
content-addressed pages and a `okx.research.dataset/398.2` manifest in the
**existing Research evidence store**. The returned artifact identifier can
then be supplied as `primary.artifact_id` / `secondary.artifact_id` to the
existing typed P1-B1, P1-C1 or P1-C2 work actions.

No user-supplied candle arrays, arbitrary upload paths, new storage service,
database, Engine/financial SQLite access, account key, order path, or trading
authority is involved. Capturing a source is a Research artifact side effect,
**not** a venue write or a real trade.

### Strict public request

```json
{
  "action": "pin_dataset",
  "idempotency_key": "closed_btc_1h_window_001",
  "instrument": "BTC-USDT",
  "timeframe_ms": 3600000,
  "start_ms": 1795564800000,
  "end_ms": 1795777200000
}
```

The example is illustrative; the caller must select an actually closed,
available time window. The request shape is deliberately small:

| Field | Required strict contract |
| --- | --- |
| `idempotency_key` | 8–128 ASCII characters from `[A-Za-z0-9_-]`; retries with identical work reuse the existing job |
| `instrument` | One OKX SPOT `BASE-QUOTE` instrument, not SWAP/FUTURES/options |
| `timeframe_ms` | Exactly one supported native interval: `60000`, `180000`, `300000`, `900000`, `1800000`, `3600000`, `14400000`, `86400000` |
| `start_ms`, `end_ms` | UTC epoch milliseconds, half-open `[start_ms,end_ms)`, exactly aligned to `timeframe_ms` |
| Derived bar count | 30–8192 native bars, each source bar closed before capture; any gap/repeat/nonfinite or malformed OHLCV fails |

Unknown or conflicting fields are rejected by the typed Edge and Research
boundaries. The operation does not accept caller-defined `source`, `volume`,
OHLCV, timezone, financing, fee or graph fields. This keeps provenance
independent of user-controlled market data.

### Job and result

The operation uses existing durable Research admission, `status`,
idempotency and retained immutable results. Submit `pin_dataset`, poll the
returned Research `job_id` with `research.status`, then request
`research.result(view="summary")` or `research.result(view="export")`.
Read the published `dataset_artifact` (`sha256:<digest>`) and use that value
in a subsequent portfolio source port. A pair of instruments needs **two
independent pin jobs**, aligned to the same native window and common quote.
For frozen transfer targets, prepare four or more source windows as required
by the existing two-to-four target-pair contract.

The bounded summary identifies `schema`, `kind`, `artifact_id` (same source
identity as `dataset_artifact`), `dataset_hash`, `bar_count`, instrument,
timeframe, interval, source and the explicit partial-quality flags. Export
must read and verify every source page and the manifest SHA again, and
report its own `dataset_source_sha_verified` result. Neither view converts
`confirm=1` into a historical publication timestamp.

The published manifest must bind instrument, timeframe, half-open source
window, exact count, chronological time/price/volume basis, confirmed-closed
public OKX source identity, chunk SHA, total dataset hash and SPOT economic
basis. The existing `pinned_dataset` verifier must accept it without a
special-case compatibility path. Changing the source or one byte of a page
cannot silently preserve the same SHA artifact identity.

### Failure modes and limits

Before source access, reject unsupported SPOT products, malformed or
misaligned periods, unclosed windows and bar counts outside the quota with
typed errors. During capture fail closed on insufficient history, missing
interior bars, mixed or duplicate timestamps, unconfirmed candles, source
faults, malformed OHLCV or a hash/evidence mismatch. Reuse the existing
Research CPU/memory/job lease, bounded network retry/cancellation policy,
atomic exclusive artifact publication and readback verification; do not
invent a second scheduler or manually create manifest files in the UI.

Stable diagnostics include `research.pin_dataset.idempotency_key:INVALID`,
`research.pin_dataset.instrument:SPOT_REQUIRED`,
`research.pin_dataset.timeframe_ms:UNSUPPORTED`,
`research.pin_dataset.range:INVALID_GRID`,
`research.pin_dataset.range:RESOURCE_LIMIT`,
`research.pin_dataset.range:NOT_CLOSED`, and source integrity errors such as
`PIN_DATASET_INCOMPLETE_GRID` / `PIN_DATASET_INVALID_OHLCV`. These are
Research failures, never a fallback to synthetic prices or a missing bar.

The retained source availability is
`closed_bar_confirmed_publication_time_unverified`. A `confirm=1` historical
bar is **not evidence of its precise historical publication instant**;
therefore source and downstream economics continue to report
`historical_publication_verified=false` and `quality=partial`. Authentic
public OHLCV and modelled next-open fills do not establish historical venue
execution or future profit.

## Discoverable, bounded capabilities

Existing `research.capabilities` without `section` retains its legacy full
descriptor for compatible consumers. It should not accumulate more fields:
the **standard fast discovery request** is:

```json
{"action":"capabilities","section":"overview"}
```

The compact overview advertises typed section names without inlining every
schema descriptor. Request `{"action":"capabilities","section":"pin_dataset"}`
for the intake contract; other supported sections expose their own bounded
descriptors. All section names are strictly enumerated at Edge, and unknown
names fail rather than returning clipped or misleading partial catalogs.
Source preparation, capability discovery and downstream model execution
continue through the **one** existing Research owner.

## Acceptance gates (independent)

1. Native/Edge schema parity, unexpected-field rejection, exact instrument,
   duration, grid, bar count, closed-window and idempotency controls.
2. Source fixture with interior gap, duplicate/unconfirmed candle, wrong
   volume/quote basis, malformed OHLCV, changed content and partial capture;
   no malformed dataset may be admitted or published as verified.
3. SHA-256 manifest/page compatibility with the existing P1-B1/C1/C2
   verifier, exact readback and results after cancellation/restart.
4. Full analyst journey: independently pin BTC-USDT and ETH-USDT on one
   closed grid; submit the two source artifact IDs to an existing portfolio
   Research job; read immutable summary, paginated fills/equity and complete
   semantic export; reject forged cursors and cross-source mismatch.
5. Ready CI/Windows component, Research-only CONTROL installation, guarded
   Edge deployment, authenticated live MCP capture and model replay, and
   unchanged Engine process/binary identity. Any unperformed gate remains
   explicitly pending; none can be inferred from unit tests.

The CI timing target is **1–3 minutes**, with a hard ceiling of **5 minutes**.
The previous accepted P1-C2 run [#46328588925](https://github.com/iamaman11/okx/actions/runs/46328588925)
lasted 4m18s. Its longest required job was `research-component-windows`
(3m37s): source/test cache setup 68s, actual signed release build/package
2m18s, final upload/cleanup about 11s. Research owner and IPC jobs took
3m20s and 3m16s. These are measured latency baselines, **not** grounds
to skip the exact Windows component or independent IPC/Clippy witnesses.
