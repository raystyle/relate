"""Shared fixtures for the perf-det script tests: one report builder and
one runner that writes JSON documents and runs a script over them."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]


def query(**over):
    q = {"qid": 1, "query_sha256": "aa", "rows": 1, "db_hits": 10, "allocs": 100, "alloc_bytes": 5000}
    q.update(over)
    return q


def report(*queries, **over):
    """A report with the given queries (default: one) and report-level overrides."""
    doc = {"schema": 1, "workload": "w", "sf": "0.1", "os": "linux", "arch": "x86_64",
           "build": "release", "queries": list(queries) or [query()]}
    doc.update(over)
    return doc


def run_script(script, args, docs):
    """Run `script` with `args` followed by one file per document;
    returns (exit code, stdout + stderr)."""
    with tempfile.TemporaryDirectory() as d:
        files = []
        for i, doc in enumerate(docs):
            f = Path(d, f"r{i}.json")
            f.write_text(doc if isinstance(doc, str) else json.dumps(doc))
            files.append(str(f))
        r = subprocess.run([sys.executable, str(SCRIPTS / script), *args, *files], capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr
