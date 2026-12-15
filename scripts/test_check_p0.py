import unittest
from unittest.mock import patch
from pathlib import Path
import re
import sys

from check_ci_native_scope import classify as ready_classify, github_plan, select_draft
from check_p0 import (check_counts, local_component, measured_mcp_native_under_research,
                      measured_native_under_research, measured_t10, execute)


class FeedbackTests(unittest.TestCase):
    def test_local_component_repeats_only_the_requested_package(self):
        with (patch("check_p0.git", side_effect=[b"abc\n", b" M changed\n"]),
              patch("check_p0.report") as report,
              patch("check_p0.tests") as run_tests,
              patch("check_p0.time.monotonic", side_effect=[0, 10, 10, 12, 13, 17])):
            local_component("strategy", 3, False)
        self.assertEqual([call.args for call in run_tests.call_args_list],
                         [("okx-strategy-core",)] * 3)
        self.assertIn("dirty=true", report.call_args_list[0].args[0])
        self.assertIn("median 3.00s", report.call_args_list[-1].args[0])

    def test_local_plan_prints_exact_cargo_invocation(self):
        with (patch("check_p0.git", side_effect=[b"abc\n", b""]),
              patch("check_p0.report") as report):
            local_component("engine", 1, True)
        planned = report.call_args_list[0].args[0]
        self.assertIn("--message-format=json-render-diagnostics", planned)
        self.assertIn("-- --test-threads 2 --exact", planned)
        self.assertIn("strategy_risk_budget_not_notional", planned)

    def test_ready_windows_runs_math_owner_tests_not_just_worker(self):
        workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text()
        owner_commands = {
            "research_service_tests_windows": [
                "cargo test --locked -p okx-research-protocol -p okx-strategy-core -p okx-research -p okx-analysis",
                "cargo test --locked -p okx-research-service --lib --bins -- --test-threads 2",
                "cargo test --locked -p okx-research-service --test causal_release_smoke",
                "cargo test --locked -p okx-research-service --test ipc_process -- --nocapture --test-threads 1",
                "cargo test --locked -p okx-research-service --doc",
            ],
            "research_ipc_windows": [
                "cargo test --locked -p okx-research-service --test ipc_process -- --nocapture --test-threads 1",
                "edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket",
            ],
            "trading_engine_regressions_windows": [
                "cargo test --locked -p okx-research-protocol -p okx-strategy-core -p okx-research",
            ],
        }
        for job, commands in owner_commands.items():
            match = re.search(rf"(?ms)^  {re.escape(job)}:\n(.*?)(?=^  [a-z_-]+:|\Z)", workflow)
            self.assertIsNotNone(match, f"missing mandatory Windows job {job}")
            for command in commands:
                self.assertIn(command, match.group(1),
                              f"{job} must execute owner tests, not just compile them")
        scoped = re.search(r"(?ms)^  research_service_tests_windows:\n(.*?)(?=^  [a-z_-]+:|\Z)",
                           workflow).group(1)
        ipc = re.search(r"(?ms)^  research_ipc_windows:\n(.*?)(?=^  [a-z_-]+:|\Z)",
                        workflow).group(1)
        self.assertIn("if ('${{ needs.component_impact.outputs.component_scope }}' -eq 'research-host')",
                      scoped, "mixed Research+Host retains exact IPC witness in the old owner job")
        self.assertIn("RESEARCH_IPC_ALL_TEN_TESTS_REQUIRED", ipc)
        self.assertIn("RESEARCH_ONLY_REAL_MCP_DO_WSS_WITNESS_NOT_EXECUTED", ipc)
        self.assertIn("needs.component_impact.outputs.research_only == 'true'", ipc)
        self.assertFalse(any("cargo test --locked" in line
                             and "-p okx-strategy-core" in line
                             and "-p okx-research-service" in line
                             for line in scoped.splitlines()),
                         "do not run IPC tests with unbounded default parallelism")
        acceptance = re.search(
            r"(?ms)^  trading_engine_acceptance_windows:\n(.*?)(?=^  [a-z_-]+:|\Z)", workflow
        )
        self.assertIsNotNone(acceptance)
        self.assertIn("cargo run --locked -p okx-native-finance-check", acceptance.group(1))

    @staticmethod
    def source_witness():
        return {"source_reads": {
            "kind": "actual_research_ipc_public_candles_requests_to_synthetic_handler",
            "successful_requests": 120, "returned_candle_rows": 12000,
            "venue_http_reads": 0, "source_storage_page_reads": "not_measured",
            "observation_scope": "request_and_rows_counted_in_research_owned_fixture_source_handler",
        }, "phase_wall_ms_excluding_build": 1453.0}

    @staticmethod
    def boundary_witness():
        return {"pre_source_boundaries": {
            "schema": "okx.518.t10-real-child-pre-source-boundaries/v1",
            "route": "research_owned_fixture_to_worker_ipc",
            "admission_only_not_executed": ["one_million_bars_one_instrument_64",
                                            "eight_instruments_one_million_bars_64"],
            "rejected_before_source": {
                "one_million_plus_one_bars": "INVALID_RESEARCH_REQUEST",
                "nine_instruments": "INVALID_RESEARCH_REQUEST",
                "sixty_five_variants": "INVALID_RESEARCH_REQUEST",
            }, "source_requests_before": 0, "source_requests_after": 0,
            "returned_rows_before": 0, "returned_rows_after": 0,
            "full_scale_execution": "not_attempted", "side_effects": "none"}}

    def test_kernel_and_boundaries(self):
        self.assertEqual(select_draft("modified", "crates/okx-research-domain/src/lib.rs"),
                         {"kernel", "research-wire", "strategy", "analysis", "research", "worker"})
        self.assertEqual(select_draft("modified", "crates/okx-strategy-core/src/time_series.rs"),
                         {"strategy", "research", "worker", "analysis"})
        self.assertEqual(select_draft("modified", "crates/okx-strategy-core/src/operators.rs"), {"strategy", "research", "worker", "analysis"})
        self.assertEqual(select_draft("modified", "crates/okx-research-protocol/src/strategy_contract.rs"),
                         {"research-wire", "worker-ipc", "worker", "mcp", "strategy", "research", "analysis"})
        self.assertEqual(select_draft("modified", "crates/okx-research-service/src/analytics/jobs.rs"), {"worker"})
        self.assertEqual(select_draft("modified", "crates/okx-research-protocol/src/research_ipc.rs"),
                         {"research-wire", "worker-ipc", "worker", "mcp", "strategy", "research", "analysis"})
        self.assertFalse(select_draft("modified", "docs/testing.md"))

    def test_worker_internal_changes_never_select_agent(self):
        for path in ("source_io.rs", "source_api.rs", "producer.rs", "invocation.rs", "process_memory.rs"):
            source = f"crates/okx-research-service/src/{path}"
            self.assertEqual(select_draft("modified", source), {"worker"})
            with (patch("check_p0.tests", return_value="") as run_tests,
                  patch("check_p0.measured_t10", return_value={}),
                  patch("check_p0.report_t10")):
                execute(select_draft("modified", source))
            packages = [call.args[0] for call in run_tests.call_args_list]
            self.assertEqual(set(packages), {"okx-research-service"})

    def test_shared_ipc_and_process_entrypoint_select_both_sides(self):
        for path in ("crates/okx-ipc-contracts/src/lib.rs",
                     "crates/okx-research-service/src/main.rs"):
            self.assertIn("ipc", select_draft("modified", path))
            self.assertIn("worker", select_draft("modified", path))
            with (patch("check_p0.tests", return_value="") as run_tests,
                  patch("check_p0.measured_t10", return_value={}),
                  patch("check_p0.report_t10"),
                  patch("check_p0.measured_native_under_research", return_value={}),
                  patch("check_p0.report_native_under_research"),
                  patch("check_p0.subprocess.check_output", return_value='{"target_directory":"/tmp/no-exec"}'),
                  patch("check_p0.subprocess.run") as build_worker,
                  patch("check_p0.shutil.copy2") as copy_worker,
                  patch.dict("check_p0.os.environ")):
                execute(select_draft("modified", path) - {"mcp"})
            self.assertIn("test-isolated-singleton", build_worker.call_args.args[0])
            self.assertIn("test-isolated", str(copy_worker.call_args.args[1]))
            packages = [call.args[0] for call in run_tests.call_args_list]
            self.assertIn("okx-research-service", packages)
            self.assertIn("okx-trading-engine", packages)

    def test_edge_only_fast_feedback_checks_public_product_contract_first(self):
        with patch("check_p0.subprocess.run") as subprocess_run:
            execute({"mcp"})
        calls = [call.args[0] for call in subprocess_run.call_args_list]
        self.assertEqual(calls[:2], [
            [sys.executable, "scripts/check_product_contract.py", "--self-test"],
            [sys.executable, "scripts/check_product_contract.py"],
        ])
        self.assertTrue(any(command[:3] == ["npm", "run", "check"] for command in calls))

    def test_one_plan_routes_research_transport_without_engine(self):
        pages = [[{"filename": "crates/okx-research-service/src/ipc/correlation_tests.rs",
                   "status": "modified"}]]
        draft = github_plan(pages, allow_dependency_candidate=False)
        self.assertEqual(draft, github_plan(pages, allow_dependency_candidate=True))
        self.assertEqual(draft["scope"], "research")
        self.assertEqual(draft["draft_checks"], "worker,worker-ipc")
        with (patch("check_p0.tests", return_value="") as run_tests,
              patch("check_p0.measured_t10", return_value={}),
              patch("check_p0.report_t10")):
            execute(set(draft["draft_checks"].split(",")))
        self.assertEqual({call.args[0] for call in run_tests.call_args_list}, {"okx-research-service"})
        self.assertIn(("okx-research-service", ("--test", "ipc_process")),
                      [call.args for call in run_tests.call_args_list])

    def test_incomplete_diff_retains_expanded_feedback_and_full_acceptance(self):
        for pages in (None, [[]], [[{"filename": "docs/a.md", "status": "renamed"}]]):
            plan = github_plan(pages, allow_dependency_candidate=True)
            self.assertEqual(plan["scope"], "full")
            self.assertEqual(plan["draft_checks"], "expanded")
            self.assertEqual(plan["diff_verified"], "false")

    def test_complete_research_diff_over_one_page_stays_scoped(self):
        entries = [{"filename": f"crates/okx-research-service/src/change_{i}.rs", "status": "modified"}
                   for i in range(197)]
        plan = github_plan([entries[:100], entries[100:]], allow_dependency_candidate=True)
        self.assertEqual(plan["scope"], "research")
        self.assertEqual(plan["draft_checks"], "worker")
        self.assertEqual(plan["diff_verified"], "true")

    def test_manifest_narrowing_requires_the_separate_ready_cargo_proof(self):
        pages = [[{"filename": "crates/okx-research-service/Cargo.toml", "status": "modified"}]]
        draft = github_plan(pages, allow_dependency_candidate=False)
        ready = github_plan(pages, allow_dependency_candidate=True)
        self.assertEqual(draft["scope"], "full")
        self.assertEqual(ready["scope"], "full")
        self.assertEqual(ready["draft_checks"], draft["draft_checks"])
        self.assertEqual(draft["manifest_candidate"], "none")
        self.assertEqual(ready["manifest_candidate"], "research")

    def test_plan_keeps_edge_consumer_checks_and_preserves_full_finance(self):
        for names, expected in (
            (["docs/testing.md"], ("docs", "", "false")),
            (["cloudflare/okx-mcp/src/mcp.ts"], ("cloudflare", "mcp,wire,worker", "true")),
            (["crates/okx-host-launcher/src/logging.rs", "cloudflare/okx-mcp/src/mcp.ts"],
             ("host-launcher", "host,mcp,wire,worker", "true")),
            (["crates/okx-host-launcher/src/main.rs", "cloudflare/okx-mcp/src/mcp.ts"],
             ("full", "expanded", "true")),
            (["crates/okx-host-controller/src/attestor.rs"],
             ("host-controller", "host,mcp", "true")),
            (["crates/okx-host-controller/src/attestor.rs", "cloudflare/okx-mcp/src/mcp.ts"],
             ("host-controller", "host,mcp,wire,worker", "true")),
            (["crates/okx-host-controller/src/runtime.rs", "cloudflare/okx-mcp/src/mcp.ts"],
             ("full", "expanded", "true")),
            (["crates/okx-trade-execution/src/lib.rs", "crates/okx-analysis/src/lib.rs"],
             ("full", "expanded", "false")),
        ):
            with self.subTest(files=names):
                plan = github_plan([[{"filename": name, "status": "modified"} for name in names]],
                                   allow_dependency_candidate=True)
                self.assertEqual((plan["scope"], plan["draft_checks"], plan["edge_changed"]), expected)

    def test_host_source_uses_owner_and_consumer_not_expanded(self):
        for path in (
            "crates/okx-host-controller/tests/research_supervisor.rs",
            "crates/okx-host-protocol/tests/research_wire.rs",
            "crates/okx-host-launcher/src/logging.rs",
            "crates/okx-host-launcher/src/stdio_capture.rs",
            "crates/okx-host-launcher/tests/launcher_process.rs",
        ):
            self.assertEqual(select_draft("modified", path), {"host"})
            self.assertEqual(select_draft("added", path), {"host"})
            self.assertEqual(select_draft("removed", path), {"expanded"})
        attestor = "crates/okx-host-controller/src/attestor.rs"
        self.assertEqual(select_draft("modified", attestor), {"host", "mcp"})
        self.assertEqual(select_draft("added", attestor), {"host", "mcp"})
        self.assertEqual(select_draft("removed", attestor), {"expanded"})
        with (patch("check_p0.tests", return_value="") as run_tests,
              patch("check_p0.subprocess.run") as run_commands):
            execute(select_draft("modified", attestor))
        packages = [call.args[0] for call in run_tests.call_args_list]
        self.assertEqual(packages, ["okx-host-protocol", "okx-host-launcher",
                                    "okx-host-controller", "okx-bridge-mcp"])
        self.assertTrue(any(call.args[0][:3] == ["npm", "run", "check"]
                            for call in run_commands.call_args_list))
        for path in (
            "crates/okx-host-controller/src/main.rs",
            "crates/okx-host-controller/src/lifecycle/activation.rs",
            "crates/okx-host-controller/src/runtime.rs",
            "crates/okx-host-controller/src/artifact.rs",
            "crates/okx-host-controller/src/desired.rs",
            "crates/okx-host-protocol/src/lib.rs",
            "crates/okx-host-launcher/src/main.rs",
            "crates/okx-host-launcher/src/lib.rs",
        ):
            self.assertEqual(select_draft("modified", path), {"expanded"})
        for path in (
            "crates/okx-host-controller/Cargo.toml",
            "crates/okx-host-launcher/build.rs",
            "crates/okx-host-launcher/assets/manifest.json",
            "crates/okx-trading-engine/src/trade_service/mod.rs",
            "crates/okx-ipc-contracts/src/lib.rs",
        ):
            self.assertNotEqual(select_draft("modified", path), {"host"})

    def test_host_protocol_feedback_runs_bridge_without_engine_or_finance(self):
        with patch("check_p0.tests", return_value="") as run_tests:
            execute(select_draft("modified", "crates/okx-host-protocol/tests/research_wire.rs"))
        packages = [call.args[0] for call in run_tests.call_args_list]
        self.assertEqual(packages, [
            "okx-host-protocol", "okx-host-launcher", "okx-host-controller", "okx-bridge-mcp",
        ])

    def test_edge_tools_draft_does_not_run_engine_or_research(self):
        names = ["crates/okx-bridge-mcp/src/lib.rs", "crates/okx-cli/Cargo.toml",
                 "Cargo.lock", "cloudflare/okx-mcp/src/runtime_session.ts"]
        pages = [[{"filename": name, "status": "modified"} for name in names]]
        plan = github_plan(pages, allow_dependency_candidate=False)
        self.assertEqual(plan["scope"], "full")
        self.assertEqual(plan["draft_checks"], "edge-tools,mcp")
        with (patch("check_p0.tests", return_value="") as run_tests,
              patch("check_p0.subprocess.run") as run_commands):
            execute(set(plan["draft_checks"].split(",")))
        self.assertEqual([call.args[0] for call in run_tests.call_args_list],
                         ["okx-cli", "okx-bridge-mcp"])
        self.assertFalse(any("--workspace" in call.args[0] for call in run_commands.call_args_list))

    def test_expand_uncertain_impact(self):
        for path in ("Cargo.lock", "crates/okx-research-domain/Cargo.toml", "rust-toolchain.toml",
                     "crates/okx-research-service/build.rs", ".github/workflows/ci.yml", "unknown"):
            self.assertEqual(select_draft("modified", path), {"expanded"})
        self.assertEqual(select_draft("removed", "crates/okx-research-domain/src/lib.rs"),
                         {"kernel", "research-wire", "strategy", "analysis", "research", "worker"})

    def test_one_strategy_primitive_selects_owner_and_ready_research(self):
        def ready_scope(path):
            return ready_classify([[{"filename": path, "status": "modified"}]])

        for primitive in ("operators.rs", "query_plan.rs", "stream.rs", "time_series.rs"):
            path = f"crates/okx-strategy-core/src/{primitive}"
            self.assertEqual(ready_scope(path), "research")
            draft_scope = select_draft("modified", path)
            self.assertEqual(draft_scope, {"strategy", "analysis", "research", "worker"})
            with (patch("check_p0.tests", return_value="") as run_tests,
                  patch("check_p0.measured_t10", return_value={}),
                  patch("check_p0.report_t10")):
                execute(draft_scope)
            packages = [call.args[0] for call in run_tests.call_args_list]
            self.assertIn("okx-strategy-core", packages)
            self.assertIn("okx-analysis", packages)
            self.assertIn("okx-research", packages)
            self.assertIn("okx-research-service", packages)
            self.assertNotIn("okx-trading-engine", packages)
            self.assertNotIn("okx-trade-execution", packages)

    def test_engine_owner_changes_keep_finance_while_shared_deps_remain_full(self):
        for path in ("crates/okx-trading-engine/src/trade_service/execute.rs",
                     "crates/okx-trade-execution/src/lib.rs"):
            self.assertEqual(ready_classify([[{"filename": path, "status": "modified"}]]), "engine")
            self.assertEqual(select_draft("modified", path), {"engine"})
        for path in ("crates/okx-strategy-core/Cargo.toml", "Cargo.lock"):
            self.assertEqual(ready_classify([[{"filename": path, "status": "modified"}]]), "full")
            self.assertEqual(select_draft("modified", path), {"expanded"})

    def test_research_protocol_draft_does_not_execute_engine_or_host(self):
        names = [
            "crates/okx-research-protocol/src/analytics.rs",
            "crates/okx-research-protocol/src/strategy_contract.rs",
            "crates/okx-strategy-core/src/query_plan.rs",
            "crates/okx-research-service/src/analytics/event_study.rs",
        ]
        pages = [[{"filename": name, "status": "modified"} for name in names]]
        plan = github_plan(pages, allow_dependency_candidate=True)
        self.assertEqual(plan["manifest_candidate"], "research")
        scopes = set(plan["draft_checks"].split(","))
        self.assertIn("worker-ipc", scopes)
        self.assertNotIn("ipc", scopes)
        self.assertNotIn("wire", scopes)
        self.assertNotIn("expanded", scopes)
        with (patch("check_p0.tests", return_value="") as run_tests,
              patch("check_p0.measured_t10", return_value={}),
              patch("check_p0.report_t10"),
              patch("check_p0.subprocess.run") as run_commands):
            execute(scopes)
        packages = {call.args[0] for call in run_tests.call_args_list}
        self.assertEqual(packages, {"okx-research-protocol", "okx-strategy-core",
                                    "okx-analysis", "okx-research", "okx-research-service"})
        self.assertIn(("okx-research-service", ("--test", "ipc_process")),
                      [call.args for call in run_tests.call_args_list])
        self.assertFalse(any(call.args[0][0] == "cargo" for call in run_commands.call_args_list))
        self.assertTrue(any("scripts/acceptance_product.py" in call.args[0]
                            for call in run_commands.call_args_list))
        # Edge is a shared contract consumer, but it never requests a
        # financial executable or a cross-owner process test for this diff.
        pages[0].append({"filename": "cloudflare/okx-mcp/src/execution_tools.ts",
                         "status": "modified"})
        combined = github_plan(pages, allow_dependency_candidate=True)
        self.assertEqual(combined["manifest_candidate"], "research")
        self.assertNotIn("ipc", combined["draft_checks"].split(","))
        self.assertNotIn("expanded", combined["draft_checks"].split(","))

    def test_engine_draft_does_not_compile_research(self):
        with patch("check_p0.tests", return_value="") as run_tests:
            execute({"engine"})
        self.assertEqual([call.args[0] for call in run_tests.call_args_list],
                         ["okx-engine-domain", "okx-trade-execution", "okx-api",
                          "okx-trading-engine"])
        api, engine = run_tests.call_args_list[-2:]
        self.assertTrue(api.kwargs["exact"])
        self.assertTrue(engine.kwargs["exact"])
        self.assertTrue(any("exact_daily_and_delivery_sources" in name
                            for name in api.kwargs["required"]))
        self.assertTrue(any("refuses_missing_duplicate_wrong_time_kind" in name
                            for name in api.kwargs["required"]))
        self.assertTrue(any("exact_scheduled_address" in name
                            for name in engine.kwargs["required"]))
        self.assertTrue(any("automatic_delivery_fetches_exact_price" in name
                            for name in engine.kwargs["required"]))
        self.assertTrue(any("futures_strategy_attribution_does_not_inflate_account_cash" in name
                            for name in engine.kwargs["required"]))
        pages = [[{"filename": name, "status": "modified"} for name in (
            "crates/okx-trading-engine/src/query.rs",
            "crates/okx-research-protocol/src/analytics.rs",
        )]]
        self.assertEqual(github_plan(pages, allow_dependency_candidate=True)["draft_checks"],
                         "expanded")

    def test_missing_or_filtered_out_test_is_a_failure(self):
        self.assertEqual(check_counts("test one ... ok\ntest two ... ignored", ["one"]), 1)
        for text in ("running 0 tests", "test two ... ok", "test one ... ignored"):
            with self.assertRaises(ValueError):
                check_counts(text, ["one"])

    def test_t10_requires_real_samples_and_measured_process_memory(self):
        import json

        value = {"two_heavy_stop": {
            "os": "linux", "build": "debug", "logical_cpus": 4,
            "measurements": 30, "p95_ms": 2.0, "cancel_p95_ms": 3.0,
            "cancel_max_ms": 4.0, "stop_samples_ms": [2.0] * 30,
            "cancel_samples_ms": [3.0] * 30,
            "process_memory": {"scope": "whole_process_including_test_harness",
                "measurement_source": "linux_procfs_process_rss_and_hwm",
                "peak_rss_after_bytes": 123456, "reservation_not_rss_limit": True},
        }}
        output = "ANALYTICS_PERF_JSON:" + json.dumps(value)
        self.assertEqual(measured_t10(output)["measurements"], 30)
        for mutation in (lambda x: x.update(measurements=29),
                         lambda x: x.update(cancel_max_ms=1001),
                         lambda x: x["process_memory"].update(peak_rss_after_bytes=None)):
            bad = json.loads(json.dumps(value))
            mutation(bad["two_heavy_stop"])
            with self.assertRaises(ValueError):
                measured_t10("ANALYTICS_PERF_JSON:" + json.dumps(bad))
        with self.assertRaises(ValueError):
            measured_t10("test result: ok. 1 passed")

    def test_native_under_heavy_research_requires_full_finance_and_ipc_samples(self):
        import json

        def timing():
            return {"samples": 100, "p50_ms": 1.0, "p95_ms": 1.0,
                    "max_ms": 1.0, "raw_ms": [1.0] * 100, "slo_p95_ms": 100.0}

        def phase(name, explain):
            return {"schema": "okx.518.t11-t12-native-concurrent-isolation/v1",
                    "phase": name, "native_finance_read_only": timing(),
                    "research_explain": timing() if explain else None,
                    "native_installation_identity_preserved": True,
                    "financial_owner": "native_sqlite_original_owner",
                    "synthetic_public_source": True, "trading_requests_sent": 0,
                    **self.source_witness(),
                    **self.boundary_witness(),
                    "reserved_entry_usd": "0", "consumed_entry_usd": "0"}

        value = {"schema": "okx.518.t11-t12-native-isolation-campaign/v1",
                 "native_engine": "run_engine_until_real_tasks",
                 "research": "separate_child_process_two_real_grids",
                 "mcp_transport": "not_evaluated_in_native_test",
                 "exchange_trade_post": False,
                 "under_load": phase("two_heavy_grids_running", True),
                 "without_worker": phase("worker_disconnected", False)}

        def record(data):
            return "T11_T12_NATIVE_ISOLATION_JSON:" + json.dumps(data)

        self.assertEqual(measured_native_under_research(record(value))["under_load"]["phase"],
                         "two_heavy_grids_running")
        for path, changed in (
            (("under_load", "research_explain", "samples"), 99),
            (("under_load", "research_explain", "p95_ms"), 101.0),
            (("under_load", "native_finance_read_only", "raw_ms"), [float("nan")] * 100),
            (("without_worker", "research_explain"), timing()),
            (("under_load", "trading_requests_sent"), 1),
            (("under_load", "source_reads", "successful_requests"), 0),
            (("under_load", "source_reads", "source_storage_page_reads"), 100),
            (("under_load", "pre_source_boundaries", "returned_rows_after"), 1),
            (("without_worker", "phase_wall_ms_excluding_build"), 0),
            (("mcp_transport",), "fully_measured"),
        ):
            bad = json.loads(json.dumps(value))
            target = bad
            for key in path[:-1]:
                target = target[key]
            target[path[-1]] = changed
            with self.assertRaises(ValueError):
                measured_native_under_research(record(bad))
        with self.assertRaises(ValueError):
            measured_native_under_research("test result: ok. 1 passed")

    @patch("check_p0.sys.platform", "linux")
    def test_t10_mcp_requires_actual_end_to_end_native_finance_samples(self):
        import json

        sample = {"samples":100,"p50_ms":2.0,"p95_ms":2.0,"max_ms":2.0,
                  "raw_ms":[2.0]*100,"slo_p95_ms":100.0}
        phase = {"phase":"two_heavy_grids_running",
                 "native_installation_identity_preserved":True,
                 "financial_owner":"native_sqlite_original_owner",
                 "trading_requests_sent":0,"reserved_entry_usd":"0",
                 "consumed_entry_usd":"0","mcp_native_finance_read_only":sample,
                 **self.source_witness(), **self.boundary_witness()}
        tree = {"status":"MEASURED_SAMPLED", "scope":"collector_and_current_descendants",
                "descendants_included":True,"max_active_descendants":3,
                "samples":30,"peak_sampled_sum_rss_bytes":1234567,
                "source":"linux_procfs_task_children_and_status",
                "budget_status":"NOT_PROVEN","rss_hard_limit_enforced":False,
                "observed_process_io":{
                    "read_char_bytes":10000, "read_syscalls":100,
                    "storage_read_bytes":4096, "sampled_processes":4,
                    "source_attribution":"not_attributed"}}
        value = {"schema":"okx.518.t10-mcp-do-wss-native-finance/v1",
                 "mcp_transport":"real_loopback_http_miniflare_sqlite_do_websocket_native",
                 "oauth":"test_scope_only_not_evaluated",
                 "production_network":"not_evaluated",
                 "research":"two_cpu_grids_in_separate_native_worker_child",
                 "financial_owner":"existing_native_sqlite","exchange_trade_post":False,
                 "process_tree":tree,
                 "under_load":phase,
                 "worker_disconnected":{**phase,"phase":"worker_disconnected"}}

        def record(data):
            return "T10_MCP_NATIVE_LOAD_JSON:"+json.dumps(data)

        self.assertEqual(measured_mcp_native_under_research(record(value))["under_load"]["phase"],
                         "two_heavy_grids_running")
        fallback = {**value, "process_tree": {**tree, "source": "linux_procfs_status_ppid"}}
        self.assertEqual(measured_mcp_native_under_research(record(fallback))["process_tree"], fallback["process_tree"])
        for change in (
            lambda x: x["process_tree"].update(source="unsupported"),
            lambda x: x["under_load"]["mcp_native_finance_read_only"].update(samples=99),
            lambda x: x["under_load"]["mcp_native_finance_read_only"].update(p95_ms=101.0),
            lambda x: x["worker_disconnected"].update(trading_requests_sent=1),
            lambda x: x["under_load"]["source_reads"].update(successful_requests=0),
            lambda x: x["under_load"].update(phase_wall_ms_excluding_build=0),
            lambda x: x["under_load"]["pre_source_boundaries"]["rejected_before_source"].update(nine_instruments="accepted"),
            lambda x: x["process_tree"].update(budget_status="PASS"),
            lambda x: x["process_tree"].update(max_active_descendants=0),
            lambda x: x["process_tree"]["observed_process_io"].update(source_attribution="confirmed_venue_reads"),
            lambda x: x.update(production_network="accepted"),
            lambda x: x.update(oauth="production_oauth"),
        ):
            bad = json.loads(json.dumps(value))
            change(bad)
            with self.assertRaises(ValueError):
                measured_mcp_native_under_research(record(bad))
        with self.assertRaises(ValueError):
            measured_mcp_native_under_research("not a proof")


if __name__ == "__main__":
    unittest.main()
