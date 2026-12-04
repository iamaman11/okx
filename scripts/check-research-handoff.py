"""Check independent CONTROL/Engine continuity and authenticated Research result readback.

Inputs are original receipts collected from authenticated CONTROL and MCP.
This offline verifier never makes network calls or certifies their authenticity.
"""
import argparse
import json
import re
from datetime import datetime
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def control_receipt(receipt, operation):
    require(receipt["schema"] == "okx.windows.control.result/v1"
            and receipt["status"] == "PASS" and receipt["failure"] is None
            and receipt["operation"]["type"] == operation,
            "expected a successful CONTROL receipt for " + operation)
    return receipt["details"]


def exact_hex(value, length):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{" + str(length) + "}", value) is not None


def identity(owner):
    require(owner["state"] == "OBSERVED" and owner["repository_id"] == 1388071566
            and type(owner["run_id"]) is int and owner["run_id"] > 0
            and type(owner["artifact_id"]) is int and owner["artifact_id"] > 0
            and exact_hex(owner["source_head_sha"], 40) and exact_hex(owner["source_tree"], 40)
            and exact_hex(owner["image_sha256"], 64), "owner release identity not verified")
    return tuple(owner[key] for key in ("repository_id", "run_id", "artifact_id",
                                        "source_head_sha", "source_tree", "image_sha256"))


def observation(control, result):
    details = control_receipt(control, "status")
    observation = details["owner_diagnostics"]
    require(observation["schema"] == "okx.host-control.owner-diagnostics/v2"
            and observation["read_only"] is True, "current owner diagnostics required")
    owners = {item["owner"]: item for item in observation["owners"]}
    require(len(observation["owners"]) == 4 and set(owners) == {"control", "engine", "research", "edge"},
            "invalid owner roster")
    control_identity = identity(owners["control"])
    engine_identity = identity(owners["engine"])
    research_identity = identity(owners["research"])
    installed = details["installed_agent"]
    pid = details["agent_pid"]
    incarnation = details["agent_incarnation"]
    require(details["agent_owned_running"] is True and installed["state"] == "VERIFIED"
            and installed["binary_sha256"] == engine_identity[-1]
            and isinstance(incarnation, str) and re.fullmatch(r"ctl_[0-9a-f]{32}", incarnation)
            and type(pid) is int and pid > 0, "CONTROL does not verify the running Engine")
    runtime = details["research_runtime"]
    require(runtime["schema"] == "okx.host-control.research-runtime/v1"
            and runtime["phase"] == "RUNNING_UNVERIFIED" and runtime["desired_running"] is True
            and runtime["active_worker_sha256"] == runtime["installed_worker_sha256"] == research_identity[-1]
            and type(runtime["pid"]) is int and runtime["pid"] > 0
            and type(runtime["process_generation"]) is int and runtime["process_generation"] > 0
            and runtime["process_generation"] == owners["research"]["process_generation"],
            "Research process identity not verified")
    require(result["status"] == "completed" and result["quality"] == "FRESH",
            "Research authenticated result readback failed")
    metadata = result["data"]["metadata"]
    producer = metadata["producer"]
    require(producer["binary_sha256"] == research_identity[-1]
            and producer["source_head"] == research_identity[-3]
            and producer["source_tree"] == research_identity[-2]
            and exact_hex(metadata["job_id"], 64)
            and isinstance(metadata["artifact"], str)
            and metadata["artifact"].startswith("sha256:")
            and exact_hex(metadata["artifact"][7:], 64),
            "Research result producer does not match the installed owner")
    observed_at_ms = result["as_of_ms"]
    require(type(observed_at_ms) is int and observed_at_ms > 0,
            "Research result readback timestamp missing")
    return (control_identity, engine_identity, pid, incarnation), research_identity, runtime, metadata, observed_at_ms


def verify(before_control, before_research, change, after_control, after_research):
    before, old_image, old_runtime, old_result, before_ms = observation(before_control, before_research)
    after, new_image, new_runtime, new_result, after_ms = observation(after_control, after_research)
    receipt = control_receipt(change, "deploy_research")
    timeline = [datetime.fromisoformat(result["observed_at"]) for result in
                (before_control, change, after_control)]
    require(all(time.tzinfo is not None for time in timeline) and timeline[0] < timeline[1] < timeline[2],
            "CONTROL readbacks must bracket the requested change")
    times = [int(moment.timestamp() * 1_000) for moment in timeline]
    require(times[0] <= before_ms < times[1] and times[2] <= after_ms,
            "Research readbacks must bracket CONTROL change")
    require(receipt["agent_lifecycle_changed"] is False and before == after,
            "CONTROL or Engine continuity was not proven")
    origin = receipt["provenance"]
    require(receipt["installed"] is True
            and tuple(origin[key] for key in ("repository_id", "run_id", "artifact_id",
                                             "source_head_sha", "source_tree", "worker_sha256")) == new_image
            and old_image[-1] != new_image[-1]
            and new_runtime["process_generation"] > old_runtime["process_generation"]
            and receipt["research_process"]["process_generation"] == new_runtime["process_generation"]
            and receipt["research_process"]["pid"] == new_runtime["pid"]
            and receipt["research_process"]["active_worker_sha256"] == new_image[-1]
            and old_result["job_id"] != new_result["job_id"]
            and old_result["artifact"] != new_result["artifact"],
            "forward update and new producer result not verified")
    return {
        "schema": "okx.research.handoff-check/v2",
        "status": "MATCHED",
        "operation": "deploy_research",
        "engine_pid": after[2],
        "engine_sha256": after[1][-1],
        "controller_sha256": after[0][-1],
        "research_before_sha256": old_image[-1],
        "research_after_sha256": new_image[-1],
        "research_after_pid": new_runtime["pid"],
        "research_after_generation": new_runtime["process_generation"],
        "before_research_observed_at_ms": before_ms,
        "after_research_observed_at_ms": after_ms,
        "control_timing_ms": receipt.get("timing_ms"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before_control", "before_research", "change", "after_control", "after_research"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    try:
        receipts = [json.loads(path.read_text(encoding="utf-8-sig")) for path in vars(args).values()]
        report = verify(*receipts)
    except (KeyError, ValueError, TypeError, OSError) as error:
        parser.exit(1, f"Research handoff could not be verified: {error}\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
