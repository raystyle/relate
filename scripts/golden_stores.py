#!/usr/bin/env python3
"""Produce a golden store set with a RELEASED relate binary.

A golden set is a handful of small stores written by a published release,
frozen under testdata/stores/<version>/, and described by one GOLDEN.toml:
the producing version, the SHA256 of every file, the format generation, what
each store holds, and the answers a fixed read-only query set gave when the
producing release itself read the store. The engine's leg-A test
(relate/relate/tests/integration/golden_release_stores.rs) opens every set
with the PR's engine and compares against that file. A set is produced once
and never regenerated in place: shard file names carry random suffixes, so a
re-run is the same content but not the same bytes.

The producer never builds anything: it downloads the release's CLI for the
host platform with `gh release download`, verifies the signed SHA256SUMS
(an OpenSSH SSHSIG over the manifest, made by the release key pinned in
distribution/release-signing-key.pub, ADR-0115) and the binary's checksum
against it, and only then runs it. Stores that carry a WAL tail are made by
SIGKILL-ing a CLI that is running a long statement after its last tail
commit, so no close-time checkpoint ever runs.

Usage:
  golden_stores.py produce VERSION [--set NAME] [--out DIR] [--workdir DIR] [--keep-workdir]
  golden_stores.py verify  VERSION_DIR

`produce` writes DIR/VERSION/ (default testdata/stores/); the workdir
(default: a fresh temp dir) holds the downloaded artifacts and is deleted
unless --keep-workdir. `verify` recomputes every recorded file hash.

Flags:
  --set NAME        the store set to build: the default set, or `json-markers`
                    (two JSON directories that carry the ontology and uuid
                    `value_encoding` markers the default set does not); the
                    json-markers set is written to DIR/VERSION-json-markers
  --out DIR         parent directory for the VERSION directory
                    (default: testdata/stores)
  --workdir DIR     scratch directory for the download (must not exist or be
                    empty; default: a new temp dir)
  --keep-workdir    keep the scratch directory
  --repo OWNER/NAME release repository (default relatedb/relate)

Environment: GH_TOKEN/GITHUB_TOKEN are honored by `gh`; telemetry is forced
off for every spawned CLI (RELATE_TELEMETRY=0, DO_NOT_TRACK=1), RELATE_*
variables of the caller are dropped, and HOME points into the scratch
directory. Needs gh, ssh-keygen and python3 >= 3.11.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import remediation
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SIGNING_KEY = ROOT / "distribution" / "release-signing-key.pub"
SIGNING_NAMESPACE = "relate-release"
DEFAULT_REPO = "relatedb/relate"
DEFAULT_OUT = ROOT / "testdata" / "stores"
GH_TIMEOUT_S = 300
CLI_TIMEOUT_S = 120
KILL_TIMEOUT_S = 60

# Release asset name per (system, machine); the release ships these five CLIs.
ASSETS = {
    ("Darwin", "arm64"): "relate-darwin-arm64",
    ("Darwin", "x86_64"): "relate-darwin-amd64",
    ("Linux", "x86_64"): "relate-linux-amd64",
    ("Linux", "aarch64"): "relate-linux-arm64",
    ("Windows", "AMD64"): "relate-windows-amd64.exe",
}

# Format generation per release (docs: the version registry in
# relate-storage/src/version.rs). G1: manifest 5/6, WAL 01, value_encoding
# 2/3. G2: manifest 9/10, WAL 03/04, value_encoding 4-6.
GENERATIONS = {"v1.7.0": "G2"}

# ---------------------------------------------------------------- corpus

SCHEMA = [
    "CREATE INDEX person_name FOR (n:Person) ON (n.name)",
    "CREATE VECTOR INDEX person_embedding FOR (n:Person) ON (n.embedding) "
    "OPTIONS {indexConfig: {`vector.dimensions`: 3, `vector.similarity_function`: 'cosine'}}",
    "CREATE FULLTEXT INDEX person_bio FOR (n:Person) ON EACH [n.bio]",
    "CREATE CONSTRAINT person_email_unique FOR (n:Person) REQUIRE n.email IS UNIQUE",
    "CREATE CONSTRAINT person_name_exists FOR (n:Person) REQUIRE n.name IS NOT NULL",
]

GRAPH = [
    "CREATE (n:Person:Scientist {name: 'Ada', email: 'ada@example.com', "
    "born: date('1815-12-10'), age: 36, score: 9.5, active: true, "
    "tags: ['math', 'computing'], meeting: datetime('1815-12-10T08:00:00+01:00'), "
    "tenure: duration('P1Y2M'), alarm: localtime('07:30:00'), "
    "home: point({x: 1.5, y: -2.25}), bio: 'first programmer', "
    "embedding: vector([0.5, 0.25, 1.0], 3, FLOAT32)})",
    "CREATE (n:Person {name: 'Charles', email: 'charles@example.com', "
    "born: date('1791-12-26'), age: 44, score: 8.25, active: false, "
    "tags: ['engines'], bio: 'difference engine', "
    "embedding: vector([0.1, 0.9, 0.0], 3, FLOAT32)})",
    "MATCH (a:Person {name: 'Ada'}), (c:Person {name: 'Charles'}) "
    "CREATE (a)-[r:KNOWS {since: 1833, weight: 0.75}]->(c)",
]

# Committed after the base checkpoint: the WAL tail of a killed store (and,
# in a clean store, the same statements published by the close checkpoint).
TAIL = [
    "CREATE INDEX tail_scratch FOR (n:Scratch) ON (n.k)",
    "DROP INDEX tail_scratch",
    "CREATE (t:Tail {x: 1, y: 2})",
    "MATCH (t:Tail) SET t.z = 3",
    "MATCH (t:Tail) REMOVE t.y",
    "MATCH (t:Tail) SET t:Extra:Marked",
    "MATCH (t:Tail) REMOVE t:Marked",
    "MATCH (t:Tail) CREATE (t)-[r:LINK {w: 1}]->(t)",
    "MATCH ()-[r:LINK]->() SET r.w = 2",
    "MATCH ()-[r:LINK]->() DELETE r",
    "MATCH (t:Tail) DELETE t",
    "CREATE (t:Tail {x: 10, z: 30})",
    "MATCH (p:Person {name: 'Charles'}) SET p.age = 45",
    "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
]

# The durability-mode stores carry a lighter tail on the same base.
LIGHT_TAIL = ["CREATE (t:Tail {x: 1, z: 3})", "CREATE (t:Tail {x: 2, z: 4})"]
# A vault names every node: its file name is the node's `name`.
VAULT_TAIL = ["CREATE (t:Tail {name: 'one', x: 1, z: 3})", "CREATE (t:Tail {name: 'two', x: 2, z: 4})"]

ONTOLOGY_DOC = {
    "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
    "id": "golden",
    "version": "1",
    "name": "Golden",
    "nodes": {
        "Person": {
            "label": "Person",
            "properties": {
                "id": {"type": "STRING", "key": True},
                "tags": {"type": "LIST<STRING>"},
            },
        }
    },
    "relationships": {
        "KNOWS": {
            "type": "KNOWS",
            "from": {"node": "Person"},
            "to": {"node": "Person"},
        }
    },
}
ONTOLOGY_SET = "CALL db.ontology.set($ontology)"
ONTOLOGY_BASE = ["CREATE (:Person {id: 'p1', tags: ['a']})"]
ONTOLOGY_TAIL = ["CREATE (:Person {id: 'p2', tags: ['b', 'c']})"]

# Every query projects strings, integers, booleans, lists of those or null,
# so the recorded jsonl compares without a float or temporal renderer.
CORE_QUERIES = {
    "persons": "MATCH (n:Person) RETURN n.name AS name, n.email AS email, n.age AS age, "
    "toString(n.score) AS score, n.active AS active, n.tags AS tags, "
    "toString(n.born) AS born, toString(n.meeting) AS meeting, "
    "toString(n.tenure) AS tenure, toString(n.alarm) AS alarm, "
    "toString(n.home) AS home, toString(n.embedding) AS embedding ORDER BY name",
    "knows": "MATCH (a)-[r:KNOWS]->(b) RETURN a.name AS a, b.name AS b, "
    "r.since AS since, toString(r.weight) AS weight",
    "labels": "MATCH (n) UNWIND labels(n) AS label RETURN label, count(*) AS c ORDER BY label",
    "tail": "MATCH (t:Tail) RETURN t.x AS x, t.z AS z ORDER BY x",
    "indexes": "SHOW INDEXES YIELD name, type WHERE name STARTS WITH 'person_' "
    "RETURN name, type ORDER BY name",
    "constraints": "SHOW CONSTRAINTS YIELD name, type RETURN name, type ORDER BY name",
    "email_lookup": "MATCH (n:Person {email: 'ada@example.com'}) RETURN n.name AS name",
    "fulltext": "CALL db.index.fulltext.queryNodes('person_bio', 'programmer') "
    "YIELD node RETURN node.name AS name",
}
ONTOLOGY_QUERIES = {
    "people": "MATCH (p:Person) RETURN p.id AS id, p.tags AS tags ORDER BY id",
    "document": "CALL db.ontology.get() YIELD ontology RETURN ontology CONTAINS 'id: golden' AS has_id",
}
LIGHT_QUERIES = {
    "tail": CORE_QUERIES["tail"],
    "labels": CORE_QUERIES["labels"],
}

# name, description, a store spec: file name inside the set, snapshot
# format, durability mode, the statements after the base, killed or not.
# `queries` names the query set; `base`/`tail` name statement lists.
STORES = [
    dict(name="parquet", path="parquet", fmt="parquet", durability="full", tail="full",
         killed=False, queries="core",
         what="Parquet directory; schema, graph and the full tail, published by the close checkpoint"),
    dict(name="json", path="json", fmt="json", durability="full", tail="full",
         killed=False, queries="core",
         what="JSON directory; the same content as `parquet`"),
    dict(name="bundle", path="bundle.rl", fmt="parquet", durability="full", tail="full",
         killed=False, queries="core",
         what="Single-file .rl bundle; the same content as `parquet`"),
    dict(name="markdown", path="markdown", fmt="markdown", durability="full", tail="vault",
         killed=False, queries="light",
         what="Markdown vault with a small Tail graph (no schema statements)"),
    dict(name="tail-full", path="tail-full", fmt="parquet", durability="full", tail="full",
         killed=True, queries="core",
         what="Parquet directory; base checkpointed, full tail left in the WAL (SIGKILL), durability full"),
    dict(name="tail-json", path="tail-json", fmt="json", durability="full", tail="full",
         killed=True, queries="core",
         what="JSON directory with the full tail left in the WAL (SIGKILL)"),
    dict(name="tail-bundle", path="tail-bundle.rl", fmt="parquet", durability="full", tail="full",
         killed=True, queries="core",
         what=".rl bundle with the full tail left in the WAL (SIGKILL)"),
    dict(name="tail-everysecond", path="tail-everysecond", fmt="parquet",
         durability="everysecond", tail="light", killed=True, queries="light",
         what="Parquet directory, durability everysecond, light tail left in the WAL (SIGKILL)"),
    dict(name="tail-snapshot", path="tail-snapshot", fmt="parquet",
         durability="snapshot", tail="light", killed=True, queries="light",
         what="Parquet directory, durability snapshot, light tail left in the WAL (SIGKILL)"),
    dict(name="ontology", path="ontology", fmt="parquet", durability="full", tail="ontology",
         killed=False, queries="ontology",
         what="Parquet directory with a stored ontology document, published by the close checkpoint"),
    dict(name="ontology-tail", path="ontology-tail", fmt="parquet", durability="full",
         tail="ontology", killed=True, queries="ontology",
         what="Parquet directory; the ontology set and a node left in the WAL (SIGKILL)"),
]

UUID_BASE = ["CREATE (:Ident {id: uuid('123e4567-e89b-12d3-a456-426614174000'), n: 1})"]
UUID_QUERIES = {"idents": "MATCH (n:Ident) RETURN toString(n.id) AS id, n.n AS n ORDER BY n"}

# The JSON codec stamps `value_encoding` by content: an ontology document is
# 5 and a uuid property is 6 (the default set's JSON stores hold neither, so
# they carry 4). One store each, produced by the same release.
JSON_MARKER_STORES = [
    dict(name="json-ontology", path="json-ontology", fmt="json", durability="full",
         tail="ontology", killed=False, queries="ontology",
         what="JSON directory with a stored ontology document (value_encoding 5)"),
    dict(name="json-uuid", path="json-uuid", fmt="json", durability="full",
         tail="uuid", killed=False, queries="uuid",
         what="JSON directory with a uuid property (value_encoding 6)"),
]
STORE_SETS = {"default": STORES, "json-markers": JSON_MARKER_STORES}

QUERY_SETS = {"core": CORE_QUERIES, "light": LIGHT_QUERIES, "ontology": ONTOLOGY_QUERIES,
              "uuid": UUID_QUERIES}
LONG_STATEMENT = "UNWIND range(1, 100000000000) AS x WITH x WHERE x < 0 RETURN count(*) AS c"
DONE_MARKER = "golden-tail-done"


class GoldenError(Exception):
    """A refusal the CLI reports on stderr with exit 1."""


# ---------------------------------------------------------- release fetch


def host_asset() -> str:
    key = (platform.system(), platform.machine())
    if key not in ASSETS:
        raise GoldenError(f"no release CLI asset for host platform {key}")
    return ASSETS[key]


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def download(repo: str, version: str, workdir: Path, asset: str) -> Path:
    names = [asset, "SHA256SUMS", "SHA256SUMS.sig"]
    cmd = ["gh", "release", "download", version, "-R", repo, "--dir", str(workdir)]
    for name in names:
        cmd += ["-p", name]
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=GH_TIMEOUT_S)
    except subprocess.TimeoutExpired as err:
        raise GoldenError(f"gh release download timed out after {GH_TIMEOUT_S}s") from err
    if proc.returncode != 0:
        raise GoldenError(f"gh release download failed: {proc.stderr.strip()}")
    return workdir / asset


def verify_release(workdir: Path, version: str, asset: str) -> str:
    """Verify the SSHSIG over SHA256SUMS, the version header inside it, and
    the binary's checksum; returns the binary's SHA256."""
    sums = workdir / "SHA256SUMS"
    allowed = workdir / "allowed_signers"
    allowed.write_text(f"{SIGNING_NAMESPACE} {SIGNING_KEY.read_text().strip()}\n")
    with sums.open("rb") as stdin:
        proc = subprocess.run(
            ["ssh-keygen", "-Y", "verify", "-f", str(allowed), "-I", SIGNING_NAMESPACE,
             "-n", SIGNING_NAMESPACE, "-s", str(workdir / "SHA256SUMS.sig")],
            stdin=stdin, capture_output=True, text=True, timeout=60,
        )
    if proc.returncode != 0:
        raise GoldenError(f"SHA256SUMS signature verification failed: {proc.stderr.strip()}")
    header = f"# relate-release-version: {version}"
    lines = sums.read_text().splitlines()
    if header not in lines:
        raise GoldenError(f"SHA256SUMS does not carry {header!r} (replayed manifest?)")
    wanted = None
    for line in lines:
        digest, _, name = line.partition("  ")
        if name == asset:
            wanted = digest
    if wanted is None:
        raise GoldenError(f"SHA256SUMS lists no {asset}")
    actual = sha256_file(workdir / asset)
    if actual != wanted:
        raise GoldenError(f"{asset}: sha256 {actual} does not match the signed manifest {wanted}")
    return actual


# ----------------------------------------------------------- CLI driving


def parse_reported_version(output: str) -> str:
    """The version a CLI's `--version` first line (`Relate v1.7.0`) names; an
    unrecognised first line is refused, never matched by substring."""
    lines = output.strip().splitlines()
    match = re.fullmatch(r"Relate v?(\S+)", lines[0].strip()) if lines else None
    if match is None:
        raise GoldenError(f"unrecognised --version output {output!r}")
    return match.group(1)


class Cli:
    """One released CLI, run with a scrubbed environment."""

    def __init__(self, binary: Path, home: Path):
        binary.chmod(0o755)
        self.binary = binary
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("RELATE_")}
        self.env.update(HOME=str(home), RELATE_TELEMETRY="0", DO_NOT_TRACK="1")

    def args(self, store: Path, fmt: str | None, durability: str | None, extra: list[str]) -> list[str]:
        cmd = [str(self.binary), "-d", str(store), "--mode", "jsonl"]
        if fmt:
            cmd += ["--snapshot-format", fmt]
        if durability:
            cmd += ["--durability-mode", durability]
        return cmd + extra

    def run(self, store: Path, statements: list[str], *, fmt: str | None = None,
            durability: str | None = None, extra: list[str] | None = None) -> str:
        cmd = self.args(store, fmt, durability, extra or []) + ["-c", ";\n".join(statements)]
        proc = subprocess.run(cmd, capture_output=True, text=True, env=self.env, timeout=CLI_TIMEOUT_S)
        if proc.returncode != 0:
            raise GoldenError(f"relate failed ({proc.returncode}) on {statements[:2]}: {proc.stderr.strip()}")
        return proc.stdout

    def run_then_kill(self, store: Path, statements: list[str], *, durability: str,
                      extra: list[str] | None = None) -> None:
        """Run the statements, then a long one, and SIGKILL once the marker
        row after the last statement is out: the commits are in the WAL and
        no close checkpoint ever runs."""
        script = ";\n".join(statements + [f"RETURN '{DONE_MARKER}' AS m", LONG_STATEMENT])
        cmd = self.args(store, None, durability, ["--checkpoint-interval-secs", "0"] + (extra or []))
        proc = subprocess.Popen(cmd + ["-c", script], stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, text=True, env=self.env)
        seen = False
        try:
            assert proc.stdout is not None
            for line in proc.stdout:
                if DONE_MARKER in line:
                    seen = True
                    break
        finally:
            proc.send_signal(signal.SIGKILL)
            proc.wait(timeout=KILL_TIMEOUT_S)
            proc.stdout.close()
        if not seen:
            raise GoldenError(f"the CLI exited before its tail committed: {statements[:1]}")

    def answers(self, store: Path, queries: dict[str, str], preview: str | None) -> dict[str, str]:
        extra = ["--read-only"] + (["--preview", preview] if preview else [])
        return {
            name: self.run(store, [query], extra=extra).strip()
            for name, query in queries.items()
        }

    def run_version(self) -> str:
        proc = subprocess.run([str(self.binary), "--version"], capture_output=True, text=True,
                              env=self.env, timeout=CLI_TIMEOUT_S)
        return parse_reported_version(proc.stdout)

    def info(self, store: Path) -> str:
        proc = subprocess.run([str(self.binary), "info", "--database", str(store), "--json"],
                              capture_output=True, text=True, env=self.env, timeout=CLI_TIMEOUT_S)
        if proc.returncode != 0:
            raise GoldenError(f"relate info failed: {proc.stderr.strip()}")
        return proc.stdout.strip()


def statements_for(spec: dict) -> tuple[list[str], list[str], list[str]]:
    """(base, tail, extra CLI args) of one store. The base is always
    published by a clean close; the tail either joins it (clean store) or is
    left in the WAL by a SIGKILL (killed store)."""
    kind = spec["tail"]
    if kind == "ontology":
        extra = ["--preview", "ontology", "--param", "ontology=" + json.dumps(
            json.dumps(ONTOLOGY_DOC, sort_keys=True, separators=(",", ":")))]
        tail = [ONTOLOGY_SET] + ONTOLOGY_TAIL
        if spec["killed"]:
            return ONTOLOGY_BASE, tail, extra
        return [], [ONTOLOGY_SET] + ONTOLOGY_BASE + ONTOLOGY_TAIL, extra
    if kind == "uuid":
        return [], UUID_BASE, []
    if kind == "vault":
        return [], VAULT_TAIL, []
    if kind == "full":
        return SCHEMA + GRAPH, TAIL, []
    if kind == "light":
        return SCHEMA + GRAPH, LIGHT_TAIL, []
    raise GoldenError(f"no statement plan for store {spec['name']} (tail {kind!r})")


def build_store(cli: Cli, spec: dict, store: Path) -> None:
    base, tail, extra = statements_for(spec)
    fmt, durability = spec["fmt"], spec["durability"]
    if spec["killed"]:
        cli.run(store, base, fmt=fmt, durability=durability, extra=extra)
        cli.run_then_kill(store, tail, durability=durability, extra=extra)
    else:
        cli.run(store, base + tail, fmt=fmt, durability=durability, extra=extra)


# ------------------------------------------------------------- recording


def tree_hashes(path: Path) -> dict[str, str]:
    """`/`-joined relative path -> sha256, for a directory store or (under the
    file's own name) a bundle."""
    if path.is_file():
        return {path.name: sha256_file(path)}
    out = {}
    for item in sorted(p for p in path.rglob("*") if p.is_file()):
        out[item.relative_to(path).as_posix()] = sha256_file(item)
    return out


def toml_str(value: str) -> str:
    return json.dumps(value)


def render(version: str, generation: str, release_sha: str, asset: str, stores: list[dict]) -> str:
    used = {entry["spec"]["queries"] for entry in stores}
    out = [
        f"# Golden store set produced by the released relate {version}.",
        "# Written by scripts/golden_stores.py; never regenerated in place.",
        "",
        "[set]",
        f"version = {toml_str(version)}",
        f"generation = {toml_str(generation)}",
        f"producer_asset = {toml_str(asset)}",
        f"producer_sha256 = {toml_str(release_sha)}",
        "",
    ]
    for qname, queries in QUERY_SETS.items():
        if qname not in used:
            continue
        out.append(f"[queries.{qname}]")
        for key, query in queries.items():
            out.append(f"{key} = {toml_str(query)}")
        out.append("")
    for store in stores:
        spec = store["spec"]
        out += [
            f"[stores.{spec['name']}]",
            f"path = {toml_str(spec['path'])}",
            f"kind = {toml_str('bundle' if spec['path'].endswith('.rl') else 'directory')}",
            f"format = {toml_str(spec['fmt'])}",
            f"durability = {toml_str(spec['durability'])}",
            f"wal_tail = {'true' if spec['killed'] else 'false'}",
            f"queries = {toml_str(spec['queries'])}",
            f"preview = {toml_str('ontology' if spec['queries'] == 'ontology' else '')}",
            f"contains = {toml_str(spec['what'])}",
            f"info = {toml_str(store['info'])}",
            "",
            f"[stores.{spec['name']}.files]",
        ]
        out += [f"{toml_str(name)} = {toml_str(digest)}" for name, digest in store["files"].items()]
        out += ["", f"[stores.{spec['name']}.answers]"]
        out += [f"{key} = {toml_str(answer)}" for key, answer in store["answers"].items()]
        out.append("")
    return "\n".join(out)


def publish(target: Path, built: Path, stores: list[dict], golden: str) -> None:
    """Build the whole set (record included) in a temp dir beside `target`
    and rename it into place, so a failure leaves no partial set."""
    target.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=f".{target.name}-", dir=target.parent))
    try:
        for entry in stores:
            src = built / entry["spec"]["path"]
            dst = staging / entry["spec"]["path"]
            if src.is_dir():
                shutil.copytree(src, dst)
            else:
                shutil.copy2(src, dst)
        (staging / "GOLDEN.toml").write_text(golden)
        staging.rename(target)
    except BaseException:
        shutil.rmtree(staging, ignore_errors=True)
        raise


