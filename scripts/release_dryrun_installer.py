#!/usr/bin/env python3
"""Release dry-run, installer leg: install.sh or install.ps1 against a locally served release.

Builds a throwaway release (a stub `relate` for every os/arch the installer
names, a version-headed SHA256SUMS signed with a throwaway key, a
releases.json), serves it over local HTTPS, and runs the installer through
its two documented https-only seams (RELATE_RELEASES_JSON_URL,
RELATE_RELEASE_DOWNLOAD_URL; ADR-0585, ADR-0586) with a throwaway CA trusted
through CURL_CA_BUNDLE. Nothing is published and the shipped installer is
not changed.

The installer pins its release signing key, so the run uses a patched copy
that differs from the shipped file in exactly the SIGNING_KEY line. The copy
is derived at run time, one substitution, and the run fails unless the diff
against the shipped file is exactly that one line.

Cases (each one line of TAP-style output):
  - the patched installer installs the release and the stub answers
  - the shipped installer refuses the same release (pinned key): the patch,
    not a weakened check, is what lets the first case pass
  - a tampered asset is refused by the checksum
  - a manifest signed by another key is refused by the signature
  - a manifest for another version is refused

The PowerShell installer (`--installer ps1`, Windows only) runs the same
cases: the throwaway CA is added to the machine's Root store with certutil
(the runner is ephemeral; the entry is removed on exit), the installer runs
under `--shell` (powershell or pwsh), and a run that installs is checked by
the installed relate.exe holding exactly the served asset's bytes, since the
stub is not an executable.

Usage: python3 scripts/release_dryrun_installer.py [--installer sh|ps1] [--shell powershell|pwsh]
Env:   none required; needs python3, openssl and ssh-keygen on PATH.
Covers release-pipeline bugs B050, B071 (installer resolves and downloads
without the GitHub API), B117 and B200 (digest handling), B208/B269/B539
(Linux floor refusals run on the host).
"""

from __future__ import annotations

import contextlib
import remediation
import difflib
import argparse
import functools
import hashlib
import http.server
import os
import re
import ssl
import subprocess
import sys
import tempfile
import threading
from enum import Enum
from pathlib import Path
from typing import Callable, Iterator, NamedTuple

ROOT = Path(__file__).resolve().parent.parent
LOOPBACK = "127.0.0.1"
DOWNLOAD_DIR = "dl"  # the mount the download seam points at: <base>/<DOWNLOAD_DIR>/<tag>/<asset>
SIGNER = "relate-release"
VERSION = "v0.0.1"


class DryRunError(Exception):
    pass


class Flavor(NamedTuple):
    """Everything that differs between the two shipped installers."""

    name: str
    installer: Path
    key_line: re.Pattern[str]  # matches the one pinned-key line (without its line ending)
    key_template: str  # the replacement line, `{pub}` being the throwaway public key
    assets: list[str]  # every asset name the installer may request
    stub: Callable[[str], bytes]  # the served stand-in for the release binary of a version
    command: list[str]  # argv prefix; the script path is appended
    binary: Callable[[Path], Path]  # where an install leaves the binary, given the home
    answers: Callable[[Path, str], bool]  # the installed binary at `path` is the stub of `version`
    env: Callable[[Path, "Server"], dict[str, str]]  # the process environment
    trust: Callable[[Path], contextlib.AbstractContextManager[None]]  # make the CA trusted for the run


def _sh_answers(path: Path, version: str) -> bool:
    return version in run([str(path)]).stdout


def seam_env(server: "Server") -> dict[str, str]:
    """The two https-only override seams both installers read (ADR-0585, ADR-0586)."""
    return {
        "RELATE_RELEASES_JSON_URL": f"{server.base_url}/releases.json",
        "RELATE_RELEASE_DOWNLOAD_URL": f"{server.base_url}/{DOWNLOAD_DIR}",
    }


def _sh_env(home: Path, server: "Server") -> dict[str, str]:
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(home),
        "DO_NOT_TRACK": "1",
        "CURL_CA_BUNDLE": str(server.cert),
        **seam_env(server),
    }


@contextlib.contextmanager
def _no_trust_step(cert: Path) -> Iterator[None]:
    yield  # curl reads the CA from CURL_CA_BUNDLE


