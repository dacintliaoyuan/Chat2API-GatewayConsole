from __future__ import annotations

import contextlib
import hashlib
import io
import json
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent
WORKTREE_ROOT = TOOLS_DIR.parent
TMP_ROOT = WORKTREE_ROOT / "tmp"
sys.path.insert(0, str(TOOLS_DIR))

import collect_rust_notices as tool


CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


FAKE_CARGO = r"""
import json
import sys
from pathlib import Path

scenario = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
subcommand = sys.argv[2]
args = sys.argv[3:]


def value(flag):
    return args[args.index(flag) + 1]


if subcommand == "tree":
    key = f"{value('-p')}|{value('--target')}"
elif subcommand == "metadata":
    key = f"{value('--manifest-path')}|{value('--filter-platform')}"
else:
    key = ""

with Path(scenario["log"]).open("a", encoding="utf-8") as log:
    log.write(json.dumps({"subcommand": subcommand, "args": args}, ensure_ascii=False) + "\n")

response = scenario.get(subcommand, {}).get(key)
if response is None:
    sys.stderr.write("unexpected fake cargo invocation\n")
    raise SystemExit(64)

sys.stdout.write(response.get("stdout", ""))
sys.stderr.write(response.get("stderr", ""))
raise SystemExit(int(response.get("returncode", 0)))
"""


def tree_line(
    name: str,
    version: str,
    *,
    proc_macro: bool = False,
    local_path: Path | None = None,
    source_hint: str | None = None,
    license_text: str = "",
    repository: str = "",
) -> str:
    extra = ""
    if proc_macro:
        extra = " (proc-macro)"
    elif local_path is not None:
        extra = f" ({local_path})"
    elif source_hint is not None:
        extra = f" ({source_hint})"
    return f"{name} v{version}{extra}|{license_text}|{repository}"


class Fixture:
    def __init__(self, root: Path):
        self.root = root
        self.cache = root / "cache"
        self.tmp = root / "tmp"
        self.cache.mkdir(parents=True)
        self.tmp.mkdir(parents=True)
        self.log = root / "cargo-log.jsonl"
        self.scenario_path = root / "scenario.json"
        self.scenario: dict[str, dict] = {"log": str(self.log), "tree": {}, "metadata": {}}
        self.packages: list[dict] = []
        script = root / "fake_cargo.py"
        script.write_text(textwrap.dedent(FAKE_CARGO), encoding="utf-8")
        self.cargo_prefix = (sys.executable, str(script), str(self.scenario_path))

    def add_package(
        self,
        name: str,
        version: str,
        *,
        source: str | None = CRATES_IO,
        checksum: str | None = None,
        license_expr: str | None = "MIT",
        repository: str | None = None,
        license_file: str | None = None,
        files: dict[str, str | bytes] | None = None,
        proc_macro: bool = False,
        create_dir: bool = True,
        create_manifest: bool = True,
    ) -> tuple[dict, Path]:
        root = self.cache / f"{name}-{version}-{len(self.packages)}"
        if create_dir:
            root.mkdir(parents=True)
        if create_manifest and create_dir:
            (root / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "{version}"\n',
                encoding="utf-8",
            )
        for relative, content in (files or {}).items():
            path = root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, bytes):
                path.write_bytes(content)
            else:
                path.write_text(content, encoding="utf-8", newline="\n")
        if repository is None and source is not None:
            repository = f"https://example.invalid/{name}"
        package = {
            "name": name,
            "version": version,
            "source": source,
            "license": license_expr,
            "license_file": license_file,
            "repository": repository,
            "manifest_path": str(root / "Cargo.toml"),
            "targets": [
                {
                    "kind": ["proc-macro" if proc_macro else "lib"],
                    "crate_types": ["proc-macro" if proc_macro else "lib"],
                    "name": name.replace("-", "_"),
                    "src_path": str(root / "src" / "lib.rs"),
                }
            ],
        }
        if checksum is not None:
            package["checksum"] = checksum
        self.packages.append(package)
        return package, root

    def set_tree(
        self,
        package: str,
        target: str,
        lines: list[str],
        *,
        returncode: int = 0,
        stderr: str = "",
    ) -> None:
        key = f"{package}|{target}"
        self.scenario["tree"][key] = {
            "returncode": returncode,
            "stdout": "\n".join(lines) + ("\n" if lines else ""),
            "stderr": stderr,
        }

    def set_metadata(
        self,
        manifest: str,
        target: str,
        packages: list[dict],
        *,
        returncode: int = 0,
        stdout: str | None = None,
        stderr: str = "",
    ) -> None:
        key = f"{manifest}|{target}"
        if stdout is None:
            stdout = json.dumps(
                {
                    "packages": packages,
                    "workspace_members": [],
                    "workspace_root": str(self.root),
                    "target_directory": str(self.root / "target"),
                    "version": 1,
                    "resolve": {"nodes": [], "root": None},
                },
                ensure_ascii=False,
            )
        self.scenario["metadata"][key] = {
            "returncode": returncode,
            "stdout": stdout,
            "stderr": stderr,
        }

    def write(self) -> None:
        self.scenario_path.write_text(
            json.dumps(self.scenario, ensure_ascii=False),
            encoding="utf-8",
        )

    def invocations(self) -> list[dict]:
        if not self.log.exists():
            return []
        return [
            json.loads(line)
            for line in self.log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def run_cli(
        self,
        output: str,
        *,
        inventory: bool = False,
        targets: list | None = None,
        extra_args: list[str] | None = None,
        repo_root: Path | None = None,
    ) -> tuple[int, str, str]:
        self.write()
        args = ["--output", output]
        if inventory:
            args.append("--inventory")
        if extra_args:
            args.extend(extra_args)
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = tool.main(
                args,
                repo_root=repo_root if repo_root is not None else self.root,
                cargo_prefix=self.cargo_prefix,
                targets=targets,
            )
        return code, stdout.getvalue(), stderr.getvalue()


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def git_blob_text(data: bytes) -> str:
    header = f"blob {len(data)}\0".encode("ascii")
    return hashlib.sha1(header + data).hexdigest()


def supplement_entry(
    name: str,
    version: str,
    *,
    checksum: str,
    repository: str,
    commit: str,
    license_expr: str,
    purposes: list[str],
    documents: list[tuple[str, bytes]],
) -> dict:
    records = []
    for document_name, data in documents:
        records.append(
            {
                "name": document_name,
                "path": f"licenses/{commit}/{document_name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "length": len(data),
                "git_blob": git_blob_text(data),
                "_data": data,
            }
        )
    return {
        "name": name,
        "version": version,
        "source": CRATES_IO,
        "checksum": checksum,
        "license": license_expr,
        "repository": repository,
        "commit": commit,
        "purposes": purposes,
        "documents": records,
    }


def write_supplement(root: Path, entries: list[dict]) -> Path:
    supplement = root / "tools" / "rust_notices"
    manifest_entries = []
    for entry in entries:
        documents = []
        for document in entry["documents"]:
            target = supplement / document["path"]
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(document["_data"])
            documents.append({key: value for key, value in document.items() if key != "_data"})
        manifest_entries.append({**entry, "documents": documents})
    supplement.mkdir(parents=True, exist_ok=True)
    (supplement / "manifest.json").write_text(
        json.dumps(
            {"schema_version": 1, "entries": manifest_entries},
            ensure_ascii=False,
            indent=2,
            sort_keys=True,
        )
        + "\n",
        encoding="utf-8",
        newline="\n",
    )
    return supplement


def rewrite_supplement_manifest(root: Path, data: str | dict) -> None:
    manifest_path = root / "tools" / "rust_notices" / "manifest.json"
    if isinstance(data, str):
        manifest_path.write_text(data, encoding="utf-8", newline="\n")
    else:
        manifest_path.write_text(
            json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
            newline="\n",
        )


def make_directory_link(link: Path, target: Path) -> None:
    if sys.platform == "win32":
        import _winapi

        _winapi.CreateJunction(str(target), str(link))
    else:
        link.symlink_to(target, target_is_directory=True)


class CollectRustNoticesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        TMP_ROOT.mkdir(parents=True, exist_ok=True)

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="rust-notices-", dir=TMP_ROOT)
        self.fixture = Fixture(Path(self._tmp.name))

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_collects_normal_closure_and_respects_license_file(self) -> None:
        fixture = self.fixture
        desktop_manifest = "desktop/Cargo.toml"
        rust_manifest = "rust/Cargo.toml"
        win = "x86_64-pc-windows-msvc"

        desktop_root = fixture.root / "desktop"
        rust_root = fixture.root / "rust"
        desktop_root.mkdir()
        rust_root.mkdir()
        (desktop_root / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        (rust_root / "Cargo.toml").write_text("[package]\n", encoding="utf-8")

        local_app, _ = fixture.add_package(
            "um-desktop",
            "0.1.0",
            source=None,
            files={},
        )
        local_app["manifest_path"] = str(desktop_root / "Cargo.toml")
        local_gw, _ = fixture.add_package(
            "um-gateway",
            "0.1.0",
            source=None,
            files={},
        )
        local_gw["manifest_path"] = str(rust_root / "Cargo.toml")

        shared, _ = fixture.add_package(
            "shared",
            "1.0.0",
            files={
                "LICENSE-MIT": "MIT text\n",
                "LICENSE-APACHE": "Apache text\n",
                "README.md": "not a license\n",
            },
        )
        custom, _ = fixture.add_package(
            "custom",
            "2.0.0",
            license_expr="Apache-2.0",
            license_file="legal/TERMS.txt",
            files={
                "LICENSE": "root license must not be used\n",
                "legal/TERMS.txt": "custom license terms\n",
            },
        )
        derive, _ = fixture.add_package(
            "derive",
            "3.0.0",
            proc_macro=True,
            files={"LICENSE": "derive license\n"},
        )
        unused, _ = fixture.add_package(
            "unused",
            "9.9.9",
            files={"LICENSE": "unused license\n"},
        )
        dev_only, _ = fixture.add_package(
            "dev-only",
            "9.9.8",
            files={"LICENSE": "dev only license\n"},
        )
        build_only, _ = fixture.add_package(
            "build-only",
            "9.9.7",
            files={"LICENSE": "build only license\n"},
        )

        fixture.set_tree(
            "um-desktop",
            win,
            [
                tree_line("um-desktop", "0.1.0", local_path=desktop_root),
                tree_line("shared", "1.0.0", license_text="MIT OR Apache-2.0"),
                tree_line("shared", "1.0.0", license_text="MIT OR Apache-2.0"),
                tree_line("custom", "2.0.0", license_text="Apache-2.0"),
                tree_line("derive", "3.0.0", proc_macro=True, license_text="MIT"),
            ],
        )
        fixture.set_tree(
            "um-gateway",
            win,
            [
                tree_line("um-gateway", "0.1.0", local_path=rust_root),
                tree_line("shared", "1.0.0", license_text="MIT OR Apache-2.0"),
            ],
        )
        fixture.set_metadata(
            desktop_manifest,
            win,
            [local_app, shared, custom, derive, unused, dev_only, build_only],
        )
        fixture.set_metadata(rust_manifest, win, [local_gw, shared])

        targets = [
            tool.Target("um-desktop", desktop_manifest, win),
            tool.Target("um-gateway", rust_manifest, win),
        ]
        fixture.write()
        result = tool.collect_notices(
            fixture.root,
            "tmp/out",
            targets=targets,
            cargo_prefix=fixture.cargo_prefix,
        )

        self.assertEqual(result.exit_code, 0, result.issues)
        self.assertTrue(result.manifest is not None)
        self.assertTrue(result.manifest["complete"])
        self.assertEqual(result.manifest["issues"], [])
        self.assertEqual(result.output_dir, fixture.tmp / "out")

        manifest_text = (fixture.tmp / "out" / "manifest.json").read_text(encoding="utf-8")
        self.assertNotIn(str(fixture.root), manifest_text)
        self.assertNotIn("manifest_path", manifest_text)

        summary = result.manifest["summary"]
        self.assertEqual(summary["targets"], 2)
        self.assertEqual(summary["third_party_packages"], 3)
        self.assertEqual(summary["local_packages"], 2)
        self.assertEqual(summary["proc_macro_packages"], 1)
        self.assertEqual(summary["packages_without_license_files"], 0)

        packages = {pkg["name"]: pkg for pkg in result.manifest["packages"]}
        self.assertEqual(sorted(packages), ["custom", "derive", "shared"])
        self.assertEqual(packages["shared"]["repository"], "https://example.invalid/shared")
        self.assertEqual(packages["shared"]["license"], "MIT")
        self.assertEqual(packages["custom"]["repository"], "https://example.invalid/custom")
        self.assertEqual(packages["custom"]["license"], "Apache-2.0")
        self.assertEqual(
            packages["shared"]["targets"],
            [f"um-desktop:{win}", f"um-gateway:{win}"],
        )
        self.assertEqual(packages["custom"]["targets"], [f"um-desktop:{win}"])
        self.assertTrue(packages["derive"]["proc_macro"])

        shared_files = {item["name"]: item for item in packages["shared"]["files"]}
        self.assertEqual(sorted(shared_files), ["LICENSE-APACHE", "LICENSE-MIT"])
        for name, content in (
            ("LICENSE-APACHE", "Apache text\n"),
            ("LICENSE-MIT", "MIT text\n"),
        ):
            self.assertEqual(shared_files[name]["sha256"], sha256_text(content))
            copied = fixture.tmp / "out" / shared_files[name]["path"]
            self.assertEqual(copied.read_text(encoding="utf-8"), content)

        custom_files = packages["custom"]["files"]
        self.assertEqual([item["name"] for item in custom_files], ["legal/TERMS.txt"])
        copied = fixture.tmp / "out" / custom_files[0]["path"]
        self.assertEqual(copied.read_text(encoding="utf-8"), "custom license terms\n")

        invocations = fixture.invocations()
        self.assertEqual(len([item for item in invocations if item["subcommand"] == "tree"]), 2)
        self.assertEqual(len([item for item in invocations if item["subcommand"] == "metadata"]), 2)
        for invocation in invocations:
            self.assertIn("--locked", invocation["args"])
            self.assertIn("--offline", invocation["args"])
            if invocation["subcommand"] == "tree":
                self.assertIn("-e", invocation["args"])
                self.assertEqual(
                    invocation["args"][invocation["args"].index("-e") + 1],
                    "normal",
                )
                self.assertIn("--target", invocation["args"])
                self.assertIn("--prefix", invocation["args"])
                self.assertIn("{p}|{l}|{r}", invocation["args"])
            else:
                self.assertIn("--filter-platform", invocation["args"])
                self.assertEqual(
                    invocation["args"][invocation["args"].index("--format-version") + 1],
                    "1",
                )

        second = tool.collect_notices(
            fixture.root,
            "tmp/out-second",
            targets=targets,
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertEqual(second.exit_code, 0)
        self.assertEqual(
            (fixture.tmp / "out" / "manifest.json").read_bytes(),
            (fixture.tmp / "out-second" / "manifest.json").read_bytes(),
        )

    def test_default_targets_match_five_product_combinations(self) -> None:
        self.assertEqual(
            [(target.package, target.manifest, target.target) for target in tool.DEFAULT_TARGETS],
            [
                ("um-desktop", "desktop/Cargo.toml", "x86_64-pc-windows-msvc"),
                ("um-gateway", "rust/Cargo.toml", "x86_64-pc-windows-msvc"),
                ("um-console", "rust/Cargo.toml", "x86_64-pc-windows-msvc"),
                ("um-gateway", "rust/Cargo.toml", "x86_64-unknown-linux-gnu"),
                ("um-console", "rust/Cargo.toml", "x86_64-unknown-linux-gnu"),
            ],
        )

    def test_supplement_fills_only_missing_license_and_repository(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")

        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        filled_license_checksum = sha256_text("filled-license-1.0.0")
        filled_license, _ = fixture.add_package(
            "filled-license",
            "1.0.0",
            checksum=filled_license_checksum,
            license_expr="MIT OR Apache-2.0",
            repository="https://example.invalid/filled-license",
            files={},
        )
        filled_repo_checksum = sha256_text("filled-repo-1.0.0")
        filled_repo, _ = fixture.add_package(
            "filled-repo",
            "1.0.0",
            checksum=filled_repo_checksum,
            files={"LICENSE": "local repo license\n"},
        )
        filled_repo["repository"] = None
        combined_checksum = sha256_text("combined-1.0.0")
        combined, _ = fixture.add_package(
            "combined",
            "1.0.0",
            checksum=combined_checksum,
            license_expr="MIT OR Apache-2.0 OR Zlib",
            repository="https://example.invalid/combined",
            files={},
        )
        combined["repository"] = None
        already_checksum = sha256_text("already-1.0.0")
        already, _ = fixture.add_package(
            "already",
            "1.0.0",
            checksum=already_checksum,
            repository="https://example.invalid/already",
            files={"LICENSE": "existing license must win\n"},
        )

        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("filled-license", "1.0.0"),
                tree_line("filled-repo", "1.0.0"),
                tree_line("combined", "1.0.0"),
                tree_line("already", "1.0.0"),
            ],
        )
        fixture.set_metadata(
            target.manifest,
            target.target,
            [local, filled_license, filled_repo, combined, already],
        )
        write_supplement(
            fixture.root,
            [
                supplement_entry(
                    "filled-license",
                    "1.0.0",
                    checksum=filled_license_checksum,
                    repository="https://example.invalid/filled-license",
                    commit="1" * 40,
                    license_expr="MIT OR Apache-2.0",
                    purposes=["license_text"],
                    documents=[
                        ("LICENSE-APACHE", b"synthetic Apache text\n"),
                        ("LICENSE-MIT", b"synthetic MIT text\n"),
                    ],
                ),
                supplement_entry(
                    "filled-repo",
                    "1.0.0",
                    checksum=filled_repo_checksum,
                    repository="https://example.invalid/filled-repo",
                    commit="2" * 40,
                    license_expr="MIT",
                    purposes=["repository_evidence"],
                    documents=[],
                ),
                supplement_entry(
                    "combined",
                    "1.0.0",
                    checksum=combined_checksum,
                    repository="https://example.invalid/combined",
                    commit="3" * 40,
                    license_expr="MIT OR Apache-2.0 OR Zlib",
                    purposes=["license_text", "repository_evidence"],
                    documents=[
                        ("LICENSE-ZLIB", b"synthetic Zlib text\n"),
                        ("LICENSE.md", b"synthetic combined declaration\n"),
                    ],
                ),
                supplement_entry(
                    "already",
                    "1.0.0",
                    checksum=already_checksum,
                    repository="https://example.invalid/already",
                    commit="4" * 40,
                    license_expr="MIT",
                    purposes=["license_text", "repository_evidence"],
                    documents=[("LICENSE", b"replacement must not win\n")],
                ),
            ],
        )
        fixture.write()

        result = tool.collect_notices(
            fixture.root,
            "tmp/out",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )

        self.assertEqual(result.exit_code, 0, result.issues)
        self.assertTrue(result.manifest is not None)
        self.assertTrue(result.manifest["complete"])
        self.assertEqual(result.manifest["issues"], [])
        packages = {item["name"]: item for item in result.manifest["packages"]}
        self.assertEqual(
            packages["filled-license"]["repository"],
            "https://example.invalid/filled-license",
        )
        self.assertEqual(
            packages["filled-repo"]["repository"],
            "https://example.invalid/filled-repo",
        )
        self.assertEqual(
            packages["combined"]["repository"],
            "https://example.invalid/combined",
        )
        self.assertEqual(packages["already"]["repository"], "https://example.invalid/already")
        self.assertEqual(
            [item["name"] for item in packages["filled-license"]["files"]],
            ["LICENSE-APACHE", "LICENSE-MIT"],
        )
        self.assertEqual(
            [item["name"] for item in packages["filled-repo"]["files"]],
            ["LICENSE"],
        )
        self.assertEqual(
            [item["name"] for item in packages["combined"]["files"]],
            ["LICENSE-ZLIB", "LICENSE.md"],
        )
        self.assertEqual([item["name"] for item in packages["already"]["files"]], ["LICENSE"])
        already_file = packages["already"]["files"][0]
        self.assertEqual(
            (fixture.tmp / "out" / already_file["path"]).read_bytes(),
            b"existing license must win\n",
        )
        self.assertEqual(
            packages["filled-license"]["supplement"],
            {
                "repository": "https://example.invalid/filled-license",
                "commit": "1" * 40,
                "purposes": ["license_text"],
            },
        )
        self.assertEqual(
            packages["filled-repo"]["supplement"]["purposes"],
            ["repository_evidence"],
        )
        self.assertEqual(
            packages["combined"]["supplement"]["purposes"],
            ["license_text", "repository_evidence"],
        )
        self.assertNotIn("supplement", packages["already"])
        summary = result.manifest["summary"]
        self.assertEqual(summary["packages_without_license_files"], 0)
        self.assertEqual(summary["packages_missing_repository"], 0)
        self.assertEqual(summary["supplement_packages"], 3)
        self.assertEqual(summary["supplement_license_files"], 4)
        self.assertEqual(summary["supplement_repositories"], 2)
        manifest_text = (fixture.tmp / "out" / "manifest.json").read_text(encoding="utf-8")
        self.assertNotIn(str(fixture.root), manifest_text)
        copied = fixture.tmp / "out" / packages["combined"]["files"][0]["path"]
        self.assertEqual(copied.read_bytes(), b"synthetic Zlib text\n")

    def test_supplement_requires_exact_identity_and_preserves_declarations(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")

        license_mismatch_checksum = sha256_text("license-mismatch-1.0.0")
        license_mismatch, _ = fixture.add_package(
            "license-mismatch",
            "1.0.0",
            checksum=license_mismatch_checksum,
            license_expr="Apache-2.0",
            repository="https://example.invalid/license-mismatch",
            files={},
        )
        repo_mismatch_checksum = sha256_text("repo-mismatch-1.0.0")
        repo_mismatch, _ = fixture.add_package(
            "repo-mismatch",
            "1.0.0",
            checksum=repo_mismatch_checksum,
            repository="https://example.invalid/original-repo",
            files={"LICENSE": "original local license\n"},
        )
        declared_file_checksum = sha256_text("declared-file-1.0.0")
        declared_file, _ = fixture.add_package(
            "declared-file",
            "1.0.0",
            checksum=declared_file_checksum,
            license_file="MISSING.txt",
            repository="https://example.invalid/declared-file",
            files={"LICENSE": "root file must not be used\n"},
        )
        unsafe_repo_checksum = sha256_text("unsafe-repo-1.0.0")
        unsafe_repo, _ = fixture.add_package(
            "unsafe-repo",
            "1.0.0",
            checksum=unsafe_repo_checksum,
            repository="file:///synthetic/unsafe-repo",
            files={"LICENSE": "local license for unsafe repo\n"},
        )
        checksum_mismatch, _ = fixture.add_package(
            "checksum-mismatch",
            "1.0.0",
            checksum="a" * 64,
            repository="https://example.invalid/checksum-mismatch",
            files={},
        )
        git_source = "git+https://example.invalid/git-source?rev=" + "a" * 40 + "#" + "b" * 40
        source_mismatch_checksum = sha256_text("source-mismatch-1.0.0")
        source_mismatch, _ = fixture.add_package(
            "source-mismatch",
            "1.0.0",
            source=git_source,
            checksum=source_mismatch_checksum,
            repository="https://example.invalid/source-mismatch",
            files={},
        )
        version_mismatch, _ = fixture.add_package(
            "version-mismatch",
            "1.0.0",
            checksum=sha256_text("version-mismatch-1.0.0"),
            repository="https://example.invalid/version-mismatch",
            files={},
        )
        packages = [
            local,
            license_mismatch,
            repo_mismatch,
            declared_file,
            unsafe_repo,
            checksum_mismatch,
            source_mismatch,
            version_mismatch,
        ]
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                *[tree_line(package["name"], package["version"]) for package in packages[1:]],
            ],
        )
        fixture.set_metadata(target.manifest, target.target, packages)
        write_supplement(
            fixture.root,
            [
                supplement_entry(
                    "license-mismatch",
                    "1.0.0",
                    checksum=license_mismatch_checksum,
                    repository="https://example.invalid/license-mismatch",
                    commit="1" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"must not replace declared expression\n")],
                ),
                supplement_entry(
                    "repo-mismatch",
                    "1.0.0",
                    checksum=repo_mismatch_checksum,
                    repository="https://example.invalid/replacement-repo",
                    commit="2" * 40,
                    license_expr="MIT",
                    purposes=["repository_evidence"],
                    documents=[],
                ),
                supplement_entry(
                    "declared-file",
                    "1.0.0",
                    checksum=declared_file_checksum,
                    repository="https://example.invalid/declared-file",
                    commit="3" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"must not replace license_file\n")],
                ),
                supplement_entry(
                    "unsafe-repo",
                    "1.0.0",
                    checksum=unsafe_repo_checksum,
                    repository="https://example.invalid/safe-repo",
                    commit="4" * 40,
                    license_expr="MIT",
                    purposes=["repository_evidence"],
                    documents=[],
                ),
                supplement_entry(
                    "checksum-mismatch",
                    "1.0.0",
                    checksum="b" * 64,
                    repository="https://example.invalid/checksum-mismatch",
                    commit="5" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"wrong checksum material\n")],
                ),
                supplement_entry(
                    "source-mismatch",
                    "1.0.0",
                    checksum=source_mismatch_checksum,
                    repository="https://example.invalid/source-mismatch",
                    commit="6" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"wrong source material\n")],
                ),
                supplement_entry(
                    "version-mismatch",
                    "2.0.0",
                    checksum=sha256_text("version-mismatch-1.0.0"),
                    repository="https://example.invalid/version-mismatch",
                    commit="7" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"wrong version material\n")],
                ),
            ],
        )
        fixture.write()

        strict = tool.collect_notices(
            fixture.root,
            "tmp/strict",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertNotEqual(strict.exit_code, 0)
        self.assertFalse((fixture.tmp / "strict").exists())

        inventory = tool.collect_notices(
            fixture.root,
            "tmp/inventory",
            targets=[target],
            inventory=True,
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertEqual(inventory.exit_code, 0, inventory.issues)
        self.assertTrue(inventory.manifest is not None)
        self.assertFalse(inventory.manifest["complete"])
        packages_by_name = {package["name"]: package for package in inventory.manifest["packages"]}
        issue_pairs = {
            (issue.get("package"), issue["code"]) for issue in inventory.manifest["issues"]
        }

        self.assertEqual(
            packages_by_name["license-mismatch"]["repository"],
            "https://example.invalid/license-mismatch",
        )
        self.assertEqual(packages_by_name["license-mismatch"]["files"], [])
        self.assertNotIn("supplement", packages_by_name["license-mismatch"])
        self.assertIn(("license-mismatch", "supplement_mismatch"), issue_pairs)
        self.assertIn(("license-mismatch", "missing_license_file"), issue_pairs)

        self.assertEqual(
            packages_by_name["repo-mismatch"]["repository"],
            "https://example.invalid/original-repo",
        )
        self.assertEqual(
            packages_by_name["repo-mismatch"]["files"][0]["sha256"],
            sha256_text("original local license\n"),
        )
        self.assertNotIn("supplement", packages_by_name["repo-mismatch"])
        self.assertIn(("repo-mismatch", "supplement_mismatch"), issue_pairs)

        self.assertEqual(packages_by_name["declared-file"]["files"], [])
        self.assertNotIn("supplement", packages_by_name["declared-file"])
        self.assertIn(("declared-file", "missing_license_file"), issue_pairs)

        self.assertIsNone(packages_by_name["unsafe-repo"]["repository"])
        self.assertNotIn("supplement", packages_by_name["unsafe-repo"])
        self.assertIn(("unsafe-repo", "unsafe_repository"), issue_pairs)

        for name in ("checksum-mismatch", "source-mismatch", "version-mismatch"):
            self.assertEqual(packages_by_name[name]["files"], [])
            self.assertNotIn("supplement", packages_by_name[name])
            self.assertIn((name, "missing_license_file"), issue_pairs)
            self.assertIn((name, "unused_supplement"), issue_pairs)

        manifest_text = (fixture.tmp / "inventory" / "manifest.json").read_text(encoding="utf-8")
        self.assertNotIn(str(fixture.root), manifest_text)
        self.assertNotIn("file:///synthetic/unsafe-repo", manifest_text)
        self.assertNotIn("must not replace", manifest_text)

    def test_supplement_self_check_rejects_tampered_and_escaping_materials(self) -> None:
        base_cases = (
            "invalid_json",
            "schema",
            "missing_manifest",
            "duplicate",
            "traversal",
            "absolute",
            "linked_file",
            "junction_dir",
            "linked_manifest",
            "directory",
            "hash",
            "length",
            "git_blob",
            "extra_file",
        )
        for case in base_cases:
            with self.subTest(case=case):
                case_fixture = Fixture(self.fixture.root / case)
                target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
                (case_fixture.root / "desktop").mkdir()
                (case_fixture.root / "desktop" / "Cargo.toml").write_text(
                    "[package]\n", encoding="utf-8"
                )
                local, _ = case_fixture.add_package("app", "0.1.0", source=None)
                local["manifest_path"] = str(case_fixture.root / "desktop" / "Cargo.toml")
                checksum = sha256_text("tamper-case-1.0.0")
                package, _ = case_fixture.add_package(
                    "tamper-case",
                    "1.0.0",
                    checksum=checksum,
                    repository="https://example.invalid/tamper-case",
                    files={},
                )
                case_fixture.set_tree(
                    "app",
                    target.target,
                    [
                        tree_line(
                            "app",
                            "0.1.0",
                            local_path=case_fixture.root / "desktop",
                        ),
                        tree_line("tamper-case", "1.0.0"),
                    ],
                )
                case_fixture.set_metadata(target.manifest, target.target, [local, package])
                data = b"verified synthetic license\n"
                commit = "8" * 40
                entry = supplement_entry(
                    "tamper-case",
                    "1.0.0",
                    checksum=checksum,
                    repository="https://example.invalid/tamper-case",
                    commit=commit,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", data)],
                )
                supplement_dir = write_supplement(case_fixture.root, [entry])
                manifest_path = supplement_dir / "manifest.json"
                document_path = supplement_dir / "licenses" / commit / "LICENSE"
                manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                marker = "synthetic-outside-secret"

                if case == "invalid_json":
                    rewrite_supplement_manifest(case_fixture.root, "{not-json")
                elif case == "schema":
                    manifest["schema_version"] = 2
                    rewrite_supplement_manifest(case_fixture.root, manifest)
                elif case == "missing_manifest":
                    manifest_path.unlink()
                elif case == "duplicate":
                    manifest["entries"].append(manifest["entries"][0])
                    rewrite_supplement_manifest(case_fixture.root, manifest)
                elif case in {"traversal", "absolute"}:
                    outside = case_fixture.root / "outside" / marker / "LICENSE"
                    outside.parent.mkdir(parents=True, exist_ok=True)
                    outside.write_bytes(data)
                    if case == "traversal":
                        document_path.unlink()
                        manifest["entries"][0]["documents"][0]["path"] = (
                            f"../outside/{marker}/LICENSE"
                        )
                    else:
                        manifest["entries"][0]["documents"][0]["path"] = str(outside)
                    rewrite_supplement_manifest(case_fixture.root, manifest)
                elif case == "linked_file":
                    outside = case_fixture.root / "outside-license.txt"
                    outside.write_bytes(data)
                    document_path.unlink()
                    document_path.symlink_to(outside)
                elif case == "junction_dir":
                    outside_dir = case_fixture.root / "outside-licenses"
                    outside_dir.mkdir()
                    (outside_dir / "LICENSE").write_bytes(data)
                    document_path.unlink()
                    (supplement_dir / "licenses" / commit).rmdir()
                    make_directory_link(supplement_dir / "licenses" / commit, outside_dir)
                elif case == "linked_manifest":
                    outside_manifest = case_fixture.root / "outside-manifest.json"
                    outside_manifest.write_bytes(manifest_path.read_bytes())
                    manifest_path.unlink()
                    manifest_path.symlink_to(outside_manifest)
                elif case == "directory":
                    document_path.unlink()
                    document_path.mkdir()
                elif case == "hash":
                    document_path.write_bytes(b"X" * len(data))
                elif case == "length":
                    manifest["entries"][0]["documents"][0]["length"] += 1
                    rewrite_supplement_manifest(case_fixture.root, manifest)
                elif case == "git_blob":
                    manifest["entries"][0]["documents"][0]["git_blob"] = "0" * 40
                    rewrite_supplement_manifest(case_fixture.root, manifest)
                elif case == "extra_file":
                    (supplement_dir / "licenses" / commit / "EXTRA.txt").write_bytes(
                        b"unreviewed\n"
                    )
                case_fixture.write()

                stdout = io.StringIO()
                stderr = io.StringIO()
                with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    strict_code = tool.main(
                        ["--output", "tmp/strict"],
                        repo_root=case_fixture.root,
                        cargo_prefix=case_fixture.cargo_prefix,
                        targets=[target],
                    )
                self.assertNotEqual(strict_code, 0, case)
                self.assertFalse((case_fixture.tmp / "strict").exists(), case)
                self.assertNotIn(str(case_fixture.root), stdout.getvalue(), case)
                self.assertNotIn(str(case_fixture.root), stderr.getvalue(), case)
                self.assertNotIn(marker, stdout.getvalue(), case)
                self.assertNotIn(marker, stderr.getvalue(), case)

                inventory = tool.collect_notices(
                    case_fixture.root,
                    "tmp/inventory",
                    targets=[target],
                    inventory=True,
                    cargo_prefix=case_fixture.cargo_prefix,
                )
                self.assertNotEqual(inventory.exit_code, 0, case)
                self.assertTrue(inventory.manifest is not None, case)
                self.assertIn(
                    "invalid_supplement",
                    {issue["code"] for issue in inventory.manifest["issues"]},
                    case,
                )
                inventory_text = (case_fixture.tmp / "inventory" / "manifest.json").read_text(
                    encoding="utf-8"
                )
                self.assertNotIn(str(case_fixture.root), inventory_text, case)
                self.assertNotIn(marker, inventory_text, case)

    def test_supplement_keeps_unresolved_license_gap_failing(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        resolved_checksum = sha256_text("resolved-1.0.0")
        resolved, _ = fixture.add_package(
            "resolved",
            "1.0.0",
            checksum=resolved_checksum,
            repository="https://example.invalid/resolved",
            files={},
        )
        unresolved, _ = fixture.add_package(
            "unresolved",
            "1.0.0",
            checksum=sha256_text("unresolved-1.0.0"),
            repository="https://example.invalid/unresolved",
            files={},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("resolved", "1.0.0"),
                tree_line("unresolved", "1.0.0"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, resolved, unresolved])
        write_supplement(
            fixture.root,
            [
                supplement_entry(
                    "resolved",
                    "1.0.0",
                    checksum=resolved_checksum,
                    repository="https://example.invalid/resolved",
                    commit="9" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"resolved synthetic license\n")],
                )
            ],
        )
        fixture.write()

        strict = tool.collect_notices(
            fixture.root,
            "tmp/strict",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertNotEqual(strict.exit_code, 0)
        self.assertFalse((fixture.tmp / "strict").exists())

        inventory = tool.collect_notices(
            fixture.root,
            "tmp/inventory",
            targets=[target],
            inventory=True,
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertEqual(inventory.exit_code, 0, inventory.issues)
        self.assertTrue(inventory.manifest is not None)
        self.assertFalse(inventory.manifest["complete"])
        self.assertEqual(
            [(issue.get("package"), issue["code"]) for issue in inventory.manifest["issues"]],
            [("unresolved", "missing_license_file")],
        )
        packages = {package["name"]: package for package in inventory.manifest["packages"]}
        self.assertTrue(packages["resolved"]["complete"])
        self.assertEqual(
            packages["resolved"]["files"][0]["sha256"],
            sha256_text("resolved synthetic license\n"),
        )
        self.assertFalse(packages["unresolved"]["complete"])
        self.assertEqual(packages["unresolved"]["files"], [])
        self.assertEqual(inventory.manifest["summary"]["supplement_packages"], 1)
        self.assertEqual(inventory.manifest["summary"]["supplement_license_files"], 1)

    def test_supplement_uses_checksum_from_locked_dependency(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        checksum = sha256_text("locked-checksum-1.0.0")
        package, _ = fixture.add_package(
            "locked-checksum",
            "1.0.0",
            repository="https://example.invalid/locked-checksum",
            files={},
        )
        (fixture.root / "desktop" / "Cargo.lock").write_text(
            "\n".join(
                [
                    "version = 3",
                    "",
                    "[[package]]",
                    'name = "locked-checksum"',
                    'version = "1.0.0"',
                    f'source = "{CRATES_IO}"',
                    f'checksum = "{checksum}"',
                    "",
                ]
            ),
            encoding="utf-8",
            newline="\n",
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("locked-checksum", "1.0.0"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, package])
        write_supplement(
            fixture.root,
            [
                supplement_entry(
                    "locked-checksum",
                    "1.0.0",
                    checksum=checksum,
                    repository="https://example.invalid/locked-checksum",
                    commit="a" * 40,
                    license_expr="MIT",
                    purposes=["license_text"],
                    documents=[("LICENSE", b"locked checksum license\n")],
                )
            ],
        )
        fixture.write()

        result = tool.collect_notices(
            fixture.root,
            "tmp/out",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertEqual(result.exit_code, 0, result.issues)
        self.assertTrue(result.manifest is not None)
        self.assertTrue(result.manifest["complete"])
        self.assertEqual(result.manifest["issues"], [])
        packages = {item["name"]: item for item in result.manifest["packages"]}
        self.assertEqual(packages["locked-checksum"]["files"][0]["name"], "LICENSE")
        self.assertEqual(packages["locked-checksum"]["supplement"]["purposes"], ["license_text"])

    def test_checked_in_supplement_resolves_seahash_and_preserves_mac_gap(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        mac_checksum = "c41e0c4fef86961ac6d6f8a82609f55f31b05e4fce149ac5710e439df7619ba4"
        seahash_checksum = "1c107b6f4780854c8b126e228ea8869f4d7b71260f962fefb57b996b8959ba6b"
        mac, _ = fixture.add_package(
            "mac",
            "0.1.1",
            checksum=mac_checksum,
            license_expr="MIT/Apache-2.0",
            repository="https://github.com/reem/rust-mac.git",
            files={},
        )
        seahash, _ = fixture.add_package(
            "seahash",
            "4.1.0",
            checksum=seahash_checksum,
            license_expr="MIT",
            repository="https://gitlab.redox-os.org/redox-os/seahash",
            files={},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("mac", "0.1.1"),
                tree_line("seahash", "4.1.0"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, mac, seahash])

        supplement_root = WORKTREE_ROOT / "tools" / "rust_notices"
        source_manifest = json.loads(
            (supplement_root / "manifest.json").read_text(encoding="utf-8")
        )
        seahash_entries = [
            entry for entry in source_manifest["entries"] if entry["name"] == "seahash"
        ]
        self.assertEqual(len(seahash_entries), 1)
        entry = seahash_entries[0]
        self.assertEqual(entry["version"], "4.1.0")
        self.assertEqual(entry["checksum"], seahash_checksum)
        self.assertEqual(entry["license"], "MIT")
        self.assertEqual(entry["repository"], "https://gitlab.redox-os.org/redox-os/seahash")
        self.assertEqual(entry["commit"], "3088c5c912b70b586d27bf553fbe964e025a2c89")
        self.assertEqual(entry["purposes"], ["license_text"])
        self.assertEqual(len(entry["documents"]), 1)
        document = entry["documents"][0]
        self.assertEqual(document["name"], "LICENSE")
        self.assertEqual(
            document["path"], "licenses/3088c5c912b70b586d27bf553fbe964e025a2c89/LICENSE"
        )
        self.assertEqual(document["length"], 1023)
        self.assertEqual(
            document["sha256"],
            "23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3",
        )
        self.assertEqual(document["git_blob"], "31aa79387f27e730e33d871925e152e35e428031")
        raw = (supplement_root / document["path"]).read_bytes()
        self.assertEqual(len(raw), 1023)
        self.assertEqual(hashlib.sha256(raw).hexdigest(), document["sha256"])
        self.assertEqual(git_blob_text(raw), document["git_blob"])
        write_supplement(
            fixture.root,
            [
                {
                    **entry,
                    "documents": [
                        {
                            "name": document["name"],
                            "path": document["path"],
                            "sha256": document["sha256"],
                            "length": document["length"],
                            "git_blob": document["git_blob"],
                            "_data": raw,
                        }
                    ],
                }
            ],
        )
        fixture.write()

        strict = tool.collect_notices(
            fixture.root,
            "tmp/strict",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertNotEqual(strict.exit_code, 0)
        self.assertFalse((fixture.tmp / "strict").exists())

        inventory = tool.collect_notices(
            fixture.root,
            "tmp/inventory",
            targets=[target],
            inventory=True,
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertEqual(inventory.exit_code, 0, inventory.issues)
        self.assertTrue(inventory.manifest is not None)
        self.assertEqual(
            [(issue.get("package"), issue["code"]) for issue in inventory.manifest["issues"]],
            [("mac", "missing_license_file")],
        )
        packages = {package["name"]: package for package in inventory.manifest["packages"]}
        self.assertTrue(packages["seahash"]["complete"])
        self.assertEqual(
            packages["seahash"]["supplement"]["commit"],
            "3088c5c912b70b586d27bf553fbe964e025a2c89",
        )
        self.assertEqual(
            packages["seahash"]["supplement"]["purposes"],
            ["license_text"],
        )
        self.assertEqual(packages["seahash"]["files"][0]["name"], "LICENSE")
        self.assertEqual(packages["seahash"]["files"][0]["sha256"], document["sha256"])
        self.assertFalse(packages["mac"]["complete"])
        self.assertEqual(packages["mac"]["files"], [])
        self.assertEqual(inventory.manifest["summary"]["supplement_packages"], 1)
        self.assertEqual(inventory.manifest["summary"]["supplement_license_files"], 1)

    def test_dedup_key_includes_source(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        source_a = "git+https://example.invalid/same-a#1111111111111111"
        source_b = "git+https://example.invalid/same-b#2222222222222222"
        pkg_a, _ = fixture.add_package(
            "same",
            "1.0.0",
            source=source_a,
            files={"LICENSE": "license a\n"},
        )
        pkg_b, _ = fixture.add_package(
            "same",
            "1.0.0",
            source=source_b,
            files={"LICENSE": "license b\n"},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("same", "1.0.0", source_hint="https://example.invalid/same-a"),
                tree_line("same", "1.0.0", source_hint="https://example.invalid/same-b"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, pkg_a, pkg_b])
        fixture.write()

        result = tool.collect_notices(
            fixture.root,
            "tmp/sources",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )

        self.assertEqual(result.exit_code, 0, result.issues)
        self.assertEqual(result.manifest["summary"]["third_party_packages"], 2)
        self.assertEqual(
            [pkg["source"] for pkg in result.manifest["packages"]],
            [source_a, source_b],
        )

    def test_unsafe_repository_url_fails_without_leaking_value(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text(
            "[package]\n",
            encoding="utf-8",
        )
        marker = "EXAMPLE-MARKER"
        unsafe_repository = f"file:///C:/synthetic/{marker}/local-project"
        pkg, _ = fixture.add_package(
            "unsafe-repo",
            "1.0.0",
            repository=unsafe_repository,
            files={"LICENSE": "license text\n"},
        )
        fixture.set_tree("app", target.target, [tree_line("unsafe-repo", "1.0.0")])
        fixture.set_metadata(target.manifest, target.target, [pkg])

        strict_code, strict_out, strict_err = fixture.run_cli(
            "tmp/strict",
            targets=[target],
        )
        self.assertNotEqual(strict_code, 0)
        self.assertFalse((fixture.tmp / "strict").exists())
        for text in (strict_out, strict_err):
            self.assertNotIn(marker, text)
            self.assertNotIn("file:///", text)
            self.assertNotIn(str(fixture.root), text)

        inventory_code, inventory_out, inventory_err = fixture.run_cli(
            "tmp/inventory",
            inventory=True,
            targets=[target],
        )
        self.assertEqual(inventory_code, 0, inventory_err)
        output_dir = fixture.tmp / "inventory"
        manifest_path = output_dir / "manifest.json"
        self.assertTrue(manifest_path.is_file())
        manifest_text = manifest_path.read_text(encoding="utf-8")
        manifest = json.loads(manifest_text)
        self.assertFalse(manifest["complete"])
        self.assertIn(
            "unsafe_repository",
            {issue["code"] for issue in manifest["issues"]},
        )
        packages = {item["name"]: item for item in manifest["packages"]}
        self.assertIsNone(packages["unsafe-repo"]["repository"])
        self.assertFalse(packages["unsafe-repo"]["complete"])
        for text in (inventory_out, inventory_err, manifest_text):
            self.assertNotIn(marker, text)
            self.assertNotIn("file:///", text)
            self.assertNotIn(str(fixture.root), text)
        relative_files = [
            path.relative_to(output_dir).as_posix()
            for path in output_dir.rglob("*")
            if path.is_file()
        ]
        self.assertTrue(all(marker not in path for path in relative_files))

    def test_unsafe_source_url_fails_without_leaking_userinfo(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text(
            "[package]\n",
            encoding="utf-8",
        )
        marker = "EXAMPLE-MARKER"
        host = "fixture.invalid"
        unsafe_source = f"git+https://{marker}@{host}/demo#123abc"
        pkg, _ = fixture.add_package(
            "unsafe-source",
            "1.0.0",
            source=unsafe_source,
            files={"LICENSE": "license text\n"},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line(
                    "unsafe-source",
                    "1.0.0",
                    source_hint=f"https://{marker}@{host}/demo",
                )
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [pkg])

        strict_code, strict_out, strict_err = fixture.run_cli(
            "tmp/strict",
            targets=[target],
        )
        self.assertNotEqual(strict_code, 0)
        self.assertFalse((fixture.tmp / "strict").exists())
        for text in (strict_out, strict_err):
            self.assertNotIn(marker, text)
            self.assertNotIn(host, text)
            self.assertNotIn(str(fixture.root), text)

        inventory_code, inventory_out, inventory_err = fixture.run_cli(
            "tmp/inventory",
            inventory=True,
            targets=[target],
        )
        self.assertEqual(inventory_code, 0, inventory_err)
        output_dir = fixture.tmp / "inventory"
        manifest_path = output_dir / "manifest.json"
        self.assertTrue(manifest_path.is_file())
        manifest_text = manifest_path.read_text(encoding="utf-8")
        manifest = json.loads(manifest_text)
        self.assertFalse(manifest["complete"])
        self.assertIn(
            "unsafe_source",
            {issue["code"] for issue in manifest["issues"]},
        )
        self.assertEqual(manifest["packages"], [])
        for text in (inventory_out, inventory_err, manifest_text):
            self.assertNotIn(marker, text)
            self.assertNotIn(host, text)
            self.assertNotIn("git+https", text)
            self.assertNotIn(str(fixture.root), text)
        relative_files = sorted(
            path.relative_to(output_dir).as_posix()
            for path in output_dir.rglob("*")
            if path.is_file()
        )
        self.assertEqual(relative_files, ["manifest.json"])

    def test_unsupported_url_query_and_fragment_are_reported_without_leaking_markers(self) -> None:
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        marker = "EXAMPLE-MARKER"
        host = "fixture.invalid"
        cases = [
            (
                "repository query",
                "repository",
                "unsafe_repository",
                f"https://{host}/demo?key={marker}",
            ),
            (
                "repository fragment",
                "repository",
                "unsafe_repository",
                f"https://{host}/demo#{marker}",
            ),
            (
                "registry query",
                "source",
                "unsafe_source",
                f"registry+https://{host}/demo?token={marker}",
            ),
            (
                "registry fragment",
                "source",
                "unsafe_source",
                f"registry+https://{host}/demo#{marker}",
            ),
            (
                "sparse query",
                "source",
                "unsafe_source",
                f"sparse+https://{host}/demo?token={marker}",
            ),
            (
                "sparse fragment",
                "source",
                "unsafe_source",
                f"sparse+https://{host}/demo#{marker}",
            ),
            (
                "git query",
                "source",
                "unsafe_source",
                f"git+https://{host}/demo?token={marker}#123abc",
            ),
            (
                "git extra query parameter",
                "source",
                "unsafe_source",
                f"git+https://{host}/demo?rev=123abc&token={marker}#123abc",
            ),
            (
                "git non-hex rev query",
                "source",
                "unsafe_source",
                f"git+https://{host}/demo?rev={marker}#123abc",
            ),
            (
                "git non-hex fragment",
                "source",
                "unsafe_source",
                f"git+https://{host}/demo#{marker}",
            ),
        ]

        for label, field, expected_code, unsafe_url in cases:
            with (
                self.subTest(label=label),
                tempfile.TemporaryDirectory(
                    prefix="rust-notices-url-",
                    dir=TMP_ROOT,
                ) as tmp,
            ):
                fixture = Fixture(Path(tmp))
                (fixture.root / "desktop").mkdir()
                (fixture.root / "desktop" / "Cargo.toml").write_text(
                    "[package]\n",
                    encoding="utf-8",
                )
                if field == "repository":
                    pkg, _ = fixture.add_package(
                        "url-case",
                        "1.0.0",
                        repository=unsafe_url,
                        files={"LICENSE": "license text\n"},
                    )
                else:
                    pkg, _ = fixture.add_package(
                        "url-case",
                        "1.0.0",
                        source=unsafe_url,
                        files={"LICENSE": "license text\n"},
                    )
                fixture.set_tree(
                    "app",
                    target.target,
                    [tree_line("url-case", "1.0.0")],
                )
                fixture.set_metadata(target.manifest, target.target, [pkg])

                strict_code, strict_out, strict_err = fixture.run_cli(
                    "tmp/strict",
                    targets=[target],
                )
                self.assertNotEqual(strict_code, 0, label)
                self.assertFalse((fixture.tmp / "strict").exists(), label)
                for text in (strict_out, strict_err):
                    self.assertNotIn(marker, text, label)
                    self.assertNotIn(host, text, label)
                    self.assertNotIn(str(fixture.root), text, label)

                inventory_code, inventory_out, inventory_err = fixture.run_cli(
                    "tmp/inventory",
                    inventory=True,
                    targets=[target],
                )
                self.assertEqual(inventory_code, 0, inventory_err)
                output_dir = fixture.tmp / "inventory"
                manifest_path = output_dir / "manifest.json"
                self.assertTrue(manifest_path.is_file(), label)
                manifest_text = manifest_path.read_text(encoding="utf-8")
                manifest = json.loads(manifest_text)
                self.assertFalse(manifest["complete"], label)
                self.assertIn(
                    expected_code,
                    {issue["code"] for issue in manifest["issues"]},
                    label,
                )
                if field == "repository":
                    packages = {item["name"]: item for item in manifest["packages"]}
                    self.assertIsNone(packages["url-case"]["repository"], label)
                    self.assertFalse(packages["url-case"]["complete"], label)
                else:
                    self.assertEqual(manifest["packages"], [], label)
                for text in (inventory_out, inventory_err, manifest_text):
                    self.assertNotIn(marker, text, label)
                    self.assertNotIn(host, text, label)
                    self.assertNotIn(str(fixture.root), text, label)
                relative_files = [
                    path.relative_to(output_dir).as_posix()
                    for path in output_dir.rglob("*")
                    if path.is_file()
                ]
                self.assertTrue(all(marker not in path for path in relative_files), label)

    def test_accepts_git_source_with_single_hex_rev_query(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text(
            "[package]\n",
            encoding="utf-8",
        )
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        source = "git+https://fixture.invalid/demo?rev=123abc#123abc"
        pkg, _ = fixture.add_package(
            "git-rev",
            "1.0.0",
            source=source,
            files={"LICENSE": "license text\n"},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line(
                    "git-rev",
                    "1.0.0",
                    source_hint="https://fixture.invalid/demo?rev=123abc",
                ),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, pkg])
        fixture.write()

        result = tool.collect_notices(
            fixture.root,
            "tmp/git-rev",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )

        self.assertEqual(result.exit_code, 0, result.issues)
        self.assertTrue(result.manifest["complete"])
        self.assertEqual(result.manifest["issues"], [])
        packages = {item["name"]: item for item in result.manifest["packages"]}
        self.assertEqual(packages["git-rev"]["source"], source)

    def test_local_package_outside_worktree_fails_without_leaking_path(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        repo_root = fixture.root / "repo"
        (repo_root / "desktop").mkdir(parents=True)
        (repo_root / "desktop" / "Cargo.toml").write_text(
            "[package]\n",
            encoding="utf-8",
        )
        marker = "EXAMPLE-MARKER"
        outside_root = fixture.root / marker / "outside-package"
        outside_root.mkdir(parents=True)
        (outside_root / "Cargo.toml").write_text(
            "[package]\n",
            encoding="utf-8",
        )
        local, _ = fixture.add_package("outside-local", "1.0.0", source=None, files={})
        local["manifest_path"] = str(outside_root / "Cargo.toml")
        fixture.set_tree(
            "app",
            target.target,
            [tree_line("outside-local", "1.0.0", local_path=outside_root)],
        )
        fixture.set_metadata(target.manifest, target.target, [local])

        strict_code, strict_out, strict_err = fixture.run_cli(
            "tmp/strict",
            targets=[target],
            repo_root=repo_root,
        )
        self.assertNotEqual(strict_code, 0)
        self.assertFalse((repo_root / "tmp" / "strict").exists())
        for text in (strict_out, strict_err):
            self.assertNotIn(marker, text)
            self.assertNotIn(str(outside_root), text)
            self.assertNotIn(str(fixture.root), text)

        inventory_code, inventory_out, inventory_err = fixture.run_cli(
            "tmp/inventory",
            inventory=True,
            targets=[target],
            repo_root=repo_root,
        )
        self.assertEqual(inventory_code, 0, inventory_err)
        output_dir = repo_root / "tmp" / "inventory"
        manifest_path = output_dir / "manifest.json"
        self.assertTrue(manifest_path.is_file())
        manifest_text = manifest_path.read_text(encoding="utf-8")
        manifest = json.loads(manifest_text)
        self.assertFalse(manifest["complete"])
        self.assertIn(
            "unsafe_local_package",
            {issue["code"] for issue in manifest["issues"]},
        )
        self.assertEqual(manifest["packages"], [])
        self.assertEqual(manifest["summary"]["local_packages"], 0)
        for text in (inventory_out, inventory_err, manifest_text):
            self.assertNotIn(marker, text)
            self.assertNotIn(str(outside_root), text)
            self.assertNotIn(str(fixture.root), text)
        relative_files = sorted(
            path.relative_to(output_dir).as_posix()
            for path in output_dir.rglob("*")
            if path.is_file()
        )
        self.assertEqual(relative_files, ["manifest.json"])

    def test_strict_fails_without_writing_and_inventory_records_gaps(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        outside = fixture.root / "outside.txt"
        outside.write_text("outside secret\n", encoding="utf-8")

        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        missing, _ = fixture.add_package(
            "missing",
            "1.0.0",
            files={"README.md": "no license here\n"},
        )
        empty, _ = fixture.add_package("empty", "1.0.0", files={"LICENSE": ""})
        escape, _ = fixture.add_package(
            "escape",
            "1.0.0",
            license_file="../outside.txt",
            files={},
        )
        absolute, _ = fixture.add_package(
            "absolute",
            "1.0.0",
            license_file=str(outside),
            files={},
        )
        linked, linked_root = fixture.add_package(
            "linked",
            "1.0.0",
            files={},
        )
        (linked_root / "LICENSE").symlink_to(outside)
        declared_missing, _ = fixture.add_package(
            "declared-missing",
            "1.0.0",
            license_file="MISSING.txt",
            files={"LICENSE": "root license must not be used\n"},
        )
        missing_repo, _ = fixture.add_package(
            "missing-repo",
            "1.0.0",
            repository=None,
            files={"LICENSE": "license text\n"},
        )
        missing_repo["repository"] = None
        missing_expr, _ = fixture.add_package(
            "missing-expr",
            "1.0.0",
            license_expr=None,
            files={"LICENSE": "license text\n"},
        )
        cache_missing, _ = fixture.add_package(
            "cache-missing",
            "1.0.0",
            create_dir=False,
            create_manifest=False,
            files={},
        )

        packages = [
            local,
            missing,
            empty,
            escape,
            absolute,
            linked,
            declared_missing,
            missing_repo,
            missing_expr,
            cache_missing,
        ]
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("missing", "1.0.0"),
                tree_line("empty", "1.0.0"),
                tree_line("escape", "1.0.0"),
                tree_line("absolute", "1.0.0"),
                tree_line("linked", "1.0.0"),
                tree_line("declared-missing", "1.0.0"),
                tree_line("missing-repo", "1.0.0"),
                tree_line("missing-expr", "1.0.0"),
                tree_line("cache-missing", "1.0.0"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, packages)
        fixture.write()

        strict = tool.collect_notices(
            fixture.root,
            "tmp/strict",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertNotEqual(strict.exit_code, 0)
        self.assertIsNone(strict.output_dir)
        self.assertFalse((fixture.tmp / "strict").exists())
        strict_codes = {issue["code"] for issue in strict.issues}
        self.assertTrue(
            {
                "missing_license_file",
                "empty_license_file",
                "unsafe_path",
                "unsafe_link",
                "missing_repository",
                "missing_license_expression",
                "incomplete_cache",
            }.issubset(strict_codes)
        )

        inventory = tool.collect_notices(
            fixture.root,
            "tmp/inventory",
            targets=[target],
            inventory=True,
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertEqual(inventory.exit_code, 0, inventory.issues)
        self.assertFalse(inventory.manifest["complete"])
        self.assertEqual(inventory.output_dir, fixture.tmp / "inventory")
        inventory_text = (fixture.tmp / "inventory" / "manifest.json").read_text(encoding="utf-8")
        self.assertNotIn(str(fixture.root), inventory_text)
        self.assertNotIn("outside secret", inventory_text)
        self.assertNotIn("root license must not be used", inventory_text)
        self.assertFalse((fixture.tmp / "inventory" / "outside.txt").exists())

        summary = inventory.manifest["summary"]
        self.assertEqual(summary["third_party_packages"], 9)
        self.assertEqual(summary["packages_without_license_files"], 7)
        self.assertEqual(summary["packages_with_license_file_issues"], 6)
        self.assertEqual(summary["packages_missing_repository"], 1)
        self.assertEqual(summary["packages_missing_license_expression"], 1)
        self.assertEqual(summary["issue_count"], 9)

        packages_by_name = {pkg["name"]: pkg for pkg in inventory.manifest["packages"]}
        self.assertEqual(packages_by_name["empty"]["files"], [])
        self.assertEqual(packages_by_name["escape"]["files"], [])
        self.assertEqual(packages_by_name["absolute"]["files"], [])
        self.assertEqual(packages_by_name["linked"]["files"], [])
        self.assertEqual(packages_by_name["declared-missing"]["files"], [])
        self.assertEqual(packages_by_name["cache-missing"]["files"], [])
        self.assertEqual(
            packages_by_name["missing-repo"]["files"][0]["sha256"],
            sha256_text("license text\n"),
        )
        self.assertFalse(packages_by_name["missing"]["complete"])
        self.assertFalse(packages_by_name["cache-missing"]["complete"])

        issue_codes = {(issue["package"], issue["code"]) for issue in inventory.manifest["issues"]}
        self.assertIn(("missing", "missing_license_file"), issue_codes)
        self.assertIn(("empty", "empty_license_file"), issue_codes)
        self.assertIn(("escape", "unsafe_path"), issue_codes)
        self.assertIn(("absolute", "unsafe_path"), issue_codes)
        self.assertIn(("linked", "unsafe_link"), issue_codes)
        self.assertIn(("declared-missing", "missing_license_file"), issue_codes)
        self.assertIn(("missing-repo", "missing_repository"), issue_codes)
        self.assertIn(("missing-expr", "missing_license_expression"), issue_codes)
        self.assertIn(("cache-missing", "incomplete_cache"), issue_codes)

    def test_linked_package_root_and_manifest_are_rejected(self) -> None:
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        for case in ("package_root", "manifest", "manifest_parent"):
            with (
                self.subTest(case=case),
                tempfile.TemporaryDirectory(
                    prefix="rust-notices-link-",
                    dir=TMP_ROOT,
                ) as tmp,
            ):
                fixture = Fixture(Path(tmp))
                (fixture.root / "desktop").mkdir()
                (fixture.root / "desktop" / "Cargo.toml").write_text(
                    "[package]\n",
                    encoding="utf-8",
                )
                local, _ = fixture.add_package("app", "0.1.0", source=None)
                local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
                pkg, package_root = fixture.add_package(
                    "linked",
                    "1.0.0",
                    files={},
                    create_dir=False,
                    create_manifest=False,
                )
                real_root = fixture.root / "real-linked"
                real_root.mkdir()
                (real_root / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
                (real_root / "LICENSE").write_text("linked license\n", encoding="utf-8")
                if case == "package_root":
                    make_directory_link(package_root, real_root)
                elif case == "manifest":
                    package_root.mkdir()
                    (package_root / "LICENSE").write_text(
                        "manifest symlink license\n",
                        encoding="utf-8",
                    )
                    (package_root / "Cargo.toml").symlink_to(real_root / "Cargo.toml")
                else:
                    package_root.mkdir()
                    (package_root / "LICENSE").write_text(
                        "manifest parent link license\n",
                        encoding="utf-8",
                    )
                    linked_dir = package_root / "linked-dir"
                    make_directory_link(linked_dir, real_root)
                    pkg["manifest_path"] = str(linked_dir / "Cargo.toml")
                fixture.set_tree(
                    "app",
                    target.target,
                    [
                        tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                        tree_line("linked", "1.0.0"),
                    ],
                )
                fixture.set_metadata(target.manifest, target.target, [local, pkg])
                fixture.write()

                strict_code, _, _ = fixture.run_cli("tmp/strict", targets=[target])
                self.assertNotEqual(strict_code, 0, case)
                self.assertFalse((fixture.tmp / "strict").exists(), case)

                inventory_code, _, inventory_err = fixture.run_cli(
                    "tmp/inventory",
                    inventory=True,
                    targets=[target],
                )
                self.assertEqual(inventory_code, 0, inventory_err)
                output_dir = fixture.tmp / "inventory"
                manifest = json.loads((output_dir / "manifest.json").read_text(encoding="utf-8"))
                packages = {item["name"]: item for item in manifest["packages"]}
                self.assertFalse(packages["linked"]["complete"], case)
                self.assertEqual(packages["linked"]["files"], [], case)
                self.assertIn(
                    ("linked", "unsafe_link"),
                    {(issue["package"], issue["code"]) for issue in manifest["issues"]},
                    case,
                )
                relative_files = [
                    path.relative_to(output_dir).as_posix()
                    for path in output_dir.rglob("*")
                    if path.is_file()
                ]
                self.assertEqual(relative_files, ["manifest.json"], case)

    def test_cross_target_metadata_mismatch_marks_package_incomplete(self) -> None:
        win = "x86_64-pc-windows-msvc"
        linux = "x86_64-unknown-linux-gnu"
        targets = [
            tool.Target("app", "desktop/Cargo.toml", win),
            tool.Target("app", "desktop/Cargo.toml", linux),
        ]
        for case in ("license", "repository", "license_file", "manifest_path"):
            with (
                self.subTest(case=case),
                tempfile.TemporaryDirectory(
                    prefix="rust-notices-mismatch-",
                    dir=TMP_ROOT,
                ) as tmp,
            ):
                fixture = Fixture(Path(tmp))
                (fixture.root / "desktop").mkdir()
                (fixture.root / "desktop" / "Cargo.toml").write_text(
                    "[package]\n",
                    encoding="utf-8",
                )
                local, _ = fixture.add_package("app", "0.1.0", source=None)
                local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
                pkg_win, _ = fixture.add_package(
                    "shared",
                    "1.0.0",
                    files={"LICENSE": "shared license\n"},
                )
                pkg_linux, root_linux = fixture.add_package(
                    "shared",
                    "1.0.0",
                    files={"LICENSE": "shared license\n"},
                )
                if case == "license":
                    pkg_linux["license"] = "Apache-2.0"
                elif case == "repository":
                    pkg_linux["repository"] = "https://example.invalid/shared-linux"
                elif case == "license_file":
                    pkg_linux["license_file"] = "LICENSE"
                else:
                    pkg_linux["manifest_path"] = str(root_linux / "Cargo.toml")
                if case != "manifest_path":
                    pkg_linux["manifest_path"] = pkg_win["manifest_path"]

                fixture.set_tree(
                    "app",
                    win,
                    [
                        tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                        tree_line("shared", "1.0.0"),
                    ],
                )
                fixture.set_tree(
                    "app",
                    linux,
                    [
                        tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                        tree_line("shared", "1.0.0"),
                    ],
                )
                fixture.set_metadata(targets[0].manifest, win, [local, pkg_win])
                fixture.set_metadata(targets[1].manifest, linux, [local, pkg_linux])
                fixture.write()

                strict_code, _, _ = fixture.run_cli("tmp/strict", targets=targets)
                self.assertNotEqual(strict_code, 0, case)
                self.assertFalse((fixture.tmp / "strict").exists(), case)

                inventory_code, _, inventory_err = fixture.run_cli(
                    "tmp/inventory",
                    inventory=True,
                    targets=targets,
                )
                self.assertEqual(inventory_code, 0, inventory_err)
                manifest = json.loads(
                    (fixture.tmp / "inventory" / "manifest.json").read_text(encoding="utf-8")
                )
                self.assertIn(
                    ("shared", "ambiguous_package"),
                    {(issue["package"], issue["code"]) for issue in manifest["issues"]},
                    case,
                )
                packages = {item["name"]: item for item in manifest["packages"]}
                self.assertFalse(packages["shared"]["complete"], case)

    def test_empty_or_whitespace_tree_output_is_fatal(self) -> None:
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        for case, stdout in (("empty", ""), ("whitespace", " \t\n\n")):
            with (
                self.subTest(case=case),
                tempfile.TemporaryDirectory(
                    prefix="rust-notices-tree-",
                    dir=TMP_ROOT,
                ) as tmp,
            ):
                fixture = Fixture(Path(tmp))
                (fixture.root / "desktop").mkdir()
                (fixture.root / "desktop" / "Cargo.toml").write_text(
                    "[package]\n",
                    encoding="utf-8",
                )
                local, _ = fixture.add_package("app", "0.1.0", source=None)
                local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
                fixture.set_tree("app", target.target, [])
                fixture.scenario["tree"][f"app|{target.target}"]["stdout"] = stdout
                fixture.set_metadata(target.manifest, target.target, [local])
                fixture.write()

                strict_code, _, _ = fixture.run_cli("tmp/strict", targets=[target])
                self.assertNotEqual(strict_code, 0, case)
                self.assertFalse((fixture.tmp / "strict").exists(), case)

                inventory_code, _, _ = fixture.run_cli(
                    "tmp/inventory",
                    inventory=True,
                    targets=[target],
                )
                self.assertNotEqual(inventory_code, 0, case)
                manifest_path = fixture.tmp / "inventory" / "manifest.json"
                self.assertTrue(manifest_path.is_file(), case)
                manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                self.assertFalse(manifest["complete"], case)
                self.assertEqual(manifest["packages"], [], case)
                self.assertEqual(manifest["summary"]["closure_packages"], 0, case)
                tree_issues = [
                    issue
                    for issue in manifest["issues"]
                    if issue["code"] == "incomplete_cache" and issue.get("command") == "tree"
                ]
                self.assertEqual(len(tree_issues), 1, case)
                self.assertTrue(tree_issues[0]["fatal"], case)

    def test_ambiguous_package_and_cargo_failure_are_not_passed(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        ambig_a, _ = fixture.add_package(
            "ambig",
            "1.0.0",
            source="git+https://example.invalid/a#aaaa",
            files={"LICENSE": "a\n"},
        )
        ambig_b, _ = fixture.add_package(
            "ambig",
            "1.0.0",
            source="git+https://example.invalid/b#bbbb",
            files={"LICENSE": "b\n"},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("ambig", "1.0.0"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, ambig_a, ambig_b])
        fixture.write()

        result = tool.collect_notices(
            fixture.root,
            "tmp/ambig",
            targets=[target],
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertNotEqual(result.exit_code, 0)
        self.assertEqual({issue["code"] for issue in result.issues}, {"ambiguous_package"})
        self.assertFalse((fixture.tmp / "ambig").exists())

        failing_target = tool.Target(
            "app",
            "desktop/Cargo.toml",
            "x86_64-unknown-linux-gnu",
        )
        fixture.set_tree("app", failing_target.target, [])
        fixture.set_metadata(
            failing_target.manifest,
            failing_target.target,
            [],
            returncode=101,
            stdout="",
            stderr=f"failed near {fixture.root}\n",
        )
        fixture.write()
        failed = tool.collect_notices(
            fixture.root,
            "tmp/failed",
            targets=[failing_target],
            inventory=True,
            cargo_prefix=fixture.cargo_prefix,
        )
        self.assertNotEqual(failed.exit_code, 0)
        self.assertFalse(failed.manifest["complete"])
        self.assertTrue(any(issue["code"] == "incomplete_cache" for issue in failed.issues))
        manifest_text = (fixture.tmp / "failed" / "manifest.json").read_text(encoding="utf-8")
        self.assertNotIn(str(fixture.root), manifest_text)

    def test_output_path_safety_and_no_overwrite(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        fixture.set_tree(
            "app",
            target.target,
            [tree_line("app", "0.1.0", local_path=fixture.root / "desktop")],
        )
        fixture.set_metadata(target.manifest, target.target, [local])
        fixture.write()

        existing = fixture.tmp / "existing"
        existing.mkdir()
        sentinel = existing / "keep.txt"
        sentinel.write_text("keep\n", encoding="utf-8")
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = tool.main(
                ["--output", "tmp/existing"],
                repo_root=fixture.root,
                cargo_prefix=fixture.cargo_prefix,
                targets=[target],
            )
        self.assertNotEqual(code, 0)
        self.assertNotIn(str(fixture.root), stdout.getvalue())
        self.assertNotIn(str(fixture.root), stderr.getvalue())
        self.assertEqual(sentinel.read_text(encoding="utf-8"), "keep\n")
        self.assertFalse((existing / "manifest.json").exists())
        self.assertEqual(fixture.invocations(), [])

        for bad_output in ("docs/out", "../escape", "tmp", str(fixture.root / "outside")):
            stdout = io.StringIO()
            stderr = io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = tool.main(
                    ["--output", bad_output],
                    repo_root=fixture.root,
                    cargo_prefix=fixture.cargo_prefix,
                    targets=[target],
                )
            self.assertNotEqual(code, 0, bad_output)
            self.assertNotIn(str(fixture.root), stdout.getvalue())
            self.assertNotIn(str(fixture.root), stderr.getvalue())
            self.assertFalse((fixture.root / "docs").exists())
            self.assertFalse((fixture.root / "outside").exists())
            self.assertEqual(fixture.invocations(), [])

        elsewhere = fixture.root / "elsewhere"
        elsewhere.mkdir()
        link = fixture.tmp / "link"
        link.symlink_to(elsewhere, target_is_directory=True)
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = tool.main(
                ["--output", "tmp/link/out"],
                repo_root=fixture.root,
                cargo_prefix=fixture.cargo_prefix,
                targets=[target],
            )
        self.assertNotEqual(code, 0)
        self.assertNotIn(str(fixture.root), stdout.getvalue())
        self.assertNotIn(str(fixture.root), stderr.getvalue())
        self.assertFalse((elsewhere / "out").exists())
        self.assertEqual(fixture.invocations(), [])

    def test_cli_prints_no_host_paths(self) -> None:
        fixture = self.fixture
        target = tool.Target("app", "desktop/Cargo.toml", "x86_64-pc-windows-msvc")
        (fixture.root / "desktop").mkdir()
        (fixture.root / "desktop" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        local, _ = fixture.add_package("app", "0.1.0", source=None)
        local["manifest_path"] = str(fixture.root / "desktop" / "Cargo.toml")
        pkg, _ = fixture.add_package(
            "pkg",
            "1.0.0",
            files={"LICENSE": "license text\n"},
        )
        fixture.set_tree(
            "app",
            target.target,
            [
                tree_line("app", "0.1.0", local_path=fixture.root / "desktop"),
                tree_line("pkg", "1.0.0"),
            ],
        )
        fixture.set_metadata(target.manifest, target.target, [local, pkg])
        fixture.write()

        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = tool.main(
                ["--output", "tmp/cli"],
                repo_root=fixture.root,
                cargo_prefix=fixture.cargo_prefix,
                targets=[target],
            )
        self.assertEqual(code, 0)
        self.assertNotIn(str(fixture.root), stdout.getvalue())
        self.assertNotIn(str(fixture.root), stderr.getvalue())
        self.assertIn("complete=true", stdout.getvalue())


if __name__ == "__main__":
    unittest.main()
