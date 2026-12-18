from __future__ import annotations

import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import os
import shutil
import stat
import sys
import tempfile
import unittest
import uuid
from pathlib import Path
from typing import Any
from unittest import mock

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey


TOOLS_DIR = Path(__file__).resolve().parent
WORKTREE_ROOT = TOOLS_DIR.parent
TEST_TMP_ROOT = WORKTREE_ROOT / "tmp" / "um2api-s6-sign" / "test-cases"
SIGNATURE_PREFIX = b"UM2API-UPDATE-V1\x00"
SYNTHETIC_PASSWORD = "合成测试口令"
SYNTHETIC_NOTES = "本版本更新说明\n第二行\t制表符"
INSTALLER_NAME = "UM2API-Setup-x64.exe"
PORTABLE_NAME = "UM2API-Windows-x64.zip"
MANIFEST_NAME = "UM2API-update.json"
SIGNATURE_NAME = "UM2API-update.json.sig"
INSTALLER_BYTES = b"MZ-synthetic-installer-payload-0123456789"
PORTABLE_BYTES = b"PK\x03\x04-synthetic-portable-payload-abcdef"


def encode_json(payload: Any) -> bytes:
    return json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def make_synthetic_keypair(
    password: str = SYNTHETIC_PASSWORD,
) -> tuple[Ed25519PrivateKey, bytes, bytes]:
    private_key = Ed25519PrivateKey.generate()
    pem = private_key.private_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PrivateFormat.PKCS8,
        encryption_algorithm=serialization.BestAvailableEncryption(password.encode("utf-8")),
    )
    public_raw = private_key.public_key().public_bytes(
        encoding=serialization.Encoding.Raw,
        format=serialization.PublicFormat.Raw,
    )
    return private_key, pem, public_raw


def make_unencrypted_pem(private_key: Ed25519PrivateKey) -> bytes:
    return private_key.private_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PrivateFormat.PKCS8,
        encryption_algorithm=serialization.NoEncryption(),
    )


def make_ec_encrypted_pem(password: str) -> bytes:
    private_key = ec.generate_private_key(ec.SECP256R1())
    return private_key.private_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PrivateFormat.PKCS8,
        encryption_algorithm=serialization.BestAvailableEncryption(password.encode("utf-8")),
    )


def is_link_like_path(path: Path) -> bool:
    info = os.lstat(path)
    if stat.S_ISLNK(info.st_mode):
        return True
    attributes = getattr(info, "st_file_attributes", 0)
    reparse_flag = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
    if reparse_flag and attributes & reparse_flag:
        return True
    isjunction = getattr(os.path, "isjunction", None)
    return bool(isjunction(path)) if isjunction is not None else False


def remove_directory_link(path: Path) -> None:
    if not os.path.lexists(path):
        return
    if not is_link_like_path(path):
        raise AssertionError("清理夹具拒绝删除非链接路径")
    if os.name == "nt":
        os.rmdir(path)
    else:
        path.unlink()