@contextlib.contextmanager
def _windows_root_store(cert: Path) -> Iterator[None]:
    """Trust the throwaway CA machine-wide for the run; the runner is ephemeral
    and the entry is deleted on exit regardless."""
    must(["certutil", "-addstore", "-f", "Root", str(cert)])
    try:
        yield
    finally:
        gone = run(["certutil", "-delstore", "Root", LOOPBACK])
        if gone.returncode != 0:
            print(f"warning: the throwaway CA was not removed from the Root store: {gone.stdout.strip()[-200:]}", file=sys.stderr)


def _ps1_answers(path: Path, version: str) -> bool:
    # The stub is not an executable: the installed file must be the served bytes.
    return path.read_bytes() == ps1_stub(version)


def _ps1_env(home: Path, server: "Server") -> dict[str, str]:
    env = dict(os.environ)
    # PSModulePath is inherited as is: a pwsh step's value reaching Windows
    # PowerShell 5.1 is the real user case the installer must survive.
    env.update({
        "LOCALAPPDATA": str(home),
        "DO_NOT_TRACK": "1",
        **seam_env(server),
    })
    return env


def ps1_stub(version: str) -> bytes:
    return f"MZ relate {version} dry-run stub\n".encode()


def sh_stub(version: str) -> bytes:
    return f"#!/bin/sh\necho 'Relate {version} dry-run'\n".encode()


SH = Flavor(
    name="sh",
    installer=ROOT / "distribution" / "install.sh",
    key_line=re.compile(r"^SIGNING_KEY='[^']*'$"),
    key_template="SIGNING_KEY='{pub}'",
    assets=[f"relate-{os_}-{arch}" for os_ in ("linux", "darwin") for arch in ("amd64", "arm64")],
    stub=sh_stub,
    command=["sh"],
    binary=lambda home: home / ".local" / "bin" / "relate",
    answers=_sh_answers,
    env=_sh_env,
    trust=_no_trust_step,
)


def sh(shell: str) -> Flavor:
    """The shell installer's flavor; `shell` is the PowerShell executable and does not apply."""
    return SH


