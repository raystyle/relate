"""A folder store that names its codec in ``relate.yaml`` (ADR-0834): the
module registers the installed codec extensions at import, resolving the
config dir then, once, so the store opens with no codec argument — through
the test-only ``lines`` codec (``testing/relate-codec-fixture``), built with
cargo and installed under a temporary ``$XDG_CONFIG_HOME``. Each open runs
in a fresh interpreter whose environment names that config base before
``relate`` is imported."""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[4]
FIXTURE = REPO / "testing" / "relate-codec-fixture"


@pytest.fixture(scope="module")
def lines_codec():
    """The built ``lines-codec`` executable."""
    cargo = os.environ.get("CARGO") or shutil.which("cargo")
    if cargo is None:
        pytest.skip("cargo is needed to build the lines fixture codec")
    built = subprocess.run(
        [cargo, "build", "-p", "relate-codec-fixture", "--bin", "lines-codec",
         "--message-format=json"],
        cwd=REPO, check=True, capture_output=True, text=True,
    )
    for line in built.stdout.splitlines():
        message = json.loads(line)
        if (message.get("reason") == "compiler-artifact"
                and message["target"]["name"] == "lines-codec"):
            return Path(message["executable"])
    raise AssertionError("cargo reported no lines-codec executable")


@pytest.fixture
def installed(tmp_path, lines_codec):
    """A config base with the ``lines`` codec installed."""
    xdg = tmp_path / "xdg"
    package = xdg / "relate" / "extensions" / "lines-codec"
    package.mkdir(parents=True)
    package.chmod(0o755)
    shutil.copy(FIXTURE / "package" / "extension.json", package)
    shutil.copy(lines_codec, package / "lines-codec")
    return xdg


def run(xdg, store, body):
    """Run ``body`` in a fresh interpreter under ``xdg``, with ``store``
    bound and ``Database``/``RelateNativeError`` imported; its stdout."""
    env = {k: v for k, v in os.environ.items() if k != "RELATE_SNAPSHOT_FORMAT"}
    env["XDG_CONFIG_HOME"] = str(xdg)
    code = (
        "from relate import Database, RelateNativeError\n"
        f"store = {str(store)!r}\n" + body
    )
    done = subprocess.run(
        [sys.executable, "-c", code], env=env, capture_output=True, text=True,
        timeout=120,
    )
    assert done.returncode == 0, done.stderr
    return done.stdout


REFUSAL = """
try:
    Database(store)
except RelateNativeError as error:
    print(error)
else:
    raise SystemExit("the open succeeded")
"""


def folder(tmp_path, codec):
    store = tmp_path / "store"
    store.mkdir()
    (store / "relate.yaml").write_text(f"version: 1\nfolder:\n  codec: {codec}\n")
    (store / "a.txt").write_text("alpha\n")
    return store


def test_a_declared_codec_opens_the_folder_with_no_codec_argument(tmp_path, installed):
    store = folder(tmp_path, "{name: lines, version: '^0.1'}")
    run(installed, store, """
db = Database(store)
db.execute("MATCH (l:Line) SET l.text = 'ALPHA'")
db.close()
""")
    assert (store / "a.txt").read_text() == "ALPHA\n"

    out = run(installed, store, """
db = Database(store)
print([row["text"] for row in db.execute("MATCH (l:Line) RETURN l.text AS text").data])
db.close()
""")
    assert out.strip() == "['ALPHA']"


def test_a_declared_codec_that_is_not_installed_refuses_the_open(tmp_path):
    store = folder(tmp_path, "lines")
    out = run(tmp_path / "empty", store, REFUSAL)
    assert "folder codec 'lines' is not available" in out


def test_a_pin_the_installed_codec_misses_refuses_the_open(tmp_path, installed):
    store = folder(tmp_path, "{name: lines, sha256: '" + "a" * 64 + "'}")
    out = run(installed, store, REFUSAL)
    assert "does not match the store's pin" in out
    assert (store / "a.txt").read_text() == "alpha\n"
