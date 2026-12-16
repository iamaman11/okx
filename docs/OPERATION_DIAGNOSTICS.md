# Operation diagnostics: one read-only entry point

Use the existing MCP tool `diagnostics` with `action: "explain"`. No additional
public tool, log database, financial permission or Engine process is required.

| Known reference | MCP arguments | Evidence owner |
| --- | --- | --- |
| Research job ID (64 lowercase hex) | `{"action":"explain","view":"research","reference":"<job_id>"}` | Research job catalog |
| Original Edge request ID for Research | `{"action":"explain","view":"research","reference":"request:<original_request_id>"}` | Research job catalog |
| Trading intent | `{"action":"explain","view":"operation","account":"<authorized_account>","reference":"intent:<intent_id>"}` | Engine account SQL |
| Original Edge request ID for a new direct `trade.execute` intent | `{"action":"explain","view":"operation","account":"<authorized_account>","reference":"request:<original_request_id>"}` | Engine account SQL |
| Terminal release | `{"action":"explain","view":"operation","account":"<authorized_account>","reference":"terminal_release:<id>"}` | Engine terminal-release trace |
| Protection operation | `{"action":"explain","view":"operation","account":"<authorized_account>","reference":"<operation_reference>"}` | Engine protection trace |

Research stores the original Edge `request_id` in `origin_invocation` when it
admits a new job. Searching `request:<id>` reads the existing 128-entry bounded
job diagnostics projection, including the latest durable subset restored on
startup. It does **not** scan SQL, block the catalog writer, or reconstruct
historical events. `NOT_OBSERVED / UNKNOWN_NOT_RETAINED` means *not in that
window*, **not** “the request had no effect.” If more than one job matches,
`NOT_EVALUATED / AMBIGUOUS_REQUEST_ORIGIN` contains no selected job; use an
exact `job_id`. Older jobs can still be inspected by their ID if retained in
the projection; otherwise the diagnostic cannot infer their state.

Research jobs may also expose bounded `job.diagnostic_evidence`, committed by
the **same job-catalog SQL transitions** that move the job to `running` and
`completed` / `failed`. `queue_wait_ms` is measured only after resource
admission; `source.scope: "research_job_execution"` identifies aggregate
Worker source attempts, replies, errors, aborted futures and cache hits.
These are **not** proven venue HTTP sends: `venue_http_requests` remains
`null`, and a lost source reply does not establish whether an HTTP request
reached the venue. Missing evidence, including a cancellation before resource
admission or a terminal cancellation that wins before source observation, is
unknown, not zero. No extra telemetry write, process or diagnostic database
is on the execution path. Recognized source/cache errors retain their safe
`job.error_code` on restart; arbitrary raw exception text is never echoed.

For live strategies, the existing `strategies.status` includes
`data.runtime_observation`: the last observed turn, bounded failure reason and
timestamps for the current Engine process. `durable=false`, `history=UNKNOWN`
and `financial_effect=NOT_EVALUATED` mean this is **not** an exchange receipt,
durable decision history or proof that a trade did not occur.

For Research and Engine `operation` explain reads, Edge adds
`operation_trace` (`okx.operation-trace-summary/v1`) alongside the untouched
owner `data`. It contains the owner, typed reference kind, current observed
stage, first unproven fact, and safe next action. It is always read-only and
partial: neither a recorded job state nor an Engine SQL intent snapshot proves
complete causal history, exchange execution, or delivery acknowledgments.
It rejects foreign job/intent references instead of summarizing them as
observed.

For a completed, precisely matched Research job, `next_action: "research.result"`
means inspect `research.result` with that `job_id` and `view: "export"` for
immutable artifact checksums, source attribution and reexecution evidence.
An export reporting verified integrity proves the **result**, not the full
request/queue/delivery history. Consequently the separate `operation_trace`
still correctly reports `quality: "partial"`, `history: "UNKNOWN"` and
`first_unproven_fact: "FULL_CAUSAL_HISTORY"`.

If the job ID was not saved, first call the existing `research` tool with
`{"action":"list","limit":20}`. Its read-only `okx.research.jobs/v1`
catalog page lists retained jobs with `job_id`, state, creation time,
result/decision artifact IDs, pin state and expiration time. Follow
`next_cursor` using `{"action":"list","limit":20,"cursor":"<next_cursor>"}`;
it is the exact 64-character lowercase ID of the last returned job, not a
page number or arbitrary filter. Pages are ordered by creation time and ID,
newest first; an unknown/stale cursor fails explicitly. The list has no
account selection, trading authority or market/source read. Select a job ID
before requesting its result, decision or bounded explanation.

Research graph preflight failures retain `data: null` and do not create a job.
For native code `GRAPH_OPERATOR_NOT_INCREMENTAL`, Edge adds a bounded
`diagnostic: {stage: "graph_preflight", step_id, operator}` and
`next_action: "choose_supported_graph_operator"` **only** when the native
step and operator match the strict known contract. Raw failure messages are
never exposed by this projection; other errors retain generic diagnostics.

## Native Engine failures: finite public reason codes

The Engine `AgentResponse.failure.code` and `.message` expose only reviewed,
fixed owner codes. Unrecognized native, storage, OS or exchange error text is
collapsed to `OWNER_FAILURE` without echoing the original detail. For example,
`ACCOUNT_STORAGE_UNAVAILABLE` is a bounded classification even when the
underlying storage error contains a private path. A recognized OKX source
admission deferral is reported as `MARKET_SOURCE_RETRYABLE` without its variable
detail. This classification does **not** authorize an automatic retry or
establish whether a prior financial send happened.

The Edge additionally validates native failure identifiers against a bounded
uppercase ASCII wire grammar (plus Research's exact legacy
`GLOBAL_RANK_UNIVERSE_LIMIT:512`), rejecting free-form exception text,
multiline errors and invalid retry flags as an invalid native envelope. After an uncertain
mutation, an invalid runtime envelope is `UNKNOWN`, `retryable: false` and
requires inspection of the original intent. Research owns its own named
reasons and strict diagnostic hints; the Edge wire-format check is not a
second Engine-specific reason-code table.

For an unrecognized Engine failure, keep the original request reference and
use the existing read-only `diagnostics.explain` flow above. `OWNER_FAILURE`
is a safe summary, **not** proof that a financial operation was rejected
before sending. Never resubmit a mutation based on this generic code alone.

### Edge Governance and nested business failure boundaries

The existing account-Governance owner and Edge use one typed, finite set of
Governance refusal codes. A nonnative refusal exposes only its recognized
reason and a bounded diagnostic envelope: internal exceptions, arbitrary
`data`, warnings and file paths are not operator evidence. A response without
a verified outcome is **not** successful merely because HTTP completed.

For `accounts.pause`, `accounts.set_limits` and account enrollment, an invalid
owner reply after submission is `UNKNOWN`, `retryable: false`, with no implied
second POST. Inspect the exact original operation and the read-only account
state before deciding what happened. A malformed read-only account-list reply
is a failure, not a fabricated account snapshot.

A native completed transport may still carry a trading business result with
`status: "unknown"`. Edge preserves the bounded intent reference needed for
`trade.status` while keeping the public outcome `unknown`, never `completed`.
Untrusted nested reason text and unrelated owner exception fields do not
become part of that diagnostic receipt. Normal successful Research and Engine
products retain their operation-owned data; this is a failure-boundary rule,
not a new business data store or a second execution authority.

**Identity semantics:** `operation_trace.diagnostic_request_id` is the new
read-only diagnostic call. For a matched Research job,
`operation_trace.origin_request_id` is the **original** request that admitted
the job. For a newly prepared **direct** Engine `trade.execute` intent, the
account SQLite owner commits `edge-request:<id> → intent_id` as a typed
`EDGE_TRADE_PREPARE_ORIGIN` receipt in the **same transaction** as intent
preparation. Engine can therefore resolve `request:<id>` after restart, even
when the original Edge response was lost. The read-only diagnostic then
inspects the durable intent and exposes `resolved_intent_reference`.

`origin_request_id` is `null` for an Engine query by `intent:<id>` because its
original Edge request is not inferred. Automatic strategy execution, legacy
intents, `replace`, `close` and `cancel` do **not** create this one-to-one
request receipt; they require their explicit domain reference. A missing
`request:<id>` receipt is `NOT_OBSERVED / REQUEST_ORIGIN_NOT_RECORDED`, not a
proof of no financial effect. Reuse of one request ID for a different intent
is rejected, never relinked. The receipt is observational only: it does not
authorize a new trade or replace financial idempotency. Do not equate a
diagnostic request ID with the original operation ID.

Recommended incident sequence:

1. Keep the exact original `request_id`, `job_id` or `intent_id` from the
   returned receipt. Do not resubmit an uncertain mutation.
2. Call `diagnostics.explain` with the appropriate owner view, account (for
   trading) and reference. Read `operation_trace.first_unproven_fact` and
   `next_action`, then inspect the owner-specific `data` for exact evidence.
3. If `state` is `NOT_EVALUATED`, treat the outcome as unknown and continue
   with read-only owner-specific diagnostics. This endpoint never authorizes
   trading or retries a Research mutation.

## Invalid MCP arguments: repair the call, not the operation

A rejected `tools/call` argument fails at the Edge with JSON-RPC error
`-32602` before reaching the native owner. Its optional bounded `error.data`
explains **the supplied shape**, not an Engine or Research execution result:

| Field | Meaning for the operator |
| --- | --- |
| `reason_code` | A finite code distinguishing an unsupported action, missing or unrecognized field, wrong type/value or incompatible field combination. |
| `field_path` | The declared schema field to correct (possibly with a bounded array index); `$` means the object or combination as a whole. It never contains an unknown caller-supplied key. |
| `expected` | Short description of the required type, fixed shape or constraint; it is not a verbatim validation exception. |
| `allowed` | When present, a short list of safe schema-declared enum/fixed values; it is intentionally not a complete on-demand capabilities catalog. |
| `next_action` | Finite machine-readable correction hint, not an automatically executed action. |

Field-level `next_action` values are `use_declared_action`,
`supply_required_field`, `remove_unrecognized_field`, `correct_field_type`,
`choose_allowed_value`, `respect_field_constraints`, and
`review_action_requirements`. Call-level values are
`supply_tool_name_and_arguments`, `consult_tools_list`,
`supply_tool_arguments_object`, `inspect_strategy_status_then_supply_confirmation`,
`omit_action_selector`, and `review_declared_tool_schema`.

For example, a rejected `research` invocation may identify `action` with
`reason_code: "UNSUPPORTED_ACTION"` and
`next_action: "use_declared_action"`. Correct the specific field against the
current `tools/list` descriptor, or ask the relevant read-only `capabilities`
action for detailed Research schemas. Do not infer that a **valid** request is
also authorized, admitted, executed or physically accepted: those outcomes
have separate native response fields and diagnostics.

The Edge deliberately omits offending values, arbitrary field names, raw
exceptions, credentials, unknown `oneOf` alternatives and unlimited option
lists from these errors. The fixed `-32602` class applies only to a rejected
call; it is **not** a reason to retry a previously submitted financial or
Research mutation whose outcome is `UNKNOWN`. First inspect the original
intent, idempotency receipt or Research job via read-only owner diagnostics.

Routing and the total of 13 public MCP tools remain unchanged. Changes to
their descriptions or bounded schema diagnostics do not introduce a new
transport, operation or trading authority.

## Native response consistency before operator diagnosis

An owner-authored reply is valid only when its versioned envelope and
request identity are valid **and** its terminal status agrees with its
payload. The Engine's `okx.agent.response/v1` accepts `completed` only
without a failure, and `rejected`/`failed` only with a typed failure and
without a result. The wire uses `Option<serde_json::Value>`: a successful
JSON `null` roundtrips as an absent optional result, so a completed response
cannot require a non-null payload at this generic envelope boundary.
Operation-specific business DTOs remain responsible for required fields.
`result_schema` is independent: existing rejected replies may name the
expected product schema, or omit it.

CONTROL `okx.host-control.result/v1` accepts `PASS` without a failure
(`details` may be absent), or `FAIL` with a failure and no successful
`details`. Its nested operation must also be valid. The read-only CONTROL
bridge binds both `request_id` **and the exact requested operation** before
accepting a result. A same-ID reply for a different operation cannot stand
in for the requested status. The operation check already existed at the
bridge caller; the validator now enforces it at the result-consumption
boundary with an explicit regression test.

These are consistency checks on existing typed envelopes, not new actions,
diagnostic storage or an assertion of physical owner health. An invalid or
unmatched response provides no evidence that a financial mutation did not
happen, and never permits automatic retry of an `UNKNOWN` intent.

## Native finance admission and timing

PLAN reads one strategy definition and its applicable budget in a scoped
snapshot. PREPARE checks the binding in the transaction that creates the
intent. Trade admission passes its absolute monotonic deadline through
governance, planning, capture retries and reservation. Shorter local limits
can still apply. Terminal release is an independent recovery attempt with
one deadline for SQL reads, risk operations and the fresh cohort census.
Durable work and reconciliation can continue after a caller stops waiting.

| Observation | Interpretation |
| --- | --- |
| `BEFORE_ENQUEUE`, `WAIT_EXPIRED` or `DEQUEUED` with `UNIFIED_FINANCE_QUEUE_DEADLINE` | This job never began SQL. Earlier operations on the intent can still have committed. |
| `UNIFIED_FINANCE_QUEUE_FULL` | The bounded FIFO rejected this job before admission. Expired entries occupy slots until drained. |
| Caller disconnect or outer timeout | Check the original identity. A dropped receiver does not cancel accepted work. |
| `UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY` | The original result requires reconciliation. Never use a timer or missing reply to authorize another exchange POST. |

The storage snapshot's `account_sql_timing` covers the **installation** since
owner startup. Compare counter deltas on that same owner. Queue and owner
times are available in microseconds and whole milliseconds. `full` counts
capacity refusals. `lost_replies` counts completed jobs with no receiver.
`writes` keeps cumulative phase times, commit counts, the last instrumented
operation, the slowest commit and the last error. These are bounded observations
shared by accounts. They carry no account identifiers, arguments or SQL text.

`queue_depth` samples occupied FIFO slots at read time. It excludes the
job already executing. Compare with `queue_capacity` and the cumulative
refusal and expiry counters. `recent_us` keeps the last 1,024 completed
jobs (queue, owner) and the last 1,024 instrumented writes (begin, permission,
apply, commit) in independent rolling windows. Each phase reports `count`,
`p50`, `p95`, `p99`, `p99_9` and `max` using nearest rank in microseconds.
Commit includes failed attempts and excludes skipped commits. Empty windows
report null durations. Inspect counts before interpreting the tail. Fewer
than 1,000 observations make p99.9 equal to the maximum. Sorting runs on
the diagnostic reader after releasing the history lock. These installation
statistics cannot identify a particular intent or be summed across phases.

Slow V2 events may also report `wal_before` and `wal_after` as logical
WAL log/checkpointed frame counts (`none` for busy/unavailable; no after
sample for an absent or failed COMMIT). SQLite NOOP observes but does not
perform a checkpoint. The before probe precedes the timed transaction;
the after probe is collected only for slow/error events. `wal_probe_us`
reports their combined measured cost, outside the write-phase timings.
A frontier change can establish observed checkpoint progress, not the time
spent in checkpoint or physical disk flushes; frame counts can reset when
the WAL is reused. Do not treat unavailable data as zero or infer OS cause.

The isolated Windows regression diagnostic `OKX_SQLITE_WAL_DIAGNOSTIC_V1`
uses a scratch file-backed FULL/WAL database with 64 samples per variant.
It compares interleaved durable commits with/without a NOOP observation,
the observation itself, direct file sync on the same volume, explicit
checkpoint, and commits under a small test-only auto-checkpoint threshold.
Triples are p50:p95:max microseconds. The threshold is never applied to
the installation. Direct file sync is an OS/storage comparison, not a
measurement of SQLite's actual flush call. The test asserts semantic
outcomes, not latency thresholds, and is outside the financial matrix.

