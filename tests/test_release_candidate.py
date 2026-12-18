"""候选操作使用本地一次性公钥与模拟远端。任何测试都不会改动 GitHub。"""

import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

from scripts import release_candidate as rc


class ReleaseCandidate(unittest.TestCase):
    def setUp(self):
        space = tempfile.TemporaryDirectory()
        self.addCleanup(space.cleanup)
        self.root = Path(space.name)
        self.commit = "b" * 40
        self.version = "1.0.0-rc.2"
        self.tag = "v" + self.version
        self.packages = self.root / "packages"
        self.updates = self.root / "updates"
        self.packages.mkdir()
        self.updates.mkdir()
        for name in (rc.verify.ARCHIVE, rc.verify.SETUP):
            (self.packages / name).write_bytes(name.encode())
        checksum = self.packages / rc.verify.CHECKSUMS
        checksum.write_bytes(rc.verify.checksum_text(self.packages).encode())
        self.sums = {f.name: rc.build.digest(f) for f in self.packages.iterdir()}
        self.info = {"commit": self.commit, "version": self.version, "packages": self.sums,
                     "binaries": {"UM2API.exe": "1" * 64, "um-gateway.exe": "2" * 64},
                     "target": rc.build.TARGET, "key_sha256": rc.build.KEY_DIGEST}
        self.proof = {"version": self.version, "commit": self.commit, "packages": self.sums,
                      "previous": rc.product.PREVIOUS, "rollback": True, "registered": False,
                      "uninstalled": True, "lifecycle_unchanged": True}
        for stage in ("fresh", "installed", "portable"):
            self.proof[stage] = {**self.info["binaries"], "passed": True, "rebound_port": 7998,
                                 "kind": "portable" if stage == "portable" else "installed",
                                 "stream": "first-token → last-token → [DONE]"}
        self.public_key = self.root / "fixture.pub"
        key = Ed25519PrivateKey.generate()
        self.public_key.write_bytes(key.public_key().public_bytes_raw())
        manifest = {"schema": 1, "version": self.version, "notes": "候选变更",
                    "repository": rc.REPO, "target": "windows-x86_64"}
        for kind, name in (("installer", rc.verify.SETUP), ("portable", rc.verify.ARCHIVE)):
            manifest[kind] = {"name": name, "size": (self.packages / name).stat().st_size,
                              "sha256": self.sums[name]}
        self.manifest = self.updates / rc.verify.UPDATE_MANIFEST
        raw = json.dumps(manifest, ensure_ascii=False).encode()
        self.manifest.write_bytes(raw)
        self.sig = self.updates / rc.SIG
        self.sig.write_bytes(key.sign(b"UM2API-UPDATE-V1\x00" + raw))
        self.assets = {file.name: file for root in (self.packages, self.updates) for file in root.iterdir()}
        self.remote = {
            "id": 123, "draft": True, "prerelease": True, "target_commitish": self.commit,
            "tag_name": self.tag, "body": "说明\r\n", "name": "UM2API " + self.tag,
            "assets": [{"name": name, "id": i, "state": "uploaded", "size": file.stat().st_size,
                        "digest": "sha256:" + rc.build.digest(file)}
                       for i, (name, file) in enumerate(self.assets.items(), 1)],
        }

    def test_local_gate_binds_each_product_to_this_run(self):
        rc.check_proof(self.info, self.proof)
        for field, value in (("commit", "a" * 40), ("rollback", False), ("version", "1.0.0"),
                             ("packages", {}), ("uninstalled", False), ("lifecycle_unchanged", 1),
                             ("previous", self.version), ("fresh", {}), ("registered", True)):
            with self.subTest(field=field), self.assertRaises(ValueError):
                rc.check_proof(self.info, {**self.proof, field: value})
        for stage in ("fresh", "installed", "portable"):
            for field in ("UM2API.exe", "um-gateway.exe", "passed", "rebound_port", "stream", "kind"):
                proof = copy.deepcopy(self.proof)
                proof[stage][field] = None
                with self.subTest(stage=stage, field=field), self.assertRaises(ValueError):
                    rc.check_proof(self.info, proof)

    def test_ci_requires_complete_green_push_on_this_main_commit(self):
        run = {"event": "push", "head_branch": "main", "head_sha": self.commit, "id": 123,
               "status": "completed", "conclusion": "success"}
        jobs = [{"name": name, "conclusion": "success", "status": "completed"} for name in rc.JOBS]
        rc.check_ci(self.commit, run, jobs)
        for key, value in (("head_sha", "a" * 40), ("event", "pull_request"), ("head_branch", "pr"),
                           ("conclusion", "failure"), ("status", "in_progress")):
            with self.subTest(key=key), self.assertRaises(ValueError):
                rc.check_ci(self.commit, {**run, key: value}, jobs)
        for invalid in (jobs[1:], jobs + [jobs[0]], jobs + [{"name": "extra", "conclusion": "skipped"}],
                        [{**jobs[0], "conclusion": "cancelled"}, *jobs[1:]]):
            with self.assertRaises(ValueError):
                rc.check_ci(self.commit, run, invalid)

    def test_real_ed25519_signature_and_independent_manifest_binding(self):
        rc.verify_signed(self.root, self.version, self.public_key)
        for path in (self.manifest, self.sig, self.packages / rc.verify.SETUP,
                     self.packages / rc.verify.ARCHIVE, self.packages / rc.verify.CHECKSUMS):
            before = path.read_bytes()
            path.write_bytes(before + b" ")
            with self.subTest(path=path.name), self.assertRaises(ValueError):
                rc.verify_signed(self.root, self.version, self.public_key)
            path.write_bytes(before)
        with self.assertRaises(ValueError):
            rc.verify_signed(self.root, "1.0.0-rc.3", self.public_key)
        self.public_key.write_bytes(bytes(32))
        with self.assertRaises(ValueError):
            rc.verify_signed(self.root, self.version, self.public_key)

    def test_exact_draft_metadata_and_five_downloads(self):
        rc.check_release(self.remote, self.info, self.assets, "说明", draft=True)
        for key, value in (("draft", False), ("prerelease", False), ("target_commitish", "main"),
                           ("body", "改动"), ("name", "other"), ("tag_name", "v2"),
                           ("assets", self.remote["assets"][:-1]), ("assets", self.remote["assets"] * 2)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                rc.check_release({**self.remote, key: value}, self.info, self.assets, "说明", draft=True)
        for key, value in (("name", "../unsafe"), ("size", -1), ("state", "new"), ("digest", "unknown")):
            data = copy.deepcopy(self.remote)
            data["assets"][0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                rc.check_release(data, self.info, self.assets, "说明", draft=True)

    def test_downloads_rehashed_even_if_remote_reports_correct_digest(self):
        original = {row["id"]: self.assets[row["name"]].read_bytes() for row in self.remote["assets"]}
        seen = []

        def good(row, *args):
            seen.append(row["id"])
            return original[row["id"]]

        with patch.object(rc, "fetch_asset", side_effect=good):
            rc.compare_downloads(self.remote, self.assets)
        self.assertEqual(len(set(seen)), 5)
        with patch.object(rc, "fetch_asset", return_value=b"replaced"), self.assertRaises(ValueError):
            rc.compare_downloads(self.remote, self.assets)

    def test_no_remote_write_for_wrong_approval_or_stable_version(self):
        with patch.object(rc, "gh") as gh:
            for phase, value in (("draft", "publish:" + self.tag), ("publish", "draft:" + self.tag),
                                 ("publish", "publish:v0.0.1-rc.1"), ("draft", None), ("publish", "")):
                with self.assertRaises(ValueError):
                    rc.authorize(phase, self.version, value)
            with self.assertRaises(ValueError):
                rc.authorize("publish", "1.0.0", "publish:v1.0.0")
            gh.assert_not_called()

    def test_publish_rechecks_draft_before_mutation(self):
        calls = []
        public = {**self.remote, "draft": False}

        def api(*args, **kwargs):
            calls.append(args)
            return public

        with (patch.object(rc, "gh", side_effect=api),
              patch.object(rc, "find_release", return_value=self.remote),
              patch.object(rc, "compare_downloads", side_effect=ValueError("回下载不符")),
              self.assertRaises(ValueError)):
            rc.publish(self.info, self.assets, "说明", "publish:" + self.tag)
        self.assertFalse(calls)

    def test_private_material_is_never_an_attachment(self):
        (self.updates / "secret.key").write_bytes(b"test material")
        with self.assertRaises(ValueError):
            rc.assets_at(self.root)

    def test_expected_integrity_value_is_computed_from_bytes(self):
        with patch.object(rc, "fetch_asset", side_effect=lambda item, *_: self.assets[item["name"]].read_bytes()):
            result = rc.compare_downloads(self.remote, self.assets)
        self.assertEqual(result, {name: hashlib.sha256(path.read_bytes()).hexdigest()
                                  for name, path in self.assets.items()})

    def test_draft_publish_and_audit_with_simulated_github(self):
        state = {"release": None, "tag": None}
        calls = []
        downloads = []

        def github(*args, binary=False):
            if args[0] == "release":
                self.assertEqual(args[:3], ("release", "create", self.tag))
                self.assertEqual(args[args.index("--repo") + 1], rc.REPO)
                self.assertEqual(args[args.index("--target") + 1], self.commit)
                self.assertIn("--draft", args)
                self.assertIn("--prerelease", args)
                self.assertEqual(set(args[-5:]), {str(path) for path in self.assets.values()})
                self.assertTrue(binary)
                self.assertIsNone(state["release"])
                state["release"] = copy.deepcopy(self.remote)
                calls.append("draft")
                return b""
            self.assertEqual(args[0], "api")
            endpoint = args[1].removeprefix("repos/" + rc.REPO + "/")
            if endpoint == "releases?per_page=100":
                return [copy.deepcopy(state["release"])] if state["release"] else []
            if endpoint == "releases/123":
                self.assertIn("PATCH", args)
                self.assertIn("prerelease=true", args)
                self.assertIn("draft=false", args)
                self.assertIn("make_latest=false", args)
                self.assertEqual(downloads, [True] * 10)
                state["release"]["draft"] = False
                state["tag"] = self.commit
                calls.append("publish")
                return copy.deepcopy(state["release"])
            if endpoint == "git/matching-refs/tags/" + self.tag:
                return ([{"ref": "refs/tags/" + self.tag, "object": {"type": "commit", "sha": state["tag"]}}]
                        if state["tag"] else [])
            self.fail(endpoint)

        def download(row, release):
            downloads.append(release["draft"])
            return self.assets[row["name"]].read_bytes()

        with patch.object(rc, "gh", side_effect=github), patch.object(rc, "fetch_asset", side_effect=download):
            rc.draft(self.info, self.assets, "说明", "draft:" + self.tag)
            with self.assertRaises(ValueError):
                rc.draft(self.info, self.assets, "说明", "draft:" + self.tag)
            rc.publish(self.info, self.assets, "说明", "publish:" + self.tag)
            rc.audit(self.info, self.assets, "说明")
            self.assertEqual(downloads, [True] * 10 + [False] * 5)
            state["tag"] = "c" * 40
            with self.assertRaises(ValueError):
                rc.audit(self.info, self.assets, "说明")
        self.assertEqual(calls, ["draft", "publish"])

    def test_draft_changed_during_checks_is_not_published(self):
        second = {**self.remote, "body": "replaced"}
        with (patch.object(rc, "find_release", side_effect=[self.remote, second]),
              patch.object(rc, "compare_downloads"), patch.object(rc, "check_tag"),
              patch.object(rc, "gh") as gh, self.assertRaises(ValueError)):
            rc.publish(self.info, self.assets, "说明", "publish:" + self.tag)
        gh.assert_not_called()

    def test_application_gate_must_actually_execute(self):
        from subprocess import CompletedProcess
        with patch.object(rc.subprocess, "run", return_value=CompletedProcess([], 0, "0 tests", "")):
            with self.assertRaises(ValueError):
                rc.check_app(self.root, self.root / "target")

    def test_executor_has_no_remote_side_effects_in_verify_mode(self):
        from types import SimpleNamespace
        candidate = self.root / "tmp" / "test"
        request = SimpleNamespace(stage="verify", candidate=candidate, commit=self.commit, target_dir=self.root)
        with (patch.object(rc, "ROOT", self.root),
              patch.object(rc, "read_json", side_effect=[self.info, self.proof]),
              patch.object(rc.product, "verify_run"), patch.object(rc, "verify_signed", return_value=self.assets),
              patch.object(rc, "check_app") as app, patch.object(rc, "gh") as gh,
              patch.object(rc, "sign") as sign):
            rc.execute(request)
            app.assert_called_once()
            gh.assert_not_called()
            sign.assert_not_called()