def ps1(shell: str) -> Flavor:
    return Flavor(
        name="ps1",
        installer=ROOT / "distribution" / "install.ps1",
        key_line=re.compile(r"^\$RelateSigningKey = '[^']*'$"),
        key_template="$RelateSigningKey = '{pub}'",
        assets=[f"relate-windows-{arch}.exe" for arch in ("amd64", "arm64")],
        stub=ps1_stub,
        command=[shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"],
        binary=lambda home: home / "Programs" / "relate" / "relate.exe",
        answers=_ps1_answers,
        env=_ps1_env,
        trust=_windows_root_store,
    )


def _body(line: str) -> str:
    return line.rstrip("\r")


def derive_patched(shipped: str, pubkey: str, flavor: Flavor) -> str:
    """The shipped installer with its pinned key swapped for `pubkey`.

    Exactly one key line must match; anything else fails the run. A line's own
    ending (LF or CRLF) is kept, so the copy differs in the key line alone.
    """
    lines = shipped.split("\n")
    hits = [i for i, line in enumerate(lines) if flavor.key_line.match(_body(line))]
    if len(hits) != 1:
        raise DryRunError(f"expected exactly one pinned-key line, found {len(hits)}")
    old = lines[hits[0]]
    lines[hits[0]] = flavor.key_template.format(pub=pubkey) + old[len(_body(old)):]
    return "\n".join(lines)


def assert_one_line_diff(shipped: str, patched: str, flavor: Flavor) -> None:
    """Fail unless `patched` differs from `shipped` in exactly the pinned-key line."""
    diff = [
        line
        for line in difflib.unified_diff(shipped.split("\n"), patched.split("\n"), lineterm="", n=0)
        if line[:1] in "+-" and line[:3] not in ("+++", "---")
    ]
    removed = [line for line in diff if line.startswith("-")]
    added = [line for line in diff if line.startswith("+")]
    ok = (
        len(removed) == 1
        and len(added) == 1
        and flavor.key_line.match(_body(removed[0][1:])) is not None
        and flavor.key_line.match(_body(added[0][1:])) is not None
    )
    if not ok:
        raise DryRunError(f"the patched installer differs beyond the pinned-key line: {diff[:4]}")


def read_exact(path: Path) -> str:
    with open(path, newline="", encoding="utf-8") as handle:
        return handle.read()


def write_exact(path: Path, text: str) -> None:
    with open(path, "w", newline="", encoding="utf-8") as handle:
        handle.write(text)


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(cmd, capture_output=True, text=True, **kw)
    except FileNotFoundError as err:
        raise DryRunError(f"{cmd[0]} not found on PATH (the dry-run needs openssl and ssh-keygen): {err}") from err


def must(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    done = run(cmd, **kw)
    if done.returncode != 0:
        raise DryRunError(f"{' '.join(cmd)} failed: {done.stderr.strip()}")
    return done


def make_key(directory: Path, name: str) -> tuple[Path, str]:
    key = directory / name
    must(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", SIGNER, "-f", str(key)])
    fields = (directory / f"{name}.pub").read_text().split()
    if len(fields) < 2:
        raise DryRunError(f"ssh-keygen wrote a malformed public key for {name}")
    return key, f"{fields[0]} {fields[1]} {SIGNER}"


def make_cert(directory: Path) -> tuple[Path, Path]:
    cert, key = directory / "ca.pem", directory / "ca.key"
    must([
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
        "-keyout", str(key), "-out", str(cert), "-subj", f"/CN={LOOPBACK}",
        "-addext", f"subjectAltName=IP:{LOOPBACK}", "-addext", "basicConstraints=critical,CA:TRUE",
    ])
    return cert, key


def write_release(flavor: Flavor, docroot: Path, key: Path, version: str, *, signed_version: str, tamper: bool = False) -> None:
    """A release tree under `docroot`: releases.json and <DOWNLOAD_DIR>/<version>/{assets,SHA256SUMS,.sig}."""
    release = docroot / DOWNLOAD_DIR / version
    release.mkdir(parents=True, exist_ok=True)
    sums = [f"# relate-release-version: {signed_version}"]
    for name in flavor.assets:
        body = flavor.stub(version)
        # The manifest always hashes the untampered bytes; a tampered release
        # serves different ones, written once.
        sums.append(f"{hashlib.sha256(body).hexdigest()}  {name}")
        (release / name).write_bytes(body + b"# tampered after signing\n" if tamper else body)
    (release / "SHA256SUMS").write_bytes(("\n".join(sums) + "\n").encode())
    sig = release / "SHA256SUMS.sig"
    sig.unlink(missing_ok=True)
    must(["ssh-keygen", "-Y", "sign", "-f", str(key), "-n", SIGNER, str(release / "SHA256SUMS")])
    (docroot / "releases.json").write_text(
        '{\n  "latest": {\n    "tag": "%s"\n  }\n}\n' % version
    )


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        return


class Server:
    def __init__(self, docroot: Path, cert: Path, key: Path) -> None:
        self.docroot = docroot
        self.cert = cert
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        try:
            ctx.load_cert_chain(str(cert), str(key))
        except (ssl.SSLError, OSError) as err:
            raise DryRunError(f"the throwaway TLS material did not load: {err}") from err
        handler = functools.partial(QuietHandler, directory=str(docroot))
        self.httpd = http.server.ThreadingHTTPServer((LOOPBACK, 0), handler)
        self.httpd.socket = ctx.wrap_socket(self.httpd.socket, server_side=True)
        self.base_url = f"https://{LOOPBACK}:{self.httpd.server_address[1]}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()


def install(flavor: Flavor, script: Path, server: Server, home: Path) -> subprocess.CompletedProcess:
    return run([*flavor.command, str(script)], env=flavor.env(home, server), stdin=subprocess.DEVNULL)


FLAVORS: dict[str, Callable[[str], Flavor]] = {"sh": sh, "ps1": ps1}


class Report:
    def __init__(self) -> None:
        self.n = 0
        self.failed = 0

    def check(self, ok: bool, name: str, detail: str = "") -> None:
        self.n += 1
        if not ok:
            self.failed += 1
        print(f"{'ok' if ok else 'not ok'} {self.n} - {name}")
        if not ok and detail:
            print(f"# {detail.strip()}")


def fresh_home(work: Path) -> Path:
    return Path(tempfile.mkdtemp(dir=work))


def installed(flavor: Flavor, home: Path) -> bool:
    return flavor.binary(home).exists()


class Key(Enum):
    GOOD = "good"
    OTHER = "other"


class Installs(NamedTuple):
    """The run must install and the installed binary must answer."""


class Refuses(NamedTuple):
    """The run must exit non-zero, install nothing, and say `reason`."""

    reason: str


class Scenario(NamedTuple):
    """One installer run against a freshly written release.

    `key` signs the manifest, `signed_version` is the version its header
    claims, `tamper` changes the assets after signing, `expect` is the one
    outcome the run must have.
    """

    name: str
    shipped: bool
    key: Key
    signed_version: str
    tamper: bool
    expect: Installs | Refuses


SCENARIOS = [
    Scenario("patched installer installs the locally served release and the binary answers",
             False, Key.GOOD, VERSION, False, Installs()),
    Scenario("shipped installer refuses the same release: its pinned key does not verify it",
             True, Key.GOOD, VERSION, False, Refuses("signature verification failed")),
    Scenario("a tampered asset served through the override is refused by the checksum",
             False, Key.GOOD, VERSION, True, Refuses("checksum verification failed")),
    Scenario("a manifest signed by another key is refused by the signature",
             False, Key.OTHER, VERSION, False, Refuses("signature verification failed")),
    Scenario("a validly signed manifest for another version is refused",
             False, Key.GOOD, "v9.9.9", False, Refuses("not the requested release")),
]


class Fixture(NamedTuple):
    """The built dry-run: the flavor under test, work dir, running server, keys and patched installer."""

    flavor: Flavor
    work: Path
    server: Server
    keys: dict[Key, Path]
    patched: Path


@contextlib.contextmanager
def fixture(flavor: Flavor, work: Path) -> Iterator[Fixture]:
    """Keys, the patched installer (guarded to a one-line diff), CA and server;
    the server is closed on exit, whatever happened inside."""
    good_key, good_pub = make_key(work, Key.GOOD.value)
    other_key, _ = make_key(work, Key.OTHER.value)
    shipped = read_exact(flavor.installer)
    patched = work / f"install-patched{flavor.installer.suffix}"
    write_exact(patched, derive_patched(shipped, good_pub, flavor))
    assert_one_line_diff(shipped, read_exact(patched), flavor)
    cert, cert_key = make_cert(work)
    docroot = work / "docroot"
    docroot.mkdir()
    server = Server(docroot, cert, cert_key)
    try:
        yield Fixture(flavor, work, server, {Key.GOOD: good_key, Key.OTHER: other_key}, patched)
    finally:
        server.close()


def run_scenario(sc: Scenario, fx: Fixture) -> tuple[bool, str]:
    """Run one scenario; a harness failure (DryRunError) is a failed scenario."""
    flavor = fx.flavor
    try:
        write_release(flavor, fx.server.docroot, fx.keys[sc.key], VERSION, signed_version=sc.signed_version, tamper=sc.tamper)
        home = fresh_home(fx.work)
        done = install(flavor, flavor.installer if sc.shipped else fx.patched, fx.server, home)
    except DryRunError as err:
        return False, str(err)
    log = done.stdout + done.stderr
    present = installed(flavor, home)
    expect = sc.expect
    if isinstance(expect, Refuses):
        return done.returncode != 0 and expect.reason in done.stderr + done.stdout and not present, log
    ok = done.returncode == 0 and present and flavor.answers(flavor.binary(home), VERSION)
    return ok, log


def fixture_check(flavor: Flavor) -> str:
    return f"fixture ({flavor.name}): patched installer differs from the shipped one in exactly the pinned-key line; keys and server up"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Release dry-run, installer leg")
    parser.add_argument("--installer", choices=sorted(FLAVORS), default="sh", help="which shipped installer to run (default sh)")
    parser.add_argument("--shell", choices=("powershell", "pwsh"), default="powershell", help="the PowerShell executable for --installer ps1 (powershell or pwsh)")
    args = parser.parse_args(argv)
    flavor = FLAVORS[args.installer](args.shell)
    report = Report()
    with tempfile.TemporaryDirectory(prefix="relate-dryrun-installer-") as tmp:
        try:
            with fixture(flavor, Path(tmp)) as fx, flavor.trust(fx.server.cert):
                report.check(True, fixture_check(flavor))
                for sc in SCENARIOS:
                    ok, log = run_scenario(sc, fx)
                    report.check(ok, f"{sc.name} [{flavor.name}]", log)
        except DryRunError as err:
            report.check(False, fixture_check(flavor), str(err))
    return finish(report)


def finish(report: Report) -> int:
    print(f"1..{report.n}")
    print(f"# pass {report.n - report.failed}, fail {report.failed} (of {report.n})")
    if report.failed:
        remediation.emit(
            "release dry-run, installer leg",
            "ADR-0967: the shipped installer is run against a local release before every tag; a failing scenario is a broken install for users.",
            "Fix what the failing line names in the shipped artifact or the release pipeline (installer, package contents, sdist); the dry run exists so a broken release is found before the tag.",
            "a scenario that must change (pinned key, flags) needs an ADR and the human driver; never loosen a scenario to pass.",
        )
    return 1 if report.failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
