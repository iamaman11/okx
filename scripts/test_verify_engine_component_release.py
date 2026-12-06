#!/usr/bin/env python3
"""Independent Engine package: exact owner, immutable bytes, current schema."""
import hashlib
import io
import json
import unittest
import zipfile

from verify_component_release import verify_bytes

HEAD, TREE = "a" * 40, "b" * 40
ENGINE = b"MZ" + b"\0" * 2048
LOCK = b"version = 4\n"
digest = lambda raw: hashlib.sha256(raw).hexdigest()


def manifest():
    return {
        "schema": "okx.windows.engine-component/v3",
        "ci_status_policy": "okx.github.actions.engine-ready/v1",
        "repository_id": 1388071566, "source_head_sha": HEAD,
        "source_tree": TREE, "rust_version": "rustc 1.100.0 (0ef1bc386 2026-11-09)",
        "cargo_lock_sha256": digest(LOCK),
        "engine": {"sha256": digest(ENGINE), "size": len(ENGINE),
                   "protocol_version": 1, "storage_version": 1},
    }


def archive(value, extra=None):
    target = io.BytesIO()
    with zipfile.ZipFile(target, "w", compression=zipfile.ZIP_DEFLATED) as zipped:
        zipped.writestr("manifest.json", json.dumps(value))
        zipped.writestr("Cargo.lock", LOCK)
        zipped.writestr("okx-agent.exe", ENGINE)
        if extra:
            zipped.writestr(extra, b"MZ")
    return target.getvalue()


def verify(blob):
    return verify_bytes(blob, digest(blob), HEAD, TREE, "engine")


class EngineComponentReleaseTests(unittest.TestCase):
    def test_exact_engine_archive(self):
        blob = archive(manifest())
        result = verify(blob)
        self.assertEqual(result["engine_sha256"], digest(ENGINE))
        self.assertTrue(result["no_research_or_control_bytes"])
        with self.assertRaises(ValueError):
            verify_bytes(blob, digest(blob), HEAD, TREE, "research")

    def test_reject_foreign_owner_and_modified_provenance(self):
        for extra in ("okx-research-service.exe", "okx-host-control.exe", "../okx-agent.exe"):
            with self.assertRaises(ValueError):
                verify(archive(manifest(), extra))
        for key, value in (
            ("schema", "okx.windows.engine-component/v2"),
            ("ci_status_policy", "okx.github.actions.research-ready/v4"),
            ("source_tree", "c" * 40),
            ("rust_version", "rustc 1.100.0 (foreign)"),
            ("cargo_lock_sha256", "0" * 64),
        ):
            changed = manifest()
            changed[key] = value
            with self.assertRaises(ValueError):
                verify(archive(changed))
        for key, value in (("sha256", "0" * 64), ("size", 1), ("protocol_version", 2),
                           ("storage_version", 2)):
            changed = manifest()
            changed["engine"][key] = value
            with self.assertRaises(ValueError):
                verify(archive(changed))


if __name__ == "__main__":
    unittest.main()