def produce(args: argparse.Namespace) -> int:
    version = args.version
    generation = GENERATIONS.get(version)
    if generation is None:
        raise GoldenError(f"no format generation recorded for {version} (GENERATIONS)")
    set_stores = STORE_SETS[args.set]
    suffix = "" if args.set == "default" else f"-{args.set}"
    target = Path(args.out) / f"{version}{suffix}"
    if target.exists():
        raise GoldenError(f"{target} exists: a golden set is never regenerated in place")
    own_workdir = args.workdir is None
    workdir = Path(tempfile.mkdtemp(prefix="golden-")) if own_workdir else Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    if any(workdir.iterdir()):
        raise GoldenError(f"workdir {workdir} is not empty")
    try:
        asset = host_asset()
        binary = download(args.repo, version, workdir, asset)
        release_sha = verify_release(workdir, version, asset)
        (workdir / "home").mkdir()
        cli = Cli(binary, workdir / "home")
        reported = cli.run_version()
        if reported != version.removeprefix("v"):
            raise GoldenError(f"downloaded binary reports {reported!r}, expected {version}")
        built = workdir / "built"
        built.mkdir()
        for spec in set_stores:
            statements_for(spec)  # an unknown corpus fails here, typed, before any build
        stores = []
        for spec in set_stores:
            store = built / spec["path"]
            build_store(cli, spec, store)
            preview = "ontology" if spec["queries"] == "ontology" else None
            answers = cli.answers(store, QUERY_SETS[spec["queries"]], preview)
            stores.append(dict(spec=spec, answers=answers, info=cli.info(store)))
        for entry in stores:
            path = built / entry["spec"]["path"]
            entry["files"] = tree_hashes(path)
        check_answers_agree(stores)
        golden = render(version, generation, release_sha, asset, stores)
        tomllib.loads(golden)
        publish(target, built, stores, golden)
        print(f"produced {target} with {version} ({asset} sha256 {release_sha[:12]}...)")
        return 0
    finally:
        if own_workdir and not args.keep_workdir:
            shutil.rmtree(workdir, ignore_errors=True)


