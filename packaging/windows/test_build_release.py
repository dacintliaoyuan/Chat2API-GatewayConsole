"""本地预览包的边界测试。仅生成临时文件，不运行安装程序。"""

import hashlib
import io
import json
from contextlib import redirect_stdout
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

import build_release as build
import release_version as versions
import verify_release as verify


TEST_TMP_ROOT = (
    Path(__file__).resolve().parents[2] / "tmp" / "um2api-s6-bundle" / "package-tests"
)


def pe(subsystem=2, machine=0x8664):
    image = bytearray(512)
    image[:2] = b"MZ"
    struct.pack_into("<I", image, 60, 128)
    struct.pack_into("<4sH", image, 128, b"PE\0\0", machine)
    struct.pack_into("<HHH", image, 148, 240, 0x22, 0x20B)
    struct.pack_into("<H", image, 128 + 24 + 68, subsystem)
    return bytes(image)


class PackageTests(unittest.TestCase):
    def setUp(self):
        TEST_TMP_ROOT.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=TEST_TMP_ROOT, prefix="发布 专用 ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.desktop = self.root / "um-desktop.exe"
        self.gateway = self.root / "um-gateway-candidate.exe"
        self.desktop.write_bytes(pe())
        self.gateway.write_bytes(pe(3))
        self.output = self.root / "成品"
        self.inventory = self.root / "材料"
        self.cargo_manifest = self.root / "desktop-Cargo.toml"
        self.cargo_manifest.write_text(
            '[package]\nname = "um-desktop"\nversion = "1.0.0-rc.1"\n',
            encoding="utf-8",
        )
        source = "registry+https://github.com/rust-lang/crates.io-index"
        slug = "demo-1.0-" + hashlib.sha256(source.encode()).hexdigest()[:12]
        self.lic = self.inventory / "licenses" / slug / "LICENSE"
        self.lic.parent.mkdir(parents=True)
        self.lic.write_bytes(b"sample license")
        self.record = {
            "name": self.lic.name,
            "path": self.lic.relative_to(self.inventory).as_posix(),
            "sha256": hashlib.sha256(self.lic.read_bytes()).hexdigest(),
        }
        self.manifest = {
            "schema_version": 1,
            "mode": "inventory",
            "complete": False,
            "issues": [{"code": "missing_repository", "package": "demo"}],
            "packages": [{"name": "demo", "version": "1.0", "source": source, "files": [self.record]}],
            "summary": {"copied_license_files": 1, "third_party_packages": 1, "issue_count": 1},
            "targets": [
                {"package": package, "target": "x86_64-pc-windows-msvc"}
                for package in ("um-desktop", "um-gateway")
            ],
        }
        self.save()

    def save(self):
        (self.inventory / "manifest.json").write_text(json.dumps(self.manifest), encoding="utf-8")

    def make_strict_manifest(self):
        self.manifest["mode"] = "strict"
        self.manifest["complete"] = True
        self.manifest["issues"] = []
        self.manifest["summary"]["issue_count"] = 0
        self.manifest["summary"]["complete"] = True
        self.manifest["summary"]["packages_without_license_files"] = 0
        self.manifest["summary"]["packages_with_license_file_issues"] = 0
        self.manifest["packages"][0]["complete"] = True
        self.save()

    def update_manifest_payload(self, version="1.0.0-rc.1"):
        installer = (self.output / "UM2API-Setup-x64.exe").read_bytes()
        portable = (self.output / "UM2API-Windows-x64.zip").read_bytes()
        return {
            "schema": 1,
            "repository": "dacintliaoyuan/UM2API",
            "target": "windows-x86_64",
            "version": version,
            "notes": "候选版本更新说明",
            "installer": {
                "name": "UM2API-Setup-x64.exe",
                "size": len(installer),
                "sha256": hashlib.sha256(installer).hexdigest(),
            },
            "portable": {
                "name": "UM2API-Windows-x64.zip",
                "size": len(portable),
                "sha256": hashlib.sha256(portable).hexdigest(),
            },
        }

    def write_update_manifest(self, payload, raw=None, name="UM2API-update.json", directory=None):
        target_dir = directory or (self.root / "update")
        target_dir.mkdir(parents=True, exist_ok=True)
        path = target_dir / name
        if raw is None:
            raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        path.write_bytes(raw)
        return path

    def build(self, compiler=None):
        def fake_compiler(payload, setup, number):
            self.assertEqual(number, 5)
            self.assertEqual({p.name for p in payload.iterdir()}, set(verify.PAYLOAD))
            self.assertEqual((payload / "UM2API.exe").read_bytes(), self.desktop.read_bytes())
            self.assertEqual((payload / "um-gateway.exe").read_bytes(), self.gateway.read_bytes())
            self.assertNotIn("portable.flag", verify.PAYLOAD)
            setup.write_bytes(pe())

        build.build_preview(self.desktop, self.gateway, self.inventory, self.output,
                            5, compiler or fake_compiler)

    def build_version(self, compiler=None, version="1.0.0-rc.1"):
        parsed = versions.parse_release_version(version)

        def fake_compiler(payload, setup, release_version):
            self.assertEqual(release_version, parsed)
            self.assertEqual({p.name for p in payload.iterdir()}, set(verify.PAYLOAD))
            self.assertEqual((payload / "UM2API.exe").read_bytes(), self.desktop.read_bytes())
            self.assertEqual((payload / "um-gateway.exe").read_bytes(), self.gateway.read_bytes())
            self.assertNotIn("portable.flag", verify.PAYLOAD)
            setup.write_bytes(pe())

        build.build_version(
            self.desktop,
            self.gateway,
            self.inventory,
            self.output,
            version,
            compiler or fake_compiler,
            cargo_manifest=self.cargo_manifest,
        )

    def test_same_allowlist_and_portable_marker_without_user_or_tool_files(self):
        for name in ("credentials.json", "desktop.json", "portable.flag", "gateway.log",
                     "secret.key", "foo.py", "runtime.dll"):
            (self.root / name).write_bytes(b"NEVER-INCLUDE")
        self.build()
        verify.verify_output(self.output)
        self.assertEqual(set(p.name for p in self.output.iterdir()),
                         {"UM2API-Setup-x64.exe", "UM2API-Windows-x64.zip", "SHA256SUMS.txt"})
        with zipfile.ZipFile(self.output / verify.ARCHIVE) as archive:
            self.assertEqual(archive.read("UM2API/portable.flag"), b"")
            self.assertEqual(archive.read("UM2API/UM2API.exe"), pe())
            self.assertEqual(archive.read("UM2API/um-gateway.exe"), pe(3))
            self.assertFalse(any(b"NEVER-INCLUDE" in archive.read(n) for n in archive.namelist()))
            with zipfile.ZipFile(io.BytesIO(archive.read("UM2API/ThirdParty.zip"))) as notices:
                self.assertEqual(json.loads(notices.read("manifest.json")), self.manifest)
                self.assertEqual(notices.read(self.record["path"]), b"sample license")
                self.assertIn("JetBrainsMono/OFL.txt", notices.namelist())

    def test_third_party_archive_includes_root_license_verbatim(self):
        self.build()
        expected = (build.PROJECT / "LICENSE").read_bytes()
        self.assertTrue(expected)
        with zipfile.ZipFile(self.output / verify.ARCHIVE) as archive:
            with zipfile.ZipFile(io.BytesIO(archive.read("UM2API/ThirdParty.zip"))) as notices:
                self.assertEqual(notices.read("LICENSE"), expected)
                self.assertEqual(
                    sorted(notices.namelist()),
                    sorted(
                        [
                            "LICENSE",
                            "manifest.json",
                            "JetBrainsMono/OFL.txt",
                            "THIRD_PARTY_NOTICES.md",
                            *[entry["path"] for entry in verify.inventory_files(self.manifest)],
                        ]
                    ),
                )

    def test_verifier_requires_exact_root_license_and_rejects_tampering(self):
        self.build()
        archive_path = self.output / verify.ARCHIVE
        with zipfile.ZipFile(archive_path) as archive:
            content = {name: archive.read(name) for name in archive.namelist()}
        third_party_name = "UM2API/ThirdParty.zip"
        with zipfile.ZipFile(io.BytesIO(content[third_party_name])) as notices:
            notice_files = {name: notices.read(name) for name in notices.namelist()}
        self.assertEqual(
            notice_files["LICENSE"],
            (build.PROJECT / "LICENSE").read_bytes(),
        )
        for label, mutate in (
            ("missing", lambda files: files.pop("LICENSE")),
            ("changed", lambda files: files.__setitem__("LICENSE", files["LICENSE"] + b"changed")),
        ):
            with self.subTest(case=label):
                mutated = dict(notice_files)
                mutate(mutated)
                buffer = io.BytesIO()
                with zipfile.ZipFile(buffer, "w") as notices:
                    for name, data in mutated.items():
                        notices.writestr(name, data)
                rewritten = dict(content)
                rewritten[third_party_name] = buffer.getvalue()
                with zipfile.ZipFile(archive_path, "w") as archive:
                    for name, data in rewritten.items():
                        archive.writestr(name, data)
                with self.assertRaisesRegex(ValueError, "LICENSE"):
                    verify.verify_portable(archive_path)
        with zipfile.ZipFile(archive_path, "w") as archive:
            for name, data in content.items():
                archive.writestr(name, data)
        other_project = self.root / "other-project"
        other_project.mkdir()
        (other_project / "LICENSE").write_bytes(b"different project license")
        with mock.patch.object(verify, "PROJECT", other_project):
            with self.assertRaisesRegex(ValueError, "LICENSE"):
                verify.verify_portable(archive_path)

    def test_keeps_licence_and_cargo_license_file_paths(self):
        records = self.manifest["packages"][0]["files"]
        for name in ("LICENCE", "legal/TERMS.txt", "docs/custom rights.md", "license-apache-2.0",
                     "LICENSE-Apache-2.0_WITH_LLVM-exception", "LICENSE-MIT.md"):
            source = self.lic.parent / name
            source.parent.mkdir(exist_ok=True)
            source.write_bytes(b"sample license")
            records.append(dict(self.record, name=name, path=source.relative_to(self.inventory).as_posix()))
        self.manifest["summary"]["copied_license_files"] = len(records)
        self.save()
        self.build()
        with zipfile.ZipFile(self.output / verify.ARCHIVE) as container:
            with zipfile.ZipFile(io.BytesIO(container.read("UM2API/ThirdParty.zip"))) as notices:
                for record in records:
                    self.assertEqual(notices.read(record["path"]), b"sample license")

    def test_rejects_unsafe_matching_names_and_aliases(self):
        for name in ("desktop.json", "credentials.json", "logs/secret.key", "legal/../LICENSE",
                     "token", "legal/control-token.txt", "logs/log.txt", "LICENSE.exe",
                     "LICENSE.py", "legal/COPYING.zip", "NOTICE.svg", "NOTICE.md.exe",
                     "COPYRIGHT.ps1", "LICENSE-APACHE.dll", "legal/key.pfx",
                     "legal//LICENSE", "legal/../data", "legal/CON.txt", "legal/LICENSE.",
                     "a:/COPYING", r"legal\COPYING", "legal/LICENCE:stream", "legal/ /LICENSE"):
            self.record.update(name=name, path="licenses/demo/" + name)
            with self.subTest(name=name), self.assertRaises(ValueError):
                verify.inventory_files(self.manifest)
        self.record.update(name="legal/TERMS.txt", path="licenses/demo/other/TERMS.txt")
        with self.assertRaises(ValueError):
            verify.inventory_files(self.manifest)
        self.record.update(name="LICENSE", path="licenses/demo/LICENSE")
        self.manifest["packages"][0]["files"].append(
            dict(self.record, name="license", path="licenses/DEMO/license"))
        self.manifest["summary"]["copied_license_files"] = 2
        with self.assertRaises(ValueError):
            verify.inventory_files(self.manifest)

    def test_accepts_only_known_dotted_license_names_without_unsafe_suffixes(self):
        for name in ("LICENSE.chromium", "COPYING.LESSER", "LICENSE.MIT",
                     "legal/license.CHROMIUM", "LEGAL/Copying.Lesser", "docs/LICENSE.mit"):
            self.record.update(name=name, path="licenses/demo/" + name)
            with self.subTest(name=name):
                self.assertEqual(verify.license_path(self.record), self.record["path"])
        for name in ("LICENSE.chromium.ps1", "COPYING.LESSER.exe", "LICENSE.MIT.zip",
                     "LICENSE.chromium.svg", "COPYING.LESSER.json", "LICENSE.MIT.toml",
                     "LICENSE.unknown", "COPYING.LESSER.unknown", "LICENSE.credentials"):
            self.record.update(name=name, path="licenses/demo/" + name)
            with self.subTest(name=name), self.assertRaises(ValueError):
                verify.license_path(self.record)

    def test_rejects_another_preview_number_before_compiling(self):
        for number in (4, 6):
            with self.subTest(number=number), self.assertRaises(ValueError):
                build.build_preview(self.desktop, self.gateway, self.inventory, self.output, number,
                                    lambda *_: self.fail("不应调用编译器"))
            self.assertFalse(self.output.exists())

    def test_verifier_rejects_outdated_or_unexpanded_readme(self):
        self.build()
        source = self.output / verify.ARCHIVE
        with zipfile.ZipFile(source) as archive:
            files = {path: archive.read(path) for path in archive.namelist()}
        key = "UM2API/Readme.txt"
        original = files[key].decode("utf-8-sig")
        for old, new in (("预览 5", "预览 4"), ("1 项待核对", "@ISSUES@ 项待核对"),
                         ("1 项待核对", "0 项待核对"), ("没有 Windows 代码签名", "已签名")):
            self.assertIn(old, original)
            with zipfile.ZipFile(source, "w") as archive:
                for name, data in files.items():
                    archive.writestr(name, original.replace(old, new).encode("utf-8-sig")
                                     if name == key else data)
            with self.subTest(field=old), self.assertRaises(ValueError):
                verify.verify_portable(source)

    def test_rejects_wrong_builds_and_truncated_headers(self):
        for data in (b"", b"MZ", pe(3), pe(machine=0x14C), pe()[:192]):
            with self.subTest(length=len(data)):
                self.desktop.write_bytes(data)
                with self.assertRaises(ValueError):
                    self.build()
                self.assertFalse(self.output.exists())
        self.desktop.write_bytes(pe())
        self.gateway.write_bytes(pe(machine=0xAA64))
        with self.assertRaises(ValueError):
            self.build()

    def test_never_overwrites_an_existing_output_even_when_empty(self):
        self.output.mkdir()
        with self.assertRaises(FileExistsError):
            self.build()
        self.assertEqual(list(self.output.iterdir()), [])

    def test_no_partial_publication_after_compiler_error(self):
        def fail(payload, setup, number):
            setup.write_bytes(b"incomplete")
            raise RuntimeError("compiler")

        with self.assertRaisesRegex(RuntimeError, "compiler"):
            self.build(fail)
        self.assertFalse(self.output.exists())

    def test_rejects_changed_license_and_unsafe_manifest_paths(self):
        self.lic.write_bytes(b"damaged")
        with self.assertRaises(ValueError):
            self.build()
        for name in ("../account", "/etc/config", "C:/users/a", r"licenses\..\data",
                     "licenses/x/../secret", "licenses/demo/desktop.json", "licenses/a/FILE:ADS"):
            self.record["path"] = name
            self.save()
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.build()

    def test_rejects_empty_or_wrong_target_inventory(self):
        self.manifest["targets"].pop()
        self.save()
        with self.assertRaises(ValueError):
            self.build()

    def test_inventory_rejects_boolean_schema_and_summary_counts(self):
        cases = (
            ("schema", lambda manifest: manifest.__setitem__("schema_version", True)),
            (
                "copied-files",
                lambda manifest: manifest["summary"].__setitem__(
                    "copied_license_files", True
                ),
            ),
            (
                "third-party-packages",
                lambda manifest: manifest["summary"].__setitem__(
                    "third_party_packages", True
                ),
            ),
            (
                "issue-count",
                lambda manifest: manifest["summary"].__setitem__("issue_count", True),
            ),
        )
        for label, mutate in cases:
            with self.subTest(case=label):
                self.manifest = json.loads(json.dumps(self.manifest))
                mutate(self.manifest)
                self.save()
                with self.assertRaises(ValueError):
                    verify.inventory_files(self.manifest)
        self.manifest["packages"] = []
        self.save()
        with self.assertRaises(ValueError):
            self.build()

    def test_rejects_unlisted_files_in_nested_notice_archive(self):
        self.build()
        path = self.output / verify.ARCHIVE
        with zipfile.ZipFile(path) as archive:
            content = {name: archive.read(name) for name in archive.namelist()}
        name = "UM2API/ThirdParty.zip"
        notices = io.BytesIO(content[name])
        with zipfile.ZipFile(notices, "a") as archive:
            archive.writestr("local/desktop.json", b"unexpected")
        content[name] = notices.getvalue()
        with zipfile.ZipFile(path, "w") as archive:
            for member, data in content.items():
                archive.writestr(member, data)
        with self.assertRaisesRegex(ValueError, "清单"):
            verify.verify_portable(path)

    def test_incomplete_setup_header_cannot_be_published(self):
        for data in (b"MZtruncated", pe(machine=0x14C), pe(3)):
            with self.subTest(header=data[:12]), self.assertRaises(ValueError):
                self.build(lambda _, setup, __: setup.write_bytes(data))
            self.assertFalse(self.output.exists())

    def test_verification_rejects_modified_setup_and_extra_archive_entries(self):
        self.build()
        installer = self.output / verify.SETUP
        installer.write_bytes(installer.read_bytes() + b"changed")
        with self.assertRaises(ValueError):
            verify.verify_output(self.output)
        with zipfile.ZipFile(self.output / verify.ARCHIVE, "a") as archive:
            archive.writestr("UM2API/data/desktop.json", b"secret")
        with self.assertRaises(ValueError):
            verify.verify_portable(self.output / verify.ARCHIVE)

    def test_explicit_version_builds_and_verifies_readme_without_preview_four(self):
        self.make_strict_manifest()
        self.build_version()
        verify.verify_output(self.output, version="1.0.0-rc.1")
        with zipfile.ZipFile(self.output / verify.ARCHIVE) as archive:
            readme = archive.read("UM2API/Readme.txt").decode("utf-8-sig")
        self.assertIn("UM2API 1.0.0-rc.1　·　Windows x64", readme)
        self.assertNotIn("本地预览 4", readme)
        self.assertNotIn("1.0.0-preview.4", readme)
        self.assertIn("许可清单校验通过", readme)
        self.assertIn("没有 Windows 代码签名", readme)
        self.assertIn("请勿分发", readme)
        self.assertNotIn("尚未完成更新机制", readme)
        self.assertNotIn("候选构建尚未签名", readme)
        self.assertIn("设置 → 关于", readme)
        self.assertIn("Settings → About", readme)
        self.assertIn("Ed25519", readme)
        self.assertIn("SHA256SUMS.txt", readme)
        self.assertIn("https://github.com/dacintliaoyuan/UM2API/releases", readme)
        for stale in (
            readme.replace("Ed25519", ""),
            readme.replace("Settings → About", ""),
            readme.replace("设置 → 关于", ""),
            readme.replace("SHA256SUMS.txt", ""),
            readme.replace("github.com/dacintliaoyuan/UM2API", "example.invalid"),
            readme + "尚未完成更新机制，请勿分发。",
            readme + "候选构建尚未签名、未发布。",
        ):
            with self.assertRaises(ValueError):
                verify.verify_readme(stale.encode("utf-8-sig"), 0, "1.0.0-rc.1", complete=True)
        with self.assertRaises(ValueError):
            verify.verify_output(self.output)
        with self.assertRaises(ValueError):
            verify.verify_output(self.output, version="1.0.0-rc.2")

    def test_explicit_preview_and_stable_versions_drive_readme_and_verify(self):
        cases = (
            ("1.0.0-preview.5", "本地预览 1.0.0-preview.5"),
            ("1.0.0", "1.0.0"),
        )
        for index, (version, title) in enumerate(cases):
            with self.subTest(version=version):
                self.output = self.root / f"成品-{index}"
                self.make_strict_manifest()
                self.cargo_manifest.write_text(
                    f'[package]\nname = "um-desktop"\nversion = "{version}"\n',
                    encoding="utf-8",
                )
                self.build_version(version=version)
                verify.verify_output(self.output, version=version)
                with zipfile.ZipFile(self.output / verify.ARCHIVE) as archive:
                    readme = archive.read("UM2API/Readme.txt").decode("utf-8-sig")
                self.assertIn(f"UM2API {title}　·　Windows x64", readme)
                self.assertNotIn("本地预览 4", readme)
                if "-preview." in version:
                    self.assertIn("仅供本机试用", readme)
                    self.assertNotIn("Ed25519", readme)
                else:
                    self.assertIn("Ed25519", readme)
                    self.assertNotIn("尚未完成更新机制", readme)

    def test_explicit_version_must_match_desktop_cargo_manifest(self):
        self.make_strict_manifest()
        with self.assertRaisesRegex(ValueError, "Cargo"):
            self.build_version(
                compiler=lambda *_: self.fail("不应调用编译器"),
                version="1.0.0-rc.2",
            )
        self.assertFalse(self.output.exists())

    def test_release_version_requires_complete_strict_inventory_and_every_dependency(self):
        cases = []

        self.make_strict_manifest()
        self.manifest["complete"] = False
        cases.append(("complete-false", json.loads(json.dumps(self.manifest)), None))

        self.make_strict_manifest()
        self.manifest["issues"] = [{"code": "missing_license_file"}]
        cases.append(("issues-present", json.loads(json.dumps(self.manifest)), None))

        self.make_strict_manifest()
        self.manifest["mode"] = "inventory"
        cases.append(("inventory-mode", json.loads(json.dumps(self.manifest)), None))

        self.make_strict_manifest()
        self.manifest["packages"].append({
            "name": "empty",
            "version": "1.0",
            "files": [],
            "complete": True,
        })
        self.manifest["summary"]["third_party_packages"] = 2
        cases.append(("empty-dependency", json.loads(json.dumps(self.manifest)), None))

        for label, manifest, _ in cases:
            with self.subTest(case=label):
                self.manifest = manifest
                self.save()
                with self.assertRaises(ValueError):
                    self.build_version(compiler=lambda *_: self.fail("不应调用编译器"))
                self.assertFalse(self.output.exists())

    def test_release_refuses_anonymous_or_misattributed_licenses(self):
        self.make_strict_manifest()
        verify.require_complete_inventory(self.manifest)
        for field in ("name", "version", "source"):
            for value in (None, "", " ", "other"):
                with self.subTest(field=field, value=value):
                    candidate = json.loads(json.dumps(self.manifest))
                    candidate["packages"][0][field] = value
                    with self.assertRaises(ValueError):
                        verify.require_complete_inventory(candidate)

    def test_strict_inventory_requires_explicit_completion_and_gap_counts(self):
        cases = (
            (
                "package-complete",
                lambda manifest: manifest["packages"][0].pop("complete"),
            ),
            (
                "summary-complete",
                lambda manifest: manifest["summary"].pop("complete"),
            ),
            (
                "without-files-count",
                lambda manifest: manifest["summary"].pop(
                    "packages_without_license_files"
                ),
            ),
            (
                "license-issue-count",
                lambda manifest: manifest["summary"].pop(
                    "packages_with_license_file_issues"
                ),
            ),
        )
        for label, mutate in cases:
            with self.subTest(case=label):
                self.make_strict_manifest()
                mutate(self.manifest)
                with self.assertRaises(ValueError):
                    verify.require_complete_inventory(self.manifest)

    def test_explicit_version_rejects_incomplete_manifest_during_verification(self):
        self.build()
        archive_path = self.output / verify.ARCHIVE
        with zipfile.ZipFile(archive_path) as archive:
            files = {name: archive.read(name) for name in archive.namelist()}
        readme_name = "UM2API/Readme.txt"
        readme = files[readme_name].decode("utf-8-sig").replace(
            "UM2API 本地预览 4　·　Windows x64",
            "UM2API 1.0.0-preview.4　·　Windows x64",
        )
        readme = readme.replace(
            "清单保留了 1 项待核对记录",
            "许可清单校验通过，共 1 项原文记录",
        )
        files[readme_name] = readme.encode("utf-8-sig")
        with zipfile.ZipFile(archive_path, "w") as archive:
            for name, data in files.items():
                archive.writestr(name, data)
        (self.output / verify.CHECKSUMS).write_bytes(
            verify.checksum_text(self.output).encode("ascii")
        )
        with self.assertRaisesRegex(ValueError, "许可"):
            verify.verify_output(self.output, version="1.0.0-preview.4")

    def test_explicit_version_refuses_output_nested_in_inventory_before_compiling(self):
        self.make_strict_manifest()
        self.output = self.inventory / "成品"
        with self.assertRaisesRegex(ValueError, "嵌套|重叠|输出"):
            self.build_version(compiler=lambda *_: self.fail("不应调用编译器"))
        self.assertFalse(self.output.exists())

    def test_setup_compiler_arguments_use_validated_macros_without_shell_or_injection(self):
        self.make_strict_manifest()
        payload = self.root / "payload"
        ready = self.root / "ready"
        payload.mkdir()
        ready.mkdir()
        compiler = self.root / "fake-iscc.exe"
        compiler.write_bytes(b"synthetic compiler placeholder")
        parsed = versions.parse_release_version("1.2.3-rc.7")
        with mock.patch.object(build.subprocess, "run") as run:
            build.compile_release_setup(compiler, payload, ready, parsed)
        args = run.call_args.args[0]
        self.assertEqual(args[0], str(compiler.resolve(strict=True)))
        self.assertIn("/DReleaseVersion=1.2.3-rc.7", args)
        self.assertIn("/DVersionInfoVersion=1.2.3.7", args)
        self.assertNotIn("/DPreviewBuild=7", args)
        self.assertFalse(run.call_args.kwargs.get("shell", False))
        self.assertEqual(run.call_args.kwargs["cwd"], payload.parent)
        script = (payload.parent / "UM2API.iss").read_text(encoding="utf-8")
        self.assertIn("AppVersion={#ReleaseVersion}", script)
        self.assertIn("VersionInfoVersion={#VersionInfoVersion}", script)
        self.assertIn("VersionInfoDescription=UM2API 本地预览安装程序", script)
        self.assertNotIn("1.0.0-preview.4", script)

    def test_explicit_preview_installer_sets_preview_description_macro(self):
        payload = self.root / "preview-payload"
        ready = self.root / "preview-ready"
        payload.mkdir()
        ready.mkdir()
        compiler = self.root / "fake-iscc-preview.exe"
        compiler.write_bytes(b"synthetic compiler placeholder")
        parsed = versions.parse_release_version("1.0.0-preview.5")
        with mock.patch.object(build.subprocess, "run") as run:
            build.compile_release_setup(compiler, payload, ready, parsed)
        args = run.call_args.args[0]
        self.assertIn("/DPreviewBuild=5", args)
        self.assertIn("/DReleaseVersion=1.0.0-preview.5", args)
        self.assertIn("/DVersionInfoVersion=1.0.0.5", args)

    def test_legacy_compiler_arguments_preserve_preview_four(self):
        payload = self.root / "payload"
        ready = self.root / "ready"
        payload.mkdir()
        ready.mkdir()
        compiler = self.root / "fake-iscc.exe"
        compiler.write_bytes(b"synthetic compiler placeholder")
        with mock.patch.object(build.subprocess, "run") as run:
            build.compile_setup(compiler, payload, ready, 4)
        args = run.call_args.args[0]
        self.assertIn("/DPreviewBuild=4", args)
        self.assertIn("/DReleaseVersion=1.0.0-preview.4", args)
        self.assertIn("/DVersionInfoVersion=1.0.0.4", args)

    def test_cli_explicit_version_builds_while_unknown_build_stays_rejected(self):
        self.make_strict_manifest()
        compiler = self.root / "fake-iscc.exe"
        compiler.write_bytes(b"synthetic compiler placeholder")

        def fake_run(args, **_kwargs):
            output_dir = Path(next(arg[2:] for arg in args if arg.startswith("/O")))
            (output_dir / verify.SETUP).write_bytes(pe())

        argv = [
            "build_release.py",
            "--desktop", str(self.desktop),
            "--gateway", str(self.gateway),
            "--inventory", str(self.inventory),
            "--compiler", str(compiler),
            "--output", str(self.output),
            "--version", "1.0.0-rc.1",
            "--cargo-manifest", str(self.cargo_manifest),
        ]
        stdout = io.StringIO()
        with mock.patch.object(sys, "argv", argv), mock.patch.object(
            build.subprocess, "run", side_effect=fake_run
        ), redirect_stdout(stdout):
            build.main()
        self.assertIn("Windows x64 1.0.0-rc.1", stdout.getvalue())
        verify.verify_output(self.output, version="1.0.0-rc.1")

        rejected_output = self.root / "build-six"
        argv = [
            "build_release.py",
            "--desktop", str(self.desktop),
            "--gateway", str(self.gateway),
            "--inventory", str(self.inventory),
            "--compiler", str(compiler),
            "--output", str(rejected_output),
            "--build", "6",
        ]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(
            build.subprocess, "run"
        ) as run, self.assertRaisesRegex(ValueError, "仅支持预览 5"):
            build.main()
        run.assert_not_called()
        self.assertFalse(rejected_output.exists())

    def test_update_manifest_matches_explicit_version_and_package_digests(self):
        self.make_strict_manifest()
        self.build_version()
        manifest_path = self.write_update_manifest(self.update_manifest_payload())

        verified = verify.verify_output(
            self.output,
            version="1.0.0-rc.1",
            update_manifest=manifest_path,
        )
        self.assertEqual(verified.text, "1.0.0-rc.1")
        self.assertEqual(
            verify.verify_update_manifest(
                manifest_path,
                self.output,
                "1.0.0-rc.1",
            ).text,
            "1.0.0-rc.1",
        )

        stdout = io.StringIO()
        argv = [
            "verify_release.py",
            str(self.output),
            "--version",
            "1.0.0-rc.1",
            "--update-manifest",
            str(manifest_path),
        ]
        with mock.patch.object(sys, "argv", argv), redirect_stdout(stdout):
            verify.main()
        self.assertIn("UM2API-Setup-x64.exe", stdout.getvalue())

    def test_legacy_preview_five_update_manifest_uses_preview_five_version(self):
        def fake_compiler(payload, setup, number):
            self.assertEqual(number, 5)
            setup.write_bytes(pe())

        build.build_preview(
            self.desktop,
            self.gateway,
            self.inventory,
            self.output,
            5,
            fake_compiler,
        )
        manifest_path = self.write_update_manifest(
            self.update_manifest_payload("1.0.0-preview.5")
        )
        verified = verify.verify_output(
            self.output,
            update_manifest=manifest_path,
        )
        self.assertEqual(verified.text, "1.0.0-preview.5")

        wrong_path = self.write_update_manifest(
            self.update_manifest_payload("1.0.0-preview.4"),
            directory=self.root / "wrong-update",
        )
        with self.assertRaisesRegex(ValueError, "版本"):
            verify.verify_output(self.output, update_manifest=wrong_path)

    def test_update_manifest_rejects_package_version_and_schema_mismatches(self):
        self.make_strict_manifest()
        self.build_version()
        original = self.update_manifest_payload()
        cases = []

        payload = json.loads(json.dumps(original))
        payload["version"] = "1.0.0-rc.2"
        cases.append(("wrong-version", payload, None))

        payload = json.loads(json.dumps(original))
        payload["installer"]["size"] += 1
        cases.append(("installer-size", payload, None))

        payload = json.loads(json.dumps(original))
        payload["portable"]["sha256"] = "0" * 64
        cases.append(("portable-sha256", payload, None))

        payload = json.loads(json.dumps(original))
        payload["installer"]["name"], payload["portable"]["name"] = (
            payload["portable"]["name"],
            payload["installer"]["name"],
        )
        cases.append(("swapped-names", payload, None))

        payload = json.loads(json.dumps(original))
        payload["schema"] = True
        cases.append(("bool-schema", payload, None))

        payload = json.loads(json.dumps(original))
        payload["installer"]["size"] = True
        cases.append(("bool-size", payload, None))

        payload = json.loads(json.dumps(original))
        payload["notes"] = ""
        cases.append(("empty-notes", payload, None))

        payload = json.loads(json.dumps(original))
        payload["notes"] = "第一行\r\n第二行"
        cases.append(("carriage-return-notes", payload, None))

        payload = json.loads(json.dumps(original))
        payload["extra"] = "unexpected"
        cases.append(("extra-field", payload, None))

        payload = json.loads(json.dumps(original))
        payload["installer"].pop("size")
        cases.append(("missing-field", payload, None))

        raw = json.dumps(original, ensure_ascii=False, separators=(",", ":")).replace(
            '"schema":1',
            '"schema":1,"schema":1',
            1,
        ).encode("utf-8")
        cases.append(("duplicate-field", None, raw))
        cases.append((
            "utf8-bom",
            None,
            b"\xef\xbb\xbf" + json.dumps(
                original,
                ensure_ascii=False,
                separators=(",", ":"),
            ).encode("utf-8"),
        ))

        for index, (label, payload, raw) in enumerate(cases):
            with self.subTest(case=label):
                manifest_path = self.write_update_manifest(
                    payload,
                    raw=raw,
                    directory=self.root / f"invalid-update-{index}",
                )
                with self.assertRaises(ValueError):
                    verify.verify_output(
                        self.output,
                        version="1.0.0-rc.1",
                        update_manifest=manifest_path,
                    )

        wrong_name = self.write_update_manifest(
            original,
            name="update.json",
            directory=self.root / "wrong-name",
        )
        with self.assertRaises(ValueError):
            verify.verify_output(
                self.output,
                version="1.0.0-rc.1",
                update_manifest=wrong_name,
            )

    def test_update_manifest_rejects_modified_package_after_manifest_creation(self):
        self.make_strict_manifest()
        self.build_version()
        manifest_path = self.write_update_manifest(self.update_manifest_payload())
        installer = self.output / "UM2API-Setup-x64.exe"
        installer.write_bytes(installer.read_bytes() + b"changed")
        with self.assertRaisesRegex(ValueError, "大小|SHA-256|摘要"):
            verify.verify_update_manifest(
                manifest_path,
                self.output,
                "1.0.0-rc.1",
            )


if __name__ == "__main__":
    unittest.main()
