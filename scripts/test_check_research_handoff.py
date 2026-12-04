import copy
import importlib.util
from pathlib import Path
import unittest
from datetime import datetime, timezone

SPEC = importlib.util.spec_from_file_location("handoff", Path(__file__).with_name("check-research-handoff.py"))
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)
WINDOW_START_MS = int(datetime(2026, 11, 24, 10, tzinfo=timezone.utc).timestamp() * 1_000)


def control(operation, second, details):
    return {"schema": "okx.windows.control.result/v1", "status": "PASS", "failure": None,
            "operation": {"type": operation}, "observed_at": f"2026-11-24T10:00:{second:02d}Z",
            "details": details}


def identity(owner, sha, head, tree, run):
    return {"owner": owner, "state": "OBSERVED", "repository_id": 1388071566,
            "run_id": run, "artifact_id": run + 100, "source_head_sha": head * 40,
            "source_tree": tree * 40, "image_sha256": sha * 64}


def runtime(owner, generation, pid):
    return {"schema": "okx.host-control.research-runtime/v1", "phase": "RUNNING_UNVERIFIED",
            "desired_running": True, "active_worker_sha256": owner["image_sha256"],
            "installed_worker_sha256": owner["image_sha256"], "process_generation": generation, "pid": pid}


def status(second, research, generation, pid):
    research = dict(research, process_generation=generation)
    return control("status", second, {
        "agent_pid": 42, "agent_owned_running": True, "agent_incarnation": "ctl_" + "1" * 32,
        "installed_agent": {"state": "VERIFIED", "binary_sha256": "c" * 64},
        "release_parity": {"state": "BLOCKED", "blockers": ["CONTROLLER_AGENT_SOURCE_TREE_MISMATCH"]},
        "owner_diagnostics": {"schema": "okx.host-control.owner-diagnostics/v2", "read_only": True,
                              "owners": [identity("control", "a", "a", "b", 1),
                                         identity("engine", "c", "c", "d", 2),
                                         research, {"owner": "edge", "state": "NOT_EVALUATED"}]},
        "research_runtime": runtime(research, generation, pid),
    })


def result(research, token, observed):
    return {"status": "completed", "quality": "FRESH", "as_of_ms": WINDOW_START_MS + observed,
            "data": {"metadata": {"job_id": token * 64, "artifact": "sha256:" + token * 64,
                       "producer": {"binary_sha256": research["image_sha256"],
                                    "source_head": research["source_head_sha"],
                                    "source_tree": research["source_tree"]}}}}


class ResearchHandoff(unittest.TestCase):
    def setUp(self):
        old = identity("research", "e", "e", "a", 3)
        new = identity("research", "f", "f", "c", 4)
        origin = dict(new, worker_sha256=new["image_sha256"])
        self.values = [status(1, old, 7, 100), result(old, "1", 1500),
                       control("deploy_research", 2, {"installed": True,
                               "agent_lifecycle_changed": False, "provenance": origin,
                               "research_process": runtime(new, 8, 101)}),
                       status(3, new, 8, 101), result(new, "2", 3500)]

    def test_independent_release_trees_prove_forward_update(self):
        proof = MODULE.verify(*self.values)
        self.assertEqual(proof["research_after_sha256"], "f" * 64)
        self.assertEqual(proof["schema"], "okx.research.handoff-check/v2")

    def test_obsolete_rollback_is_rejected(self):
        values = copy.deepcopy(self.values)
        values[2]["operation"]["type"] = "rollback_research"
        with self.assertRaisesRegex(ValueError, "deploy_research"):
            MODULE.verify(*values)

    def test_unverified_owner_or_wrong_producer_is_rejected(self):
        for mutate in (
            lambda v: v[3]["details"]["owner_diagnostics"]["owners"][0].update(state="UNVERIFIED"),
            lambda v: v[4]["data"]["metadata"]["producer"].update(source_tree="0" * 40),
            lambda v: v[4]["data"]["metadata"]["producer"].update(binary_sha256="0" * 64),
        ):
            values = copy.deepcopy(self.values)
            mutate(values)
            with self.assertRaises(ValueError):
                MODULE.verify(*values)

    def test_stale_readback_reused_generation_and_engine_restart_are_rejected(self):
        for mutate in (
            lambda v: v[4].update(as_of_ms=WINDOW_START_MS + 2500),
            lambda v: v[3]["details"].update(agent_incarnation="ctl_" + "2" * 32),
            lambda v: v[3]["details"]["research_runtime"].update(process_generation=7),
            lambda v: v[4]["data"]["metadata"].update(job_id="1" * 64),
            lambda v: v[2]["details"]["research_process"].update(pid=999),
        ):
            values = copy.deepcopy(self.values)
            mutate(values)
            with self.assertRaises(ValueError):
                MODULE.verify(*values)


if __name__ == "__main__":
    unittest.main()