def check_answers_agree(stores: list[dict]) -> None:
    """Stores built to hold the same logical graph must answer alike, so a
    producer-side divergence fails here and not in the engine's test."""
    by_content: dict[tuple, dict] = {}
    for entry in stores:
        spec = entry["spec"]
        if spec["tail"] == "full":
            key = ("core",)
        elif spec["queries"] == "ontology":
            key = ("ontology",)
        else:
            continue
        first = by_content.setdefault(key, entry)
        if first["answers"] != entry["answers"]:
            raise GoldenError(f"{spec['name']} answers differ from {first['spec']['name']}")


def verify(args: argparse.Namespace) -> int:
    base = Path(args.version_dir)
    golden = tomllib.loads((base / "GOLDEN.toml").read_text())
    bad = 0
    for name, store in golden["stores"].items():
        actual = tree_hashes(base / store["path"])
        if actual != store["files"]:
            print(f"{name}: file hashes differ", file=sys.stderr)
            bad += 1
    if bad:
        remediation.emit(
            "golden stores",
            "a released binary's stores must stay readable: a changed golden file means a stored format moved.",
            "Restore compatibility: the engine must open the old store and read it back unchanged. Never regenerate a golden store to pass.",
            "an intended format change needs an ADR, a format marker bump and the human driver before any golden file is touched.",
        )
    return 1 if bad else 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("produce")
    p.add_argument("version")
    p.add_argument("--set", choices=sorted(STORE_SETS), default="default")
    p.add_argument("--out", default=str(DEFAULT_OUT))
    p.add_argument("--workdir")
    p.add_argument("--keep-workdir", action="store_true")
    p.add_argument("--repo", default=DEFAULT_REPO)
    v = sub.add_parser("verify")
    v.add_argument("version_dir")
    args = parser.parse_args(argv)
    try:
        return produce(args) if args.command == "produce" else verify(args)
    except GoldenError as err:
        print(f"golden_stores: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