The same diagnostic emits `OKX_SQLITE_WAL_CONTENTION_V2` for four independent
scratch databases on the same volume. Each arm performs 64 changed FULL
commits (four owners, eight commits per owner in each of two rounds).
The serial arm runs one owner at a time; the pair arm runs two successive
groups of two owners; the concurrent arm runs all four owners. Each
concurrent group starts at a barrier without synchronizing individual
writes. Reverse the 1/2/4 arm order in the second round. All arms use the
same databases with automatic checkpoints disabled only in the scratch
fixture. Verify durable values and zero checkpoint progress. Report
p50:p95:max and total elapsed microseconds separately for each arm. The
middle arm measures the cost of the financial collector's existing
two-owner scheduling choice on the same volume. This tests shared-resource
contention without modifying the financial roster, production concurrency,
or deadlines; a result is not a physical attribution of a historical stall.

For an instrumented transaction lasting at least 250 ms or a failed COMMIT,
`OKX_FINANCE_WRITE_PHASE_V2` records queue wait, BEGIN, authority check, local
application and COMMIT separately. `apply_us` includes local receipt work and
any rollback outside COMMIT. `commit_us=none` means no commit was attempted.
A committed refusal or verified prefix can have `failed_at=apply`. A failed
COMMIT retains the numeric extended SQLite code when available. Timings
measure elapsed time in each call, including descheduling.

A complete history turn with five empty fill pages and one empty bill
page at the same generation and cutoff can commit its cursors and NAV in
one `write.ProjectEmptyCaptureNav` job. Its SQL duration belongs to
`complete_capture_nav`. In this case `history_and_ingest` only measures
the venue reads and preparation. A history success event on its own does
not certify durable coverage. Inspect the stored cursors and NAV. Economic
rows, partial pages and incomplete reads retain independent history commits
before projection so recovery can find any pending fills.

At 250 ms or longer, `OKX_NATIVE_SQL_OPEN_V1` reports the owner open call
and `OKX_NATIVE_SQL_CLOSE_V1` reports the shutdown after draining the queue.
Close totals include the explicit WAL checkpoint, close configuration,
SQLite close and release of the writer and authority leases. Lease durations
use microseconds. A failed checkpoint leaves the shutdown phase at
`CheckpointingWal` and the termination signal unconfirmed.

For a slow Windows sample, correlate `pid` and `observed_unix_us` (time of
logging, zero if unavailable) with a local Windows Performance Recorder trace
of File I/O, Disk I/O and thread scheduling. Inspect the writer's WAL flush,
database writes, checkpoints and execution gaps in the preceding interval.
Correlate the actual thread and files before attributing elapsed time to
storage. Keep raw OS traces private. A long SQLite call alone cannot identify
the physical cause.

For delays before SQL, `execution.census` traces report the failing source
stage and remaining budget. Debug events separate inventory and snapshot
durations and identify reuse of a selected witness. Rate snapshots count
completed local waits, cumulative wait microseconds and late wakeups across
the shared rate backend. Concurrent waits overlap.

For contract Execute, debug events under `execution.admission` identify
planning, preparation, quote binding, reserve census, reserve,
post-HELD observations, BEGIN_POST, sequence inspection, local claims and
venue submission in the trade span. Each completed call reports elapsed
and remaining microseconds, expiry and whether it returned an error. Read
the durable outcome to distinguish a denial or unknown result from success.
A cancelled future can lack a completion event.

The reserve census uses the selected account's authenticated snapshot for
USD/USDT conversion. The post-HELD check reads the account independently.
For `POST_ENTRY_QUOTE_EXPIRED`, the `post_held_source_check` warning reports
the original quote age and age limit in wall-clock milliseconds. It also
reports monotonic microseconds since HELD, the time remaining on the command,
and individual durations for the SQL read, instrument rules, account snapshot
and fee read. These intervals are part of the total since HELD. A command
can have time remaining even when its quote is already too old.

