"""本地预览包的边界测试。仅生成临时文件，不运行安装程序。"""

import hashlib
import io
import json
from pathlib import Path
import struct
import tempfile
import unittest
import zipfile

import build_release as build
import verify_release as verify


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
        temp = tempfile.TemporaryDirectory(prefix="发布 专用 ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.desktop = self.root / "um-desktop.exe"
        self.gateway = self.root / "um-gateway-candidate.exe"
        self.desktop.write_bytes(pe())
        self.gateway.write_bytes(pe(3))
        self.output = self.root / "成品"
        self.inventory = self.root / "材料"
        self.lic = self.inventory / "licenses" / "demo-1.0-1234" / "LICENSE"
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
            "packages": [{"name": "demo", "version": "1.0", "files": [self.record]}],
            "summary": {"copied_license_files": 1, "third_party_packages": 1, "issue_count": 1},
            "targets": [
                {"package": package, "target": "x86_64-pc-windows-msvc"}
                for package in ("um-desktop", "um-gateway")
            ],
        }
        self.save()

    def save(self):
        (self.inventory / "manifest.json").write_text(json.dumps(self.manifest), encoding="utf-8")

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


if __name__ == "__main__":
    unittest.main()
