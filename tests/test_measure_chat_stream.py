"""流式测量的预期独立于网关内部计时。"""

from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

from scripts import measure_chat_stream as bench


class ChatMeasurementTests(unittest.TestCase):
    def test_instance_root_follows_usage_log_for_each_native_directory_name(self):
        temp_root = bench.native.ROOT / "tmp"
        temp_root.mkdir(parents=True, exist_ok=True)
        for name in ("Chat2API", "UM2API"):
            with self.subTest(name=name), tempfile.TemporaryDirectory(dir=temp_root) as parent:
                run = Path(parent)
                expected = run / "Local" / name / "instance"
                flags = ["--mode", "production", "--usage-log", str(expected / "usage.jsonl")]
                self.assertEqual(bench.instance_root(flags, run), expected)

    def test_instance_root_rejects_missing_duplicate_or_outside_usage_log(self):
        temp_root = bench.native.ROOT / "tmp"
        temp_root.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=temp_root) as parent:
            run = Path(parent)
            inside = run / "Local" / "UM2API" / "instance" / "usage.jsonl"
            outside = run.parent / "outside" / "usage.jsonl"
            for flags in (
                ["--mode", "production"],
                ["--usage-log"],
                ["--usage-log", ""],
                ["--usage-log", str(inside), "--usage-log", str(inside)],
                ["--usage-log", str(outside)],
                [
                    "--usage-log",
                    str(run / "Local" / "UM2API" / ".." / ".." / ".." / "outside" / "usage.jsonl"),
                ],
            ):
                with self.subTest(flags=flags), self.assertRaisesRegex(ValueError, "usage-log"):
                    bench.instance_root(flags, run)

    @patch.object(subprocess, "CREATE_NO_WINDOW", 0, create=True)
    def test_failed_probe_reports_its_exit_and_reason_instead_of_a_snapshot(self):
        gateway = Mock(pid=123)
        gateway.poll.return_value = None
        for stderr, stdout, message in (("无法读取连接", "", "无法读取连接"),
                                        ("", "无法读取连接", "无法读取连接"),
                                        (None, None, "没有输出诊断信息")):
            error = subprocess.CalledProcessError(7, ["pwsh"], output=stdout, stderr=stderr)
            with patch.object(bench.subprocess, "run", side_effect=error):
                with self.assertRaisesRegex(RuntimeError, f"资源快照.*7.*{message}"):
                    bench.resources(gateway, 34567)

    def test_replay_context_identifies_the_tools_without_copying_external_paths(self):
        root = bench.native.ROOT
        with patch.object(Path, "cwd", return_value=root):
            info = bench.run_context(root / "tmp/gateway.exe", 3)
            self.assertEqual(info["cwd"], ".")
            self.assertEqual(info["replay_from_root"][-4:], ["--gateway", "tmp/gateway.exe", "--rounds", "3"])
            for digest in ("script_sha256", "native_sha256"):
                self.assertRegex(info[digest], "^[a-f0-9]{64}$")
            self.assertTrue(info["python"] and info["platform"] and info["scope"])
        outside = root.parent / "private-location"
        with patch.object(Path, "cwd", return_value=outside):
            external = bench.run_context(outside / "private-binary.exe", 5)
            self.assertNotIn("private-", str(external))
            self.assertNotEqual(external["cwd"], ".")

    def test_gateway_snapshot_separates_the_listener_from_live_fixture_connections(self):
        snapshot = bench.connection_summary([
            {"LocalPort": 7998, "RemotePort": 0, "State": "Listen"},
            {"LocalPort": 7998, "RemotePort": 22444, "State": "CloseWait"},
            {"LocalPort": 23219, "RemotePort": 34567, "State": "Established"},
            {"LocalPort": 23220, "RemotePort": 34567, "State": "TimeWait"},
        ], 34567)
        self.assertEqual(snapshot, {"client": ["CloseWait"], "upstream": ["Established"]})
        with self.assertRaises(ValueError):
            bench.connection_summary([], 34567)

    def test_before_headers_requires_a_distinct_matching_record_even_if_ledger_order_changes(self):
        before, retry = bench.Exchange("cancel_before"), bench.Exchange("cancel_retry")
        before.arrivals = [0]
        retry.arrivals = [1, 501]
        rows = [
            dict(model=model, request_id=identifier * 32, status="client_disconnected", estimated=True,
                 input_tokens=5, output_tokens=0, total_tokens=5, usage_source="estimated",
                 desktop_trace=[{"event": name} for name in trace])
            for model, identifier, trace in [
                ("fx00002", "b", ["received", "sent", "retry", "sent", "finished"]),
                ("fx00001", "a", ["received", "sent", "finished"]),
            ]
        ]
        expected = {"fx00001": before, "fx00002": retry}
        bench.check_ledger(expected, rows)
        for bad_rows in (rows[:1], rows + rows, [rows[0], rows[0]],
                         [rows[0], {**rows[1], "model": "fx00003"}],
                         [rows[0], {**rows[1], "request_id": "b" * 32}]):
            with self.assertRaises(ValueError):
                bench.check_ledger(expected, bad_rows)
        retry.arrivals.append(1001)
        with self.assertRaises(ValueError):
            bench.check_ledger(expected, rows)

    def test_cancelled_response_must_match_the_single_estimated_usage_record(self):
        sample = bench.Exchange("cancel_after")
        sample.arrivals.append(1)
        sample.receive(bench.META, 2)
        sample.receive(bench.CONTENT[0], 3)
        sample.request_id = "a" * 32
        row = dict(status="client_disconnected", estimated=True, usage_source="estimated",
                   input_tokens=5, output_tokens=0, total_tokens=5, request_id="a" * 32,
                   desktop_trace=[{"event": name} for name in ("received", "sent", "first_token", "finished")])
        bench.check_record(sample, row)
        for key, value in (("status", "ok"), ("estimated", False), ("usage_source", "upstream"),
                           ("input_tokens", 4), ("output_tokens", 1), ("total_tokens", 6),
                           ("request_id", "b" * 32), ("desktop_trace", row["desktop_trace"][:-1])):
            with self.subTest(field=key), self.assertRaises(ValueError):
                bench.check_record(sample, {**row, key: value})
        sample.arrivals.append(4)
        with self.assertRaises(ValueError):
            bench.check_record(sample, row)

    def test_nearest_rank_uses_the_tail_and_preserves_fractional_ms(self):
        self.assertEqual(bench.percentiles([k / 10 for k in range(100, 0, -1)]),
                         {"p50": 5, "p95": 9.5, "p99": 9.9})

    def test_metadata_never_counts_as_first_content(self):
        sample = bench.Exchange("ok")
        sample.arrivals = [11]
        sample.response_start = 11.25
        sample.sent = [12, 16, 20, 24]
        sample.receive(bench.META, 11)
        for index, event in enumerate(bench.CONTENT):
            sample.receive(event, 13 + index * 4)
        sample.receive(bench.FINISH, 25)
        sample.receive(bench.USAGE, 26)
        sample.receive(bench.DONE, 27)
        metrics = sample.metrics(10, 11, 28)
        self.assertEqual(metrics["first_ms"], 3)
        self.assertEqual(metrics["arrival_ms"], 1)
        self.assertEqual(metrics["source_headers_ms"], 1.25)
        self.assertEqual(metrics["source_wait_ms"], 1)
        self.assertEqual(metrics["forward_ms"], 1)
        self.assertEqual(metrics["gaps_ms"], [4, 4, 4])
        self.assertEqual(metrics["done_ms"], 17)
        self.assertEqual(metrics["end_ms"], 18)
        self.assertEqual(metrics["tail_ms"], 1)
        result = bench.summarize({}, {"direct": [metrics], "gateway": [metrics]}, [])
        self.assertEqual(result["output_tokens_per_second"]["gateway"]["p50"], 222.222)

    def test_reordered_or_incomplete_output_cannot_enter_the_timing_sample(self):
        for pieces in (bench.CONTENT[::-1], bench.CONTENT[:-1], bench.CONTENT * 2):
            sample = bench.Exchange("ok")
            sample.sent = [12, 16, 20, 24]
            for event in (bench.META, *pieces, bench.FINISH, bench.USAGE, bench.DONE):
                sample.receive(event, 25)
            with self.assertRaises(ValueError):
                sample.metrics(10, 11, 28)
