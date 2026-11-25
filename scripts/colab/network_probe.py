#!/usr/bin/env python3
"""Read-only public-endpoint probes from the Colab VM.

Targets and the dedicated test Key path come from the environment/arguments;
the Key itself is read from an uploaded file and removed in ``finally``. It is
never passed with ``--env`` and never printed.

  UM_COLAB_PUBLIC_8003   public share endpoint (required)
  UM_COLAB_CLOUD_8002     cloud console public endpoint (optional)
  UM_COLAB_UPSTREAM      upstream UM base URL (optional)
  UM_COLAB_PROBE_KEY_FILE  uploaded test Key file (required)
"""
from __future__ import annotations

import json
import os
import ssl
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

EVIDENCE = Path("/content/evidence")
PREVIEW = 200
HEADERS = ("server", "cf-ray", "cf-cache-status", "content-type", "date",
           "www-authenticate", "location")
USER_AGENT = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) "
               "AppleWebKit/537.36 (KHTML, like Gecko) "
               "Chrome/131.0.0.0 Safari/537.36")


def body_preview(raw: bytes) -> object:
    text = raw[:PREVIEW].decode("utf-8", errors="replace")
    try:
        value = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return {"text": text, "bytes": len(raw)}
    if isinstance(value, dict):
        return {"keys": sorted(value.keys())[:20], "bytes": len(raw)}
    return {"type": type(value).__name__, "bytes": len(raw)}


def request(name: str, url: str, headers: dict[str, str]) -> dict[str, object]:
    print(f"\n== {name}", flush=True)
    print(f"GET {url}", flush=True)
    context = ssl.create_default_context()
    request_headers = {"User-Agent": USER_AGENT, **headers}
    try:
        with urllib.request.urlopen(
                urllib.request.Request(url, headers=request_headers),
                timeout=20, context=context) as response:
            raw = response.read()
            status = response.status
            selected = {key: response.headers.get(key)
                        for key in HEADERS
                        if response.headers.get(key) is not None}
    except urllib.error.HTTPError as error:
        raw = error.read()
        status = error.code
        selected = {key: error.headers.get(key)
                    for key in HEADERS
                    if error.headers.get(key) is not None}
    except (urllib.error.URLError, TimeoutError, OSError, ValueError) as error:
        print(f"unreachable: {error}", flush=True)
        return {"name": name, "url": url, "status": 0,
                "error": str(error)}
    result = {"name": name, "url": url, "status": status,
              "headers": selected, "body": body_preview(raw)}
    print(f"status={status}", flush=True)
    print(f"headers={json.dumps(selected, ensure_ascii=False)}", flush=True)
    print(f"body={json.dumps(result['body'], ensure_ascii=False)}",
          flush=True)
    return result


def main() -> int:
    public_8003 = os.environ.get("UM_COLAB_PUBLIC_8003", "").rstrip("/")
    cloud_8002 = os.environ.get("UM_COLAB_CLOUD_8002", "").rstrip("/")
    upstream = os.environ.get("UM_COLAB_UPSTREAM", "").rstrip("/")
    key_file = Path(os.environ.get("UM_COLAB_PROBE_KEY_FILE", ""))

    if not public_8003:
        print("UM_COLAB_PUBLIC_8003 is required", file=sys.stderr)
        return 64
    if not key_file.is_file():
        print("UM_COLAB_PROBE_KEY_FILE is required", file=sys.stderr)
        return 64

    try:
        try:
            key = key_file.read_text(encoding="utf-8").strip()
        except OSError as error:
            print(f"cannot read probe Key file: {error}", file=sys.stderr)
            return 64
        if not key:
            print("probe Key file is empty", file=sys.stderr)
            return 64
        results = [
            request("share-health", f"{public_8003}/health", {}),
            request("share-models-no-key", f"{public_8003}/v1/models", {}),
            request("share-models-wrong-key", f"{public_8003}/v1/models",
                    {"Authorization": "Bearer invalid-test-key"}),
            request("share-models-test-key", f"{public_8003}/v1/models",
                    {"Authorization": f"Bearer {key}"}),
        ]
        if cloud_8002:
            results.append(request("cloud-health", f"{cloud_8002}/health", {}))
            results.append(request("cloud-root", f"{cloud_8002}/", {}))
        if upstream:
            results.append(request("upstream-root", f"{upstream}/", {}))
    finally:
        key_file.unlink(missing_ok=True)

    EVIDENCE.mkdir(parents=True, exist_ok=True)
    report = {
        "checked_at": datetime.now(timezone.utc).isoformat(),
        "public_8003": public_8003,
        "cloud_8002": cloud_8002 or None,
        "upstream": upstream or None,
        "results": results,
    }
    path = EVIDENCE / "probe.json"
    path.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n",
                     encoding="utf-8")
    print(f"\nPROBE_JSON={path}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
