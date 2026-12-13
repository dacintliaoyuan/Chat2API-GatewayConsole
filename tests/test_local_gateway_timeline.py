# -*- coding: utf-8 -*-
"""Regression tests for scripts/local-gateway-timeline.py --digest and glossary duplicate gate."""

from __future__ import annotations

import json
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TIMELINE_SCRIPT = ROOT / "scripts" / "local-gateway-timeline.py"
DOCS_CHECK_SCRIPT = ROOT / "scripts" / "check_docs_references.py"
BEIJING = timezone(timedelta(hours=8))


class LocalGatewayDigestTests(unittest.TestCase):
    def test_digest_aggregates_errors_collapses_watch_and_redacts_secrets(self):
        with tempfile.TemporaryDirectory(prefix="um-timeline-digest-") as tmp:
            base = Path(tmp)
            root = base / "repo"
            data = root / "data"
            chat2api = root / "chat2api"
            watch = base / "watch"
            data.mkdir(parents=True)
            chat2api.mkdir(parents=True)
            watch.mkdir(parents=True)
            magpie = base / "magpie.jsonl"

            secret = "SECRET-TOKEN-DO-NOT-LEAK-999"
            (watch / "chat2api-desired.json").write_text(
                json.dumps({
                    "state": "stopped",
                    "source": "boot_reset",
                    "start_outcome": "never",
                    "boot_id": "HOST|2026-12-12T00:00:00Z",
                    "at_utc": "2026-12-12T01:00:00+00:00",
                }),
                encoding="utf-8",
            )
            (watch / "chat2api-watch.log").write_text(
                "\n".join([
                    "2026-12-12T00:01:00+00:00 INFO boot_changed old=A new=B",
                    "2026-12-12T00:02:00+00:00 WARNING probe_failed count=2/2 http_status=503 reason=http_not_ready",
                    "2026-12-12T00:02:01+00:00 WARNING no_restart reason=process_alive pids=1,2",
                    "2026-12-12T00:03:00+00:00 WARNING probe_failed count=2/2 http_status=503 reason=http_not_ready",
                    "2026-12-12T00:03:01+00:00 WARNING no_restart reason=process_alive pids=1,2",
                    "2026-12-12T00:04:00+00:00 INFO probe_recovered http_status=200",
                ]) + "\n",
                encoding="utf-8",
            )
            t0 = datetime(2026, 12, 12, 8, 10, 0, tzinfo=BEIJING).timestamp()
            (data / "upstream-faults.json").write_text(
                json.dumps({
                    "active": None,
                    "history": [{
                        "started_epoch": t0,
                        "last_epoch": t0 + 60,
                        "recovered_epoch": t0 + 120,
                        "classification": "upstream_5xx",
                        "upstream_status": 503,
                        "failures": 5,
                        "summary": "no healthy upstream",
                        "recovery_source": "background_probe",
                        "recovery_status": 401,
                    }],
                }),
                encoding="utf-8",
            )
            (data / "login-history.jsonl").write_text(
                "\n".join([
                    json.dumps({
                        "started_epoch": t0,
                        "ended_epoch": t0 + 30,
                        "round": 1,
                        "trigger_source": "auth_watch",
                        "outcome": "restored",
                        "upstream_status": 200,
                    }),
                    json.dumps({
                        "started_epoch": t0 + 100,
                        "ended_epoch": t0 + 400,
                        "round": 2,
                        "trigger_source": "auth_watch",
                        "outcome": "manual_takeover",
                        "reason": "idle_timeout",
                        "upstream_status": 401,
                    }),
                ]) + "\n",
                encoding="utf-8",
            )
            (chat2api / "chat2api.log").write_text(
                json.dumps({
                    "time": "2026-12-12T08:15:00+08:00",
                    "event": "request_summary",
                    "final": "HTTP503",
                    "duration_ms": 540000,
                    "physical_attempts": 0,
                    "request_id": "req-1",
                }) + "\n",
                encoding="utf-8",
            )
            (data / "usage-chat2api.jsonl").write_text(
                json.dumps({"time": "2026-12-12T08:20:00+08:00", "status": "ok"}) + "\n",
                encoding="utf-8",
            )
            magpie.write_text(
                json.dumps({
                    "t": "2026-12-12T08:05:00+08:00",
                    "host": "http://127.0.0.1:8000",
                    "status": 502,
                    "ms": 5,
                }) + "\n",
                encoding="utf-8",
            )
            db = sqlite3.connect(data / "console-state.sqlite3")
            try:
                db.execute(
                    "CREATE TABLE operations (action TEXT, target TEXT, state TEXT, created_at REAL, finished_at REAL, error_json TEXT)"
                )
                db.execute(
                    "INSERT INTO operations VALUES (?, ?, ?, ?, ?, ?)",
                    (
                        "account.um_status",
                        "account",
                        "failed",
                        t0 + 10,
                        t0 + 25,
                        json.dumps({"code": "resource_busy_timeout", "message": f"leak {secret}"}),
                    ),
                )
                db.commit()
            finally:
                db.close()

            proc = subprocess.run(
                [
                    sys.executable,
                    str(TIMELINE_SCRIPT),
                    "--digest",
                    "--since",
                    "2026-12-12T00:00:00",
                    "--until",
                    "2026-12-13T00:00:00",
                    "--no-win-events",
                    "--root",
                    str(root),
                    "--watch-dir",
                    str(watch),
                    "--magpie-log",
                    str(magpie),
                ],
                capture_output=True,
                text=True,
                check=True,
                timeout=15,
            )
            self.assertNotIn(secret, proc.stdout)
            payload = json.loads(proc.stdout)
            self.assertEqual(payload["mode"], "digest")
            self.assertEqual(payload["current_intent"]["source"], "boot_reset")
            # 4 repetitive probe_failed + no_restart lines collapse into 1 span.
            spans = [x for x in payload["watch_transitions"] if x.get("event") == "probe_failed"]
            self.assertEqual(len(spans), 1)
            self.assertEqual(spans[0]["count"], 4)
            self.assertEqual(payload["login_rounds"]["by_outcome"], {"restored": 1, "manual_takeover": 1})
            self.assertEqual(len(payload["login_rounds"]["anomalies"]), 1)
            self.assertEqual(payload["gateway_errors"]["counts"], {"HTTP503|attempts=0": 1})
            self.assertEqual(payload["magpie_errors"]["by_status"], {"502": 1})
            self.assertEqual(
                payload["console_failed_ops"]["counts"],
                {"account.um_status|resource_busy_timeout": 1},
            )

    def test_glossary_duplicate_checker_passes_repo_and_flags_duplicates(self):
        import importlib.util

        spec = importlib.util.spec_from_file_location("check_docs_references", DOCS_CHECK_SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        self.assertEqual(module.find_duplicate_glossary_terms(ROOT / "GLOSSARY.md"), [])
        with tempfile.TemporaryDirectory(prefix="um-glossary-dup-") as tmp:
            sample = Path(tmp) / "GLOSSARY.md"
            sample.write_text(
                "**服务 (Service)**:\na\n\n**服务 (Service)**:\nb\n",
                encoding="utf-8",
            )
            dups = module.find_duplicate_glossary_terms(sample)
            self.assertEqual(len(dups), 1)
            self.assertIn("duplicate term", dups[0])


if __name__ == "__main__":
    unittest.main()