The pending-algo inventory checks the earliest possible admission of its
last required GET against the original deadline. An impossible batch returns
local rate evidence before consuming slots. A feasible batch still competes
for each slot. The same deadline bounds HTTP reads. Neither a partial
inventory nor a pre-HELD snapshot supplies post-HELD authorization. A guard
timeout before consuming the send claim follows durable unsent resolution.
Once transport starts, a timeout can leave the outcome unknown.

Run `cargo run --locked -p okx-native-finance-check -- --known --samples 2`
on a clean tree with the repository's Node dependencies installed. Inspect
each sample's `owner_workload.transfer_totals_us` alongside the raw 64
latencies, 16-way concurrency, 64 replay receipts and 128 ledger legs.
Queue totals across callers overlap. The debug workload has a 240 s ceiling
and a 180 s target. Known-witness runs report PARTIAL. Full resource acceptance
requires the supported direct-process counters. Two runs cannot establish
a whole-suite p95 or a live trading latency guarantee.

For three consecutive full attempts on Windows use
`cargo run --locked -p okx-native-finance-check -- --samples 3`.
Save stdout outside the repository. The collector binds all attempts to
one clean HEAD and tree, requires the complete roster and resource limits
on each attempt and stops on the first failure. Inspect `requested_samples`,
`samples` and `overall` together. An earlier successful sample cannot replace
a later failed attempt. The median excludes builds. A three-run report
does not estimate whole-suite p95.


### Pending-algo rate admission attribution

`OKX_FINANCE_FIXTURE_TOTALS_V2` reports existing rate-wait totals and the
`algo_pending_wait_us` / `algo_pending_wait_count` subset attributed to the
original authenticated `orders-algo-pending` local budget. These counters
cover completed wait futures, including late wakeups, not cancelled futures
or exclusive scenario wall time. The collector rejects subset counters above
the overall totals and retains them only for exact verified witnesses. Manual
cold-reopen fixture paths use the same emission before dropping the original
owner; later independent reopened-owner operations are not included in that
receipt. No request count, rate limit, deadline, census scope or trading
admission changes. Do not infer the exclusive wall-time reduction from the
sum of concurrent waits.


### One-shot account-wide pending-algo inspection

The existing read-only `inspect-venue` command uses one account-wide pending
algo inventory (eight signed category GETs, no `instType` filter) instead of
separate sixteen derivative and eight account-wide GETs. Every retained row
now preserves the exact validated signed instrument class as a Rust enum.
The derivative count is a projection of this same inventory, not an
independent observation. `okx.venue-opening-inventory/v2` reports the actual
account scope count and timestamp once, with `derivative_algo_source` set to
`ACCOUNT_WIDE`. Full pages, missing categories and invalid rows cannot prove
flatness. No grant to trade, release or restart; `safe_to_restart` remains
false. Independent pre-reserve, post-HELD and terminal-release census calls
and protection cleanup retain their existing contract in this slice.


### New-account opening uses one complete account-wide algo inventory

The existing opening owner reads all eight signed categories once between
its original two independent account snapshots. The same source is used
for every account mode. A cash or margin obligation on a derivatives-mode
account is no longer omitted from the opening count; the original financial
initializer still owns the flatness decision. Full pages cannot establish
complete coverage. The former five-second derivatives inventory budget
and the outer deadline are retained; no cached proof or retry of sent GETs.
The existing finite empty-account test transcript accepts the two exact
query shapes used by the current production callers; explicit causal phase
transcripts remain exact and unchanged. Core cohort and protection
inventory migration is separate; no claim of its speedup yet.


### Unified trading algo inventory

Every central census invocation independently reads the original signed
account-wide eight-category inventory. The same source serves protection
cleanup/retirement and terminal proofs. The separate sixteen-request full
derivative reader is removed; the small protection-only diagnostic retains
its distinct narrow contract. New risk rejects unmatched algo IDs across
all products, and full pages remain incomplete. PRE-RESERVE, POST-HELD,
terminal and cancellation event boundaries, original deadlines and durable
financial owners are unchanged. Recorded sources explicitly contain eight
raw pages; no conversion of old narrow responses or widened replay budget.
The derivative-only read-only CLI reports its projection from the full
source and actual eight categories in its v2 contract.