def load_tool_module(path: Path) -> Any:
    module_name = f"sign_update_under_test_{uuid.uuid4().hex}"
    spec = importlib.util.spec_from_file_location(module_name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError("无法加载被测脚本")
    module = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = module
    spec.loader.exec_module(module)
    return module


class FakeGetpass:
    def __init__(self, password: str | None = None, error: BaseException | None = None):
        self.password = password
        self.error = error
        self.calls: list[str] = []

    def getpass(self, prompt: str = "") -> str:
        self.calls.append(prompt)
        if self.error is not None:
            raise self.error
        if self.password is None:
            raise AssertionError("测试未配置 getpass 返回值")
        return self.password


class SignUpdateTest(unittest.TestCase):
    def setUp(self) -> None:
        TEST_TMP_ROOT.mkdir(parents=True, exist_ok=True)
        self._tempdir = tempfile.TemporaryDirectory(prefix="case_", dir=TEST_TMP_ROOT)
        self.addCleanup(self._tempdir.cleanup)
        self.tmp = Path(self._tempdir.name)
        self.repo = self.tmp / "repo"
        (self.repo / "tools").mkdir(parents=True)
        self.tool_path = self.repo / "tools" / "sign_update.py"
        shutil.copyfile(TOOLS_DIR / "sign_update.py", self.tool_path)
        self.module = load_tool_module(self.tool_path)
        self.addCleanup(sys.modules.pop, self.module.__name__, None)
        self.outside = self.tmp / "outside"
        self.outside.mkdir()
        self.artifacts = self.outside / "artifacts"
        self.artifacts.mkdir()
        self.output = self.outside / "output"
        self.output.mkdir()
        self.notes_file = self.outside / "notes.txt"
        self.notes_file.write_bytes(SYNTHETIC_NOTES.encode("utf-8"))
        self.private_key_path = self.outside / "private.pem"
        self.public_key_path = self.outside / "public.raw"
        self.private_key_obj, self.private_pem, self.public_raw = make_synthetic_keypair()
        self.private_key_path.write_bytes(self.private_pem)
        self.public_key_path.write_bytes(self.public_raw)
        self.installer_path = self.artifacts / INSTALLER_NAME
        self.portable_path = self.artifacts / PORTABLE_NAME
        self.installer_path.write_bytes(INSTALLER_BYTES)
        self.portable_path.write_bytes(PORTABLE_BYTES)
        self.manifest_path = self.output / MANIFEST_NAME
        self.signature_path = self.output / SIGNATURE_NAME

    def create_directory_link(self, link_path: Path, target_path: Path) -> None:
        link_path.parent.mkdir(parents=True, exist_ok=True)
        if os.name == "nt":
            import _winapi

            _winapi.CreateJunction(str(target_path), str(link_path))
        else:
            os.symlink(target_path, link_path, target_is_directory=True)
        self.addCleanup(remove_directory_link, link_path)

    def run_cli(
        self,
        argv: list[str],
        *,
        password_fake: FakeGetpass | None = None,
    ) -> tuple[int, str, str]:
        fake = (
            password_fake
            if password_fake is not None
            else FakeGetpass(error=AssertionError("本命令不应提示输入密码"))
        )
        stdout = io.StringIO()
        stderr = io.StringIO()
        with mock.patch.object(self.module, "getpass", fake):
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = self.module.main(argv)
        return code, stdout.getvalue(), stderr.getvalue()

    @unittest.skipUnless(os.name == "nt", "Windows DPAPI")
    def test_dpapi_signs_for_current_user_without_plaintext_or_overwrite(self) -> None:
        keys = self.outside / "signer"
        create = ["init-windows-key", "--key-dir", str(keys)]
        self.assertEqual(self.run_cli(create)[0], 0)
        private = keys / "update.dpapi"
        public = keys / "update.pub"
        encrypted = private.read_bytes()
        self.assertGreater(len(encrypted), 32)
        self.assertEqual(len(public.read_bytes()), 32)
        self.assertNotEqual(self.run_cli(create)[0], 0)
        self.assertEqual(private.read_bytes(), encrypted)
        sign = self.sign_argv(private_key=private, public_key=public) + ["--windows-dpapi"]
        code, _, error = self.run_cli(sign)
        self.assertEqual(code, 0, error)
        self.assertEqual(self.run_cli(self.verify_argv(public_key=public))[0], 0)
        self.manifest_path.unlink()
        self.signature_path.unlink()
        private.write_bytes(encrypted[:-1] + bytes([encrypted[-1] ^ 1]))
        code, _, error = self.run_cli(sign)
        self.assertNotEqual(code, 0)
        self.assertIn("DPAPI", error)
        self.assertFalse(self.signature_path.exists())
        self.assertFalse(self.manifest_path.exists())
        self.assertNotEqual(self.run_cli(["init-windows-key", "--key-dir", str(self.repo / "keys")])[0], 0)
        self.assertFalse((self.repo / "keys").exists())

    def test_sign_stops_before_the_password_can_be_echoed(self) -> None:
        import getpass
        import warnings

        attempted_input = False

        def insecure_fallback(prompt: str) -> str:
            nonlocal attempted_input
            warnings.warn("echo enabled", getpass.GetPassWarning)
            attempted_input = True
            return "test"

        with mock.patch.object(getpass, "getpass", side_effect=insecure_fallback):
            with self.assertRaises(self.module.UpdateToolError) as error:
                self.module._prompt_password()
        self.assertFalse(attempted_input)
        self.assertIn("回显", error.exception.message)

    def sign_argv(
        self,
        *,
        version: str = "1.0.0-rc.1",
        notes_file: Path | None = None,
        artifacts_dir: Path | None = None,
        output_dir: Path | None = None,
        private_key: Path | None = None,
        public_key: Path | None = None,
    ) -> list[str]:
        return [
            "sign",
            "--version",
            version,
            "--notes-file",
            str(notes_file if notes_file is not None else self.notes_file),
            "--artifacts-dir",
            str(artifacts_dir if artifacts_dir is not None else self.artifacts),
            "--output-dir",
            str(output_dir if output_dir is not None else self.output),
            "--private-key",
            str(private_key if private_key is not None else self.private_key_path),
            "--public-key",
            str(public_key if public_key is not None else self.public_key_path),
        ]

    def verify_argv(
        self,
        *,
        version: str = "1.0.0-rc.1",
        manifest: Path | None = None,
        signature: Path | None = None,
        artifacts_dir: Path | None = None,
        public_key: Path | None = None,
    ) -> list[str]:
        return [
            "verify",
            "--version",
            version,
            "--manifest",
            str(manifest if manifest is not None else self.manifest_path),
            "--signature",
            str(signature if signature is not None else self.signature_path),
            "--artifacts-dir",
            str(artifacts_dir if artifacts_dir is not None else self.artifacts),
            "--public-key",
            str(public_key if public_key is not None else self.public_key_path),
        ]

    def sign_ok(self, **kwargs: Any) -> tuple[str, str, FakeGetpass]:
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, stdout, stderr = self.run_cli(self.sign_argv(**kwargs), password_fake=fake)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(len(fake.calls), 1, "签名应只通过 getpass 询问一次密码")
        return stdout, stderr, fake

    def verify_ok(self, **kwargs: Any) -> tuple[str, str]:
        fake = FakeGetpass(error=AssertionError("verify 不得提示输入密码"))
        code, stdout, stderr = self.run_cli(self.verify_argv(**kwargs), password_fake=fake)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(fake.calls, [])
        return stdout, stderr

    def valid_manifest(
        self,
        *,
        version: str = "1.0.0-rc.1",
        notes: str = SYNTHETIC_NOTES,
        installer_bytes: bytes = INSTALLER_BYTES,
        portable_bytes: bytes = PORTABLE_BYTES,
    ) -> dict[str, Any]:
        return {
            "schema": 1,
            "repository": "dacintliaoyuan/UM2API",
            "target": "windows-x86_64",
            "version": version,
            "notes": notes,
            "installer": {
                "name": INSTALLER_NAME,
                "size": len(installer_bytes),
                "sha256": hashlib.sha256(installer_bytes).hexdigest(),
            },
            "portable": {
                "name": PORTABLE_NAME,
                "size": len(portable_bytes),
                "sha256": hashlib.sha256(portable_bytes).hexdigest(),
            },
        }

    def write_signed_materials(
        self,
        raw_manifest: bytes,
        *,
        signature_override: bytes | None = None,
    ) -> tuple[Path, Path]:
        signature = (
            signature_override
            if signature_override is not None
            else self.private_key_obj.sign(SIGNATURE_PREFIX + raw_manifest)
        )
        signed_dir = self.outside / "signed"
        signed_dir.mkdir(parents=True, exist_ok=True)
        manifest_path = signed_dir / MANIFEST_NAME
        signature_path = signed_dir / SIGNATURE_NAME
        manifest_path.write_bytes(raw_manifest)
        signature_path.write_bytes(signature)
        return manifest_path, signature_path

    def assert_verify_rejects_raw(
        self,
        raw_manifest: bytes,
        expected_fragment: str,
        *,
        version: str = "1.0.0-rc.1",
        artifacts_dir: Path | None = None,
        signature_override: bytes | None = None,
    ) -> None:
        manifest_path, signature_path = self.write_signed_materials(
            raw_manifest,
            signature_override=signature_override,
        )
        code, _, stderr = self.run_cli(
            self.verify_argv(
                version=version,
                manifest=manifest_path,
                signature=signature_path,
                artifacts_dir=artifacts_dir,
            )
        )
        self.assertEqual(code, 1, f"应拒绝输入但返回成功: {stderr}")
        self.assertIn(expected_fragment, stderr)

    def test_sign_and_verify_roundtrip(self) -> None:
        stdout, stderr, fake = self.sign_ok()
        self.assertEqual(len(fake.calls), 1)
        self.assertIn("version: 1.0.0-rc.1", stdout)
        self.assertIn("tag: v1.0.0-rc.1", stdout)
        self.assertIn("prerelease: true", stdout)
        self.assertNotIn(SYNTHETIC_PASSWORD, stdout + stderr)
        self.assertNotIn(self.private_pem.decode("utf-8").strip(), stdout + stderr)

        manifest_bytes = self.manifest_path.read_bytes()
        signature_bytes = self.signature_path.read_bytes()
        self.assertFalse(manifest_bytes.startswith(b"\xef\xbb\xbf"))
        self.assertLessEqual(len(manifest_bytes), 65536)
        self.assertEqual(len(signature_bytes), 64)

        manifest = json.loads(manifest_bytes.decode("utf-8"))
        self.assertEqual(manifest, self.valid_manifest())
        self.assertEqual(
            list(manifest.keys()),
            ["schema", "repository", "target", "version", "notes", "installer", "portable"],
        )
        self.assertEqual(list(manifest["installer"].keys()), ["name", "size", "sha256"])
        self.assertEqual(list(manifest["portable"].keys()), ["name", "size", "sha256"])

        public_key = self.private_key_obj.public_key()
        public_key.verify(signature_bytes, SIGNATURE_PREFIX + manifest_bytes)

        verify_stdout, verify_stderr = self.verify_ok()
        self.assertIn("验证通过", verify_stdout)
        self.assertIn("version: 1.0.0-rc.1", verify_stdout)
        self.assertIn("tag: v1.0.0-rc.1", verify_stdout)
        self.assertIn("prerelease: true", verify_stdout)
        self.assertNotIn(SYNTHETIC_PASSWORD, verify_stdout + verify_stderr)

    def test_tag_and_prerelease_mapping(self) -> None:
        cases = [
            ("1.0.0", "v1.0.0", "false"),
            ("1.0.0-preview.0", "v1.0.0-preview.0", "true"),
            (
                "2147483647.2147483647.2147483647-rc.2147483647",
                "v2147483647.2147483647.2147483647-rc.2147483647",
                "true",
            ),
        ]
        for index, (version, tag, prerelease) in enumerate(cases):
            with self.subTest(version=version):
                output_dir = self.outside / f"mapping-output-{index}"
                output_dir.mkdir()
                stdout, _, _ = self.sign_ok(version=version, output_dir=output_dir)
                self.assertIn(f"tag: {tag}", stdout)
                self.assertIn(f"prerelease: {prerelease}", stdout)
                verify_stdout, _ = self.verify_ok(
                    version=version,
                    manifest=output_dir / MANIFEST_NAME,
                    signature=output_dir / SIGNATURE_NAME,
                )
                self.assertIn(f"tag: {tag}", verify_stdout)
                self.assertIn(f"prerelease: {prerelease}", verify_stdout)

    def test_invalid_versions_rejected(self) -> None:
        invalid_versions = [
            "",
            "v1.0.0",
            "1.0.0+build",
            "1.00.0",
            "1.0.00",
            "1.0.0-rc.01",
            "1.0.0-preview.01",
            "1.0.0-alpha.1",
            "1.0.0-rc",
            "1.0.0-rc.",
            "1.0",
            "1.0.0.0",
            "2147483648.0.0",
            "1.2147483648.0",
            "1.0.2147483648",
            "1.0.0-rc.2147483648",
            "1.0.0-preview.2147483648",
            " 1.0.0",
            "1.0.0\n",
            "١.0.0",
            "1.0.0-RC.1",
            "1.0.0-rc.1+meta",
        ]
        for index, version in enumerate(invalid_versions):
            with self.subTest(version=version):
                output_dir = self.outside / f"invalid-version-output-{index}"
                output_dir.mkdir()
                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                code, _, stderr = self.run_cli(
                    self.sign_argv(version=version, output_dir=output_dir),
                    password_fake=fake,
                )
                self.assertEqual(code, 1, stderr)
                self.assertEqual(fake.calls, [])
                self.assertFalse((output_dir / MANIFEST_NAME).exists())
                self.assertFalse((output_dir / SIGNATURE_NAME).exists())
                code, _, stderr = self.run_cli(self.verify_argv(version=version))
                self.assertEqual(code, 1, stderr)

    def test_oversized_version_digits_rejected_without_traceback(self) -> None:
        oversized = "1" * 4301
        cases = (
            ("major", f"{oversized}.0.0"),
            ("minor", f"1.{oversized}.0"),
            ("patch", f"1.0.{oversized}"),
            ("revision", f"1.0.0-rc.{oversized}"),
        )
        for index, (group_name, version) in enumerate(cases):
            with self.subTest(group_name=group_name):
                output_dir = self.outside / f"oversized-version-output-{index}"
                output_dir.mkdir()
                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                code, stdout, stderr = self.run_cli(
                    self.sign_argv(version=version, output_dir=output_dir),
                    password_fake=fake,
                )
                self.assertEqual(code, 1, stderr)
                self.assertEqual(stdout, "")
                self.assertIn("超出", stderr)
                self.assertNotIn("Traceback", stderr)
                self.assertEqual(fake.calls, [])
                self.assertFalse((output_dir / MANIFEST_NAME).exists())
                self.assertFalse((output_dir / SIGNATURE_NAME).exists())

                code, stdout, stderr = self.run_cli(self.verify_argv(version=version))
                self.assertEqual(code, 1, stderr)
                self.assertEqual(stdout, "")
                self.assertIn("超出", stderr)
                self.assertNotIn("Traceback", stderr)

    def test_sign_rejects_wrong_public_key_and_writes_nothing(self) -> None:
        _, _, other_public = make_synthetic_keypair()
        other_path = self.outside / "other-public.raw"
        other_path.write_bytes(other_public)
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(
            self.sign_argv(public_key=other_path),
            password_fake=fake,
        )
        self.assertEqual(code, 1)
        self.assertIn("公钥", stderr)
        self.assertEqual(len(fake.calls), 1)
        self.assertFalse(self.manifest_path.exists())
        self.assertFalse(self.signature_path.exists())

    def test_verify_rejects_wrong_public_key_and_wrong_version(self) -> None:
        self.sign_ok()
        _, _, other_public = make_synthetic_keypair()
        other_path = self.outside / "other-public.raw"
        other_path.write_bytes(other_public)
        code, _, stderr = self.run_cli(self.verify_argv(public_key=other_path))
        self.assertEqual(code, 1)
        self.assertIn("签名", stderr)
        code, _, stderr = self.run_cli(self.verify_argv(version="1.0.0-rc.2"))
        self.assertEqual(code, 1)
        self.assertIn("版本", stderr)

    def test_verify_rejects_tampering_and_reserialization(self) -> None:
        self.sign_ok()
        original_manifest = self.manifest_path.read_bytes()
        original_signature = self.signature_path.read_bytes()
        original_installer = self.installer_path.read_bytes()
        original_portable = self.portable_path.read_bytes()
        parsed = json.loads(original_manifest.decode("utf-8"))

        tampered_manifest = original_manifest.replace(
            "本版本更新说明".encode("utf-8"),
            "本版本更新说明!".encode("utf-8"),
            1,
        )
        self.assertNotEqual(tampered_manifest, original_manifest)
        self.manifest_path.write_bytes(tampered_manifest)
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("签名", stderr)

        reserialized = json.dumps(parsed, ensure_ascii=False, indent=2).encode("utf-8")
        self.assertNotEqual(reserialized, original_manifest)
        self.manifest_path.write_bytes(reserialized)
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("签名", stderr)
        self.manifest_path.write_bytes(original_manifest)

        bad_signature = bytearray(original_signature)
        bad_signature[0] ^= 0x01
        self.signature_path.write_bytes(bytes(bad_signature))
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("签名", stderr)
        self.signature_path.write_bytes(original_signature)

        self.installer_path.write_bytes(original_installer + b"x")
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("安装包", stderr)
        self.installer_path.write_bytes(original_installer)

        tampered_portable = bytearray(original_portable)
        tampered_portable[-1] ^= 0x01
        self.portable_path.write_bytes(bytes(tampered_portable))
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("便携包", stderr)
        self.portable_path.write_bytes(original_portable)

        self.installer_path.write_bytes(original_portable)
        self.portable_path.write_bytes(original_installer)
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("不一致", stderr)
        self.installer_path.write_bytes(original_installer)
        self.portable_path.write_bytes(original_portable)
        self.verify_ok()

    def test_verify_rejects_bad_signature_and_public_key_lengths(self) -> None:
        self.sign_ok()
        original_signature = self.signature_path.read_bytes()
        for bad_signature in (
            original_signature[:63],
            original_signature + b"\x00",
            b"",
            original_signature.hex().encode("ascii"),
        ):
            self.signature_path.write_bytes(bad_signature)
            code, _, stderr = self.run_cli(self.verify_argv())
            self.assertEqual(code, 1, stderr)
            self.assertIn("64", stderr)
        self.signature_path.write_bytes(original_signature)

        for index, bad_public in enumerate(
            (
                self.public_raw[:31],
                self.public_raw + b"\x00",
                self.public_raw.hex().encode("ascii"),
                b"",
            )
        ):
            public_path = self.outside / f"bad-public-{index}.raw"
            public_path.write_bytes(bad_public)
            code, _, stderr = self.run_cli(self.verify_argv(public_key=public_path))
            self.assertEqual(code, 1, stderr)
            self.assertIn("32", stderr)

    def test_manifest_rejects_unknown_missing_and_wrong_types(self) -> None:
        base = self.valid_manifest()
        cases: list[tuple[str, dict[str, Any], str]] = []

        payload = copy.deepcopy(base)
        payload["extra"] = 1
        cases.append(("unknown-top", payload, "未知字段"))

        payload = copy.deepcopy(base)
        payload.pop("notes")
        cases.append(("missing-top", payload, "缺少字段"))

        payload = copy.deepcopy(base)
        payload["installer"]["extra"] = 1
        cases.append(("unknown-nested", payload, "未知字段"))

        payload = copy.deepcopy(base)
        payload["portable"].pop("sha256")
        cases.append(("missing-nested", payload, "缺少字段"))

        for schema_value in (2, True, "1", 1.0):
            payload = copy.deepcopy(base)
            payload["schema"] = schema_value
            cases.append((f"schema-{schema_value!r}", payload, "schema"))

        payload = copy.deepcopy(base)
        payload["repository"] = "someone/else"
        cases.append(("repository", payload, "repository"))

        payload = copy.deepcopy(base)
        payload["target"] = "windows-arm64"
        cases.append(("target", payload, "target"))

        payload = copy.deepcopy(base)
        payload["installer"]["name"] = PORTABLE_NAME
        cases.append(("installer-name-swap", payload, "installer"))

        payload = copy.deepcopy(base)
        payload["portable"]["name"] = "../" + PORTABLE_NAME
        cases.append(("portable-name-traversal", payload, "portable"))

        payload = copy.deepcopy(base)
        payload["installer"]["name"] = "C:/" + INSTALLER_NAME
        cases.append(("installer-name-absolute", payload, "installer"))

        for bad_size in (0, 536870913, True, 1.0, "123"):
            payload = copy.deepcopy(base)
            payload["installer"]["size"] = bad_size
            cases.append((f"installer-size-{bad_size!r}", payload, "size"))

        for bad_sha in ("A" * 64, "a" * 63, "a" * 65, "g" * 64, 123):
            payload = copy.deepcopy(base)
            payload["portable"]["sha256"] = bad_sha
            cases.append((f"portable-sha-{bad_sha!r}", payload, "sha256"))

        for label, payload, expected_fragment in cases:
            with self.subTest(case=label):
                self.assert_verify_rejects_raw(encode_json(payload), expected_fragment)

    def test_manifest_size_upper_bound_is_schema_valid_but_must_match_file(self) -> None:
        payload = self.valid_manifest()
        payload["installer"]["size"] = 536870912
        self.assert_verify_rejects_raw(encode_json(payload), "不一致")

    def test_manifest_rejects_duplicate_fields_and_invalid_json(self) -> None:
        valid_raw = encode_json(self.valid_manifest())

        top_duplicate = valid_raw.replace(b'"schema":1,', b'"schema":1,"schema":1,', 1)
        self.assertNotEqual(top_duplicate, valid_raw)
        self.assert_verify_rejects_raw(top_duplicate, "重复字段")

        escaped_duplicate = valid_raw.replace(
            b'"schema":1,',
            b'"schema":1,"\\u0073chema":1,',
            1,
        )
        self.assertNotEqual(escaped_duplicate, valid_raw)
        self.assert_verify_rejects_raw(escaped_duplicate, "重复字段")

        nested_duplicate = valid_raw.replace(
            b'"name":"UM2API-Setup-x64.exe"',
            b'"name":"UM2API-Setup-x64.exe","name":"UM2API-Setup-x64.exe"',
            1,
        )
        self.assertNotEqual(nested_duplicate, valid_raw)
        self.assert_verify_rejects_raw(nested_duplicate, "重复字段")

        self.assert_verify_rejects_raw(b"\xef\xbb\xbf" + valid_raw, "BOM")
        self.assert_verify_rejects_raw(valid_raw + b"\xff", "UTF-8")
        self.assert_verify_rejects_raw(valid_raw + b"x", "JSON")
        self.assert_verify_rejects_raw(b"[]", "JSON")

        nan_raw = valid_raw.replace(
            b'"size":' + str(len(INSTALLER_BYTES)).encode("ascii"),
            b'"size":NaN',
            1,
        )
        self.assertNotEqual(nan_raw, valid_raw)
        self.assert_verify_rejects_raw(nan_raw, "JSON")

        oversized = valid_raw + b" " * (65537 - len(valid_raw))
        self.assertEqual(len(oversized), 65537)
        self.assert_verify_rejects_raw(oversized, "65536")

    def test_notes_rules(self) -> None:
        allowed_notes = "  说明第一行\n\t第二行  "
        self.notes_file.write_bytes(allowed_notes.encode("utf-8"))
        output_dir = self.outside / "allowed-notes-output"
        output_dir.mkdir()
        self.sign_ok(notes_file=self.notes_file, output_dir=output_dir)
        manifest = json.loads((output_dir / MANIFEST_NAME).read_bytes().decode("utf-8"))
        self.assertEqual(manifest["notes"], allowed_notes)

        invalid_files: list[tuple[str, bytes]] = [
            ("empty", b""),
            ("whitespace", " \t\n".encode("utf-8")),
            ("crlf", "第一行\r\n第二行".encode("utf-8")),
            ("nul", b"a\x00b"),
            ("del", b"a\x7fb"),
            ("unit-separator", b"a\x1fb"),
            ("bom", b"\xef\xbb\xbf" + "说明".encode("utf-8")),
            ("invalid-utf8", b"\xff\xfe"),
            ("too-long-ascii", b"a" * 16385),
            ("too-long-utf8", "中".encode("utf-8") * 5462),
        ]
        for index, (label, payload) in enumerate(invalid_files):
            with self.subTest(case=label):
                notes_path = self.outside / f"notes-{index}.txt"
                notes_path.write_bytes(payload)
                output_dir = self.outside / f"bad-notes-output-{index}"
                output_dir.mkdir()
                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                code, _, stderr = self.run_cli(
                    self.sign_argv(notes_file=notes_path, output_dir=output_dir),
                    password_fake=fake,
                )
                self.assertEqual(code, 1, stderr)
                self.assertEqual(fake.calls, [])
                self.assertFalse((output_dir / MANIFEST_NAME).exists())
                self.assertFalse((output_dir / SIGNATURE_NAME).exists())

        exact_path = self.outside / "notes-exact.txt"
        exact_path.write_bytes(b"a" * 16384)
        exact_output = self.outside / "exact-notes-output"
        exact_output.mkdir()
        self.sign_ok(notes_file=exact_path, output_dir=exact_output)

        for index, bad_notes in enumerate(
            ("", "   ", "a\rb", "a\x00b", "a\x7fb", "中" * 5462)
        ):
            with self.subTest(verify_notes=index):
                payload = self.valid_manifest(notes=bad_notes)
                self.assert_verify_rejects_raw(encode_json(payload), "notes")

    def test_refuses_overwrite_and_preserves_existing_files(self) -> None:
        sentinel_manifest = b"existing manifest"
        sentinel_signature = b"existing signature"

        self.manifest_path.write_bytes(sentinel_manifest)
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(self.sign_argv(), password_fake=fake)
        self.assertEqual(code, 1)
        self.assertIn("拒绝覆盖", stderr)
        self.assertEqual(fake.calls, [])
        self.assertEqual(self.manifest_path.read_bytes(), sentinel_manifest)
        self.assertFalse(self.signature_path.exists())
        self.manifest_path.unlink()

        self.signature_path.write_bytes(sentinel_signature)
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(self.sign_argv(), password_fake=fake)
        self.assertEqual(code, 1)
        self.assertIn("拒绝覆盖", stderr)
        self.assertEqual(fake.calls, [])
        self.assertEqual(self.signature_path.read_bytes(), sentinel_signature)
        self.assertFalse(self.manifest_path.exists())

    def test_failure_during_write_leaves_no_half_release(self) -> None:
        for index, precreate in enumerate((False, True)):
            with self.subTest(precreate=precreate):
                output_dir = self.outside / f"atomic-output-{index}"
                unrelated: Path | None = None
                if precreate:
                    output_dir.mkdir()
                    unrelated = output_dir / "keep.txt"
                    unrelated.write_bytes(b"keep")
                real_open = os.open

                def failing_open(
                    path: Any,
                    flags: int,
                    mode: int = 0o777,
                    *args: Any,
                    **kwargs: Any,
                ) -> int:
                    if Path(path).name == SIGNATURE_NAME:
                        raise OSError(5, "synthetic write failure")
                    return real_open(path, flags, mode, *args, **kwargs)

                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                with mock.patch.object(self.module.os, "open", side_effect=failing_open):
                    code, _, stderr = self.run_cli(
                        self.sign_argv(output_dir=output_dir),
                        password_fake=fake,
                    )
                self.assertEqual(code, 4, stderr)
                self.assertIn("写入", stderr)
                if precreate:
                    self.assertTrue(output_dir.is_dir())
                    self.assertEqual(unrelated.read_bytes(), b"keep")
                else:
                    self.assertFalse(output_dir.exists())
                self.assertFalse((output_dir / MANIFEST_NAME).exists())
                self.assertFalse((output_dir / SIGNATURE_NAME).exists())

    def test_failure_before_write_does_not_create_output_dir(self) -> None:
        self.installer_path.unlink()
        output_dir = self.outside / "never-created"
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(
            self.sign_argv(output_dir=output_dir),
            password_fake=fake,
        )
        self.assertEqual(code, 1, stderr)
        self.assertEqual(fake.calls, [])
        self.assertFalse(output_dir.exists())

    def test_private_key_must_be_outside_repo_artifacts_and_output(self) -> None:
        inside_repo = self.repo / "private.pem"
        inside_repo.write_bytes(self.private_pem)
        cases = [
            ("repo", inside_repo, "代码仓库"),
            ("artifacts", self.artifacts / "private.pem", "产物目录"),
            ("output", self.output / "private.pem", "输出目录"),
        ]
        for label, key_path, expected_fragment in cases:
            with self.subTest(case=label):
                if label != "repo":
                    key_path.write_bytes(self.private_pem)
                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                code, _, stderr = self.run_cli(
                    self.sign_argv(private_key=key_path),
                    password_fake=fake,
                )
                self.assertEqual(code, 1, stderr)
                self.assertIn(expected_fragment, stderr)
                self.assertEqual(fake.calls, [])
                self.assertFalse(self.manifest_path.exists())
                self.assertFalse(self.signature_path.exists())

    def test_private_key_format_password_and_prompt(self) -> None:
        unencrypted = self.outside / "unencrypted.pem"
        unencrypted.write_bytes(make_unencrypted_pem(self.private_key_obj))
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(
            self.sign_argv(private_key=unencrypted),
            password_fake=fake,
        )
        self.assertEqual(code, 1)
        self.assertIn("ENCRYPTED PRIVATE KEY", stderr)
        self.assertEqual(fake.calls, [])
        self.assertFalse(self.manifest_path.exists())

        ec_key = self.outside / "ec-encrypted.pem"
        ec_key.write_bytes(make_ec_encrypted_pem(SYNTHETIC_PASSWORD))
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(
            self.sign_argv(private_key=ec_key),
            password_fake=fake,
        )
        self.assertEqual(code, 1)
        self.assertIn("Ed25519", stderr)
        self.assertFalse(self.manifest_path.exists())

        fake = FakeGetpass("错误口令")
        code, _, stderr = self.run_cli(self.sign_argv(), password_fake=fake)
        self.assertEqual(code, 1)
        self.assertIn("解密", stderr)
        self.assertFalse(self.manifest_path.exists())

        for error in (KeyboardInterrupt(), EOFError()):
            with self.subTest(error=type(error).__name__):
                fake = FakeGetpass(error=error)
                code, _, stderr = self.run_cli(self.sign_argv(), password_fake=fake)
                self.assertEqual(code, 3)
                self.assertIn("取消", stderr)
                self.assertFalse(self.manifest_path.exists())

        fake = FakeGetpass("")
        code, _, stderr = self.run_cli(self.sign_argv(), password_fake=fake)
        self.assertEqual(code, 3)
        self.assertIn("取消", stderr)
        self.assertFalse(self.manifest_path.exists())

        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as raised:
                self.module.main(self.sign_argv() + ["--password", "x"])
        self.assertEqual(raised.exception.code, 2)

        with mock.patch.dict(os.environ, {"UM2API_SIGN_PASSWORD": "环境里的假口令"}):
            fake = FakeGetpass(SYNTHETIC_PASSWORD)
            code, _, stderr = self.run_cli(self.sign_argv(), password_fake=fake)
            self.assertEqual(code, 0, stderr)
            self.assertEqual(len(fake.calls), 1)

    def test_key_files_must_be_regular_and_not_symlinks(self) -> None:
        directory_key = self.outside / "key-dir"
        directory_key.mkdir()
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(
            self.sign_argv(private_key=directory_key),
            password_fake=fake,
        )
        self.assertEqual(code, 1)
        self.assertIn("普通文件", stderr)
        self.assertEqual(fake.calls, [])

        link_path = self.outside / "private-link.pem"
        try:
            os.symlink(self.private_key_path, link_path)
        except (OSError, NotImplementedError):
            return
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, _, stderr = self.run_cli(
            self.sign_argv(private_key=link_path),
            password_fake=fake,
        )
        self.assertEqual(code, 1)
        self.assertIn("符号链接", stderr)
        self.assertEqual(fake.calls, [])

    def test_rejects_dotdot_components_in_sign_and_verify_paths(self) -> None:
        detour = self.outside / "dotdot-detour"
        detour.mkdir()
        dotted_notes = detour / ".." / "notes.txt"
        dotted_artifacts = detour / ".." / "artifacts"
        dotted_public_key = detour / ".." / "public.raw"
        dotted_private_key = detour / ".." / "private.pem"
        sign_cases = (
            ("notes", {"notes_file": dotted_notes}),
            ("artifacts", {"artifacts_dir": dotted_artifacts}),
            ("public-key", {"public_key": dotted_public_key}),
            ("private-key", {"private_key": dotted_private_key}),
        )
        for index, (label, overrides) in enumerate(sign_cases):
            with self.subTest(command="sign", case=label):
                output_dir = self.outside / f"dotdot-sign-output-{index}"
                kwargs = {"output_dir": output_dir}
                kwargs.update(overrides)
                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                code, stdout, stderr = self.run_cli(
                    self.sign_argv(**kwargs),
                    password_fake=fake,
                )
                self.assertEqual(code, 1, stderr)
                self.assertEqual(stdout, "")
                self.assertNotIn("Traceback", stderr)
                self.assertEqual(fake.calls, [])
                self.assertFalse(output_dir.exists())

        dotted_output_dir = self.outside / "dotdot-output-dir"
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, stdout, stderr = self.run_cli(
            self.sign_argv(
                output_dir=detour / ".." / dotted_output_dir.name,
            ),
            password_fake=fake,
        )
        self.assertEqual(code, 1, stderr)
        self.assertEqual(stdout, "")
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(fake.calls, [])
        self.assertFalse(dotted_output_dir.exists())

        self.sign_ok()
        verify_cases = (
            ("manifest", {"manifest": detour / ".." / "output" / MANIFEST_NAME}),
            ("signature", {"signature": detour / ".." / "output" / SIGNATURE_NAME}),
            ("artifacts", {"artifacts_dir": dotted_artifacts}),
            ("public-key", {"public_key": dotted_public_key}),
        )
        for label, overrides in verify_cases:
            with self.subTest(command="verify", case=label):
                code, stdout, stderr = self.run_cli(self.verify_argv(**overrides))
                self.assertEqual(code, 1, stderr)
                self.assertEqual(stdout, "")
                self.assertNotIn("Traceback", stderr)

    def test_rejects_reparse_ancestors_for_reads_and_writes(self) -> None:
        linked_root = self.tmp / "linked-root"
        self.create_directory_link(linked_root, self.outside)
        (self.outside / "nested").mkdir()

        sign_cases = (
            ("notes", {"notes_file": linked_root / "notes.txt"}),
            ("artifacts", {"artifacts_dir": linked_root / "artifacts"}),
            ("public-key", {"public_key": linked_root / "public.raw"}),
            ("private-key", {"private_key": linked_root / "private.pem"}),
        )
        for index, (label, overrides) in enumerate(sign_cases):
            with self.subTest(command="sign", case=label):
                output_dir = self.outside / f"linked-sign-output-{index}"
                kwargs = {"output_dir": output_dir}
                kwargs.update(overrides)
                fake = FakeGetpass(SYNTHETIC_PASSWORD)
                code, stdout, stderr = self.run_cli(
                    self.sign_argv(**kwargs),
                    password_fake=fake,
                )
                self.assertEqual(code, 1, stderr)
                self.assertEqual(stdout, "")
                self.assertNotIn("Traceback", stderr)
                self.assertEqual(fake.calls, [])
                self.assertFalse(output_dir.exists())

        linked_output_dir = self.outside / "nested" / "linked-output"
        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, stdout, stderr = self.run_cli(
            self.sign_argv(output_dir=linked_root / "nested" / linked_output_dir.name),
            password_fake=fake,
        )
        self.assertEqual(code, 1, stderr)
        self.assertEqual(stdout, "")
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(fake.calls, [])
        self.assertFalse(linked_output_dir.exists())

        self.sign_ok()
        verify_cases = (
            (
                "manifest",
                {"manifest": linked_root / "output" / MANIFEST_NAME},
            ),
            (
                "signature",
                {"signature": linked_root / "output" / SIGNATURE_NAME},
            ),
            ("artifacts", {"artifacts_dir": linked_root / "artifacts"}),
            ("public-key", {"public_key": linked_root / "public.raw"}),
        )
        for label, overrides in verify_cases:
            with self.subTest(command="verify", case=label):
                code, stdout, stderr = self.run_cli(self.verify_argv(**overrides))
                self.assertEqual(code, 1, stderr)
                self.assertEqual(stdout, "")
                self.assertNotIn("Traceback", stderr)

    def test_output_junction_to_outside_is_rejected_and_target_preserved(self) -> None:
        output_dir = self.outside / "junction-output"
        output_dir.mkdir()
        outside_target = self.outside / "junction-target"
        outside_target.mkdir()
        self.create_directory_link(output_dir / MANIFEST_NAME, outside_target)

        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, stdout, stderr = self.run_cli(
            self.sign_argv(output_dir=output_dir),
            password_fake=fake,
        )
        self.assertEqual(code, 1, stderr)
        self.assertEqual(stdout, "")
        self.assertEqual(fake.calls, [])
        self.assertTrue(is_link_like_path(output_dir / MANIFEST_NAME))
        self.assertEqual(list(outside_target.iterdir()), [])
        self.assertFalse((output_dir / SIGNATURE_NAME).exists())

    def test_private_key_actual_location_is_rejected_through_directory_link(
        self,
    ) -> None:
        linked_output = self.tmp / "linked-output"
        self.create_directory_link(linked_output, self.output)
        linked_private_key = self.output / "linked-private.pem"
        linked_private_key.write_bytes(self.private_pem)

        fake = FakeGetpass(SYNTHETIC_PASSWORD)
        code, stdout, stderr = self.run_cli(
            self.sign_argv(
                private_key=linked_output / linked_private_key.name,
            ),
            password_fake=fake,
        )
        self.assertEqual(code, 1, stderr)
        self.assertEqual(stdout, "")
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(fake.calls, [])
        self.assertFalse(self.manifest_path.exists())
        self.assertFalse(self.signature_path.exists())

    def test_sign_rejects_invalid_artifacts(self) -> None:
        self.installer_path.write_bytes(b"")
        code, _, stderr = self.run_cli(
            self.sign_argv(),
            password_fake=FakeGetpass(SYNTHETIC_PASSWORD),
        )
        self.assertEqual(code, 1)
        self.assertIn("安装包", stderr)
        self.installer_path.write_bytes(INSTALLER_BYTES)

        self.portable_path.unlink()
        code, _, stderr = self.run_cli(
            self.sign_argv(),
            password_fake=FakeGetpass(SYNTHETIC_PASSWORD),
        )
        self.assertEqual(code, 1)
        self.assertIn("便携包", stderr)
        self.assertFalse(self.manifest_path.exists())

    def test_minimum_artifact_size_accepted(self) -> None:
        self.installer_path.write_bytes(b"i")
        self.portable_path.write_bytes(b"p")
        stdout, _, _ = self.sign_ok()
        self.assertIn("size=1", stdout)
        self.verify_ok()

    def test_sign_rejects_oversized_artifact_before_streaming(self) -> None:
        with self.installer_path.open("wb") as handle:
            handle.truncate(536870913)
        code, _, stderr = self.run_cli(
            self.sign_argv(),
            password_fake=FakeGetpass(SYNTHETIC_PASSWORD),
        )
        self.assertEqual(code, 1)
        self.assertIn("安装包", stderr)
        self.assertFalse(self.manifest_path.exists())

    def test_sign_rejects_bad_directories(self) -> None:
        output_file = self.outside / "output-file"
        output_file.write_bytes(b"x")
        code, _, stderr = self.run_cli(
            self.sign_argv(output_dir=output_file),
            password_fake=FakeGetpass(SYNTHETIC_PASSWORD),
        )
        self.assertEqual(code, 1)
        self.assertIn("目录", stderr)

        missing_artifacts = self.outside / "missing-artifacts"
        code, _, stderr = self.run_cli(
            self.sign_argv(artifacts_dir=missing_artifacts),
            password_fake=FakeGetpass(SYNTHETIC_PASSWORD),
        )
        self.assertEqual(code, 1)
        self.assertIn("产物目录", stderr)

        artifacts_file = self.outside / "artifacts-file"
        artifacts_file.write_bytes(b"x")
        code, _, stderr = self.run_cli(
            self.sign_argv(artifacts_dir=artifacts_file),
            password_fake=FakeGetpass(SYNTHETIC_PASSWORD),
        )
        self.assertEqual(code, 1)
        self.assertIn("产物目录", stderr)

    def test_verify_rejects_illegal_paths_and_non_regular_files(self) -> None:
        self.sign_ok()

        wrong_manifest = self.outside / "manifest.json"
        shutil.copyfile(self.manifest_path, wrong_manifest)
        code, _, stderr = self.run_cli(self.verify_argv(manifest=wrong_manifest))
        self.assertEqual(code, 1)
        self.assertIn(MANIFEST_NAME, stderr)

        wrong_signature = self.outside / "signature.sig"
        shutil.copyfile(self.signature_path, wrong_signature)
        code, _, stderr = self.run_cli(self.verify_argv(signature=wrong_signature))
        self.assertEqual(code, 1)
        self.assertIn(SIGNATURE_NAME, stderr)

        directory_manifest = self.outside / "dir-manifest" / MANIFEST_NAME
        directory_manifest.mkdir(parents=True)
        code, _, stderr = self.run_cli(self.verify_argv(manifest=directory_manifest))
        self.assertEqual(code, 1)
        self.assertIn("普通文件", stderr)

        unc_manifest = Path("//server/share/" + MANIFEST_NAME)
        code, _, stderr = self.run_cli(self.verify_argv(manifest=unc_manifest))
        self.assertEqual(code, 1)
        self.assertIn("本地路径", stderr)

        device_manifest = Path("//./NUL/" + MANIFEST_NAME)
        code, _, stderr = self.run_cli(self.verify_argv(manifest=device_manifest))
        self.assertEqual(code, 1)
        self.assertIn("本地路径", stderr)

        self.installer_path.unlink()
        self.installer_path.mkdir()
        code, _, stderr = self.run_cli(self.verify_argv())
        self.assertEqual(code, 1)
        self.assertIn("普通文件", stderr)

    def test_output_does_not_leak_secrets_or_local_paths(self) -> None:
        sign_stdout, sign_stderr, _ = self.sign_ok()
        verify_stdout, verify_stderr = self.verify_ok()
        combined = sign_stdout + sign_stderr + verify_stdout + verify_stderr
        self.assertNotIn(SYNTHETIC_PASSWORD, combined)
        self.assertNotIn("BEGIN ENCRYPTED PRIVATE KEY", combined)
        self.assertNotIn(str(self.tmp), combined)
        self.assertNotIn(str(self.repo), combined)


if __name__ == "__main__":
    unittest.main()
