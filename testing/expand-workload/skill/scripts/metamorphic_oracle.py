#!/usr/bin/env python3
"""Metamorphic oracle for the nightly lane: run base and mutant, compare under the relation.

    metamorphic_oracle.py run    --relate BIN --seed S [S...] --count N --out report.jsonl
    metamorphic_oracle.py run    --relate BIN --seed S --id t04.3 --op limit-page   # reproduce
    metamorphic_oracle.py canary --relate BIN        # a wrong relation must be caught
    metamorphic_oracle.py triage report.jsonl --known known-divergences.txt

A divergence reproduces from (seed, query id, operator). Instances are derived
per index from the seed alone, so a count change never moves an id.
"""

import argparse
import contextlib
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List

import metamorphic_relations as rel

HERE = Path(__file__).resolve().parent
DATA = HERE.parents[1] / "metamorphic"
TIMEOUT_S = 60
PLACEHOLDER = re.compile(r"<<(\w+)>>")
ID_SHAPE = re.compile(r"^(?P<template>[A-Za-z]\w*)\.(?P<index>\d+)$")


class QueryError(Exception):
    pass


class CliEngine:
    """The relate CLI over a store built once from the fixture; one read-only statement per call.

    A separate contract from run_workload._run_cli on purpose: that one runs
    write-isolated workloads (`--json`, positional store); this one needs the
    store opened `--read-only` with `--jsonl` rows and typed `--param` binds.
    """

    def __init__(self, relate_bin, store):
        if not relate_bin:
            raise SystemExit("--relate: no relate binary given and none found on PATH")
        self.bin, self.store = relate_bin, store

    def _run(self, args):
        env = dict(os.environ, DO_NOT_TRACK="1")
        try:
            return subprocess.run(
                [self.bin, *args], capture_output=True, text=True, timeout=TIMEOUT_S, env=env
            )
        except subprocess.TimeoutExpired as e:
            raise QueryError(f"timeout after {TIMEOUT_S}s") from e

    @staticmethod
    def _failure(proc):
        text = (proc.stdout + proc.stderr).strip()
        first = text.splitlines()[0][:300] if text else "no output"
        return f"exit {proc.returncode}: {first}"

    def build(self, fixture_text):
        proc = self._run(["--jsonl", "-d", self.store, "-c", fixture_text])
        if proc.returncode != 0:
            raise RuntimeError(f"fixture load failed: {self._failure(proc)}")

    def run(self, query, params):
        args = ["--jsonl", "--read-only", "-d", self.store]
        for name, value in sorted(params.items()):
            args += ["--param", f"{name}={json.dumps(value)}"]
        proc = self._run([*args, "-c", query])
        if proc.returncode != 0:
            raise QueryError(self._failure(proc))
        rows = []
        for line in proc.stdout.splitlines():
            if not line.strip():
                continue
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError as e:
                raise QueryError(f"non-JSON output line {line[:120]!r}") from e
        return rows


@dataclass(frozen=True)
class Template:
    id: str
    query: str
    total_order: bool

    def __post_init__(self):
        rel.require_total_order(self.id, self.query, self.total_order)


@dataclass(frozen=True)
class Spec:
    vocab: Dict[str, list]
    templates: List[Template]


def load_spec(path=None):
    """Parse templates.json into typed templates, failing on an unknown placeholder or a total_order claim without ORDER BY."""
    raw = json.loads(Path(path or DATA / "templates.json").read_text())
    vocab = raw["vocab"]
    templates = []
    for t in raw["templates"]:
        unknown = [n for n in PLACEHOLDER.findall(t["query"]) if n not in vocab]
        if unknown:
            raise ValueError(f"template {t['id']}: placeholders {unknown} not in vocab")
        total_order = t.get("total_order", False)
        if not isinstance(total_order, bool):
            raise ValueError(f"template {t['id']}: total_order must be a JSON boolean, got {total_order!r}")
        templates.append(Template(t["id"], t["query"], total_order))
    return Spec(vocab, templates)


def list_lines(path):
    """The data lines of a checked-in list file: stripped, blanks and `#` comments skipped."""
    lines = (l.strip() for l in Path(path).read_text().splitlines())
    return [l for l in lines if l and not l.startswith("#")]


def _rng(seed, index):
    digest = hashlib.sha256(f"{seed}:{index}".encode()).hexdigest()
    return random.Random(int(digest[:16], 16))


def instance(spec, seed, index):
    """The seed query at `index` for `seed`; a pure function of (spec, seed, index)."""
    rng = _rng(seed, index)
    tmpl = rng.choice(spec.templates)
    query = PLACEHOLDER.sub(lambda m: str(rng.choice(spec.vocab[m.group(1)])), tmpl.query)
    return rel.Instance(tmpl.id, index, query, {}, tmpl.total_order)


def instance_for_id(spec, seed, instance_id):
    m = ID_SHAPE.match(instance_id)
    if not m:
        raise SystemExit(f"--id {instance_id!r}: expected TEMPLATE.INDEX, e.g. t04.3")
    inst = instance(spec, seed, int(m["index"]))
    if inst.id != instance_id:
        raise SystemExit(f"seed {seed} does not generate id {instance_id} (it generates {inst.id})")
    return inst


def check_plan(engine, inst, op, plan, seed):
    """Run a planned pair; the divergence record, or None when the relation holds."""
    record = {
        "seed": seed, "id": inst.id, "template": inst.template, "operator": op,
        "base_query": plan.base.query, "mutant_query": plan.mutant.query,
        "mutant_params": plan.mutant.params,
        "kind": None, "detail": None, "failed_role": None, "failed_query": None,
    }
    rows = {}
    for role, stmt, error_kind in plan.statements():
        try:
            rows[role] = engine.run(stmt.query, stmt.params)
        except QueryError as e:
            record.update(kind=error_kind, detail=str(e), failed_role=role, failed_query=stmt.query)
            return record
    detail = plan.check(rows)
    if detail is None:
        return None
    record.update(kind="mismatch", detail=detail)
    return record


def run_seed(engine, seed, instances, relations):
    """(pairs checked per operator, divergences) over the given instances and relations."""
    checked, divergences = Counter(), []
    for inst in instances:
        for op, relation in relations.items():
            plan = relation(inst)
            if plan is None:
                continue
            checked[op] += 1
            divergence = check_plan(engine, inst, op, plan, seed)
            if divergence is not None:
                divergences.append(divergence)
    return checked, divergences


def fingerprint(record):
    return f"{record['template']}|{record['operator']}|{record['kind']}"


def read_known(path):
    return set(list_lines(path))


@contextlib.contextmanager
def engine_in_tempdir(relate_bin, prefix):
    workdir = tempfile.mkdtemp(prefix=prefix)
    try:
        engine = CliEngine(relate_bin, str(Path(workdir) / "store"))
        engine.build((DATA / "fixture.cypher").read_text())
        yield engine
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


def cmd_run(args):
    spec = load_spec()
    relations = {args.op: rel.RELATIONS[args.op]} if args.op else rel.RELATIONS
    with engine_in_tempdir(args.relate, "metamorphic-") as engine:
        total, divergences = Counter(), []
        for seed in args.seed:
            if args.id:
                instances = [instance_for_id(spec, seed, args.id)]
            else:
                instances = [instance(spec, seed, i) for i in range(args.count)]
            checked, found = run_seed(engine, seed, instances, relations)
            total.update(checked)
            divergences += found
            print(
                f"seed {seed}: {sum(checked.values())} pairs checked, {len(found)} divergences",
                file=sys.stderr,
            )
        with open(args.out, "w") as f:
            for d in divergences:
                f.write(json.dumps(d) + "\n")
    print(f"pairs per operator: {dict(total)}")
    if not args.id:
        for op in relations:
            if total[op] == 0:
                print(f"WARNING: relation {op} applied to no seed query; its coverage is lost")
    print(f"{sum(total.values())} pairs, {len(divergences)} divergences -> {args.out}")
    return 0


def cmd_canary(args):
    """A deliberately wrong relation must produce a divergence, or the oracle is blind."""
    spec = load_spec()
    with engine_in_tempdir(args.relate, "metamorphic-canary-") as engine:
        _, found = run_seed(
            engine, 1, [instance(spec, 1, i) for i in range(40)], {"distinct": rel.wrong_distinct}
        )
    if not found:
        print("canary FAILED: the sabotaged relation produced no divergence", file=sys.stderr)
        return 1
    print(f"canary ok: sabotaged relation caught on {len(found)} pairs")
    return 0


def cmd_triage(args):
    known = read_known(args.known) if args.known else set()
    new = [d for d in map(json.loads, list_lines(args.report)) if fingerprint(d) not in known]
    for d in new:
        print(
            f"NEW {fingerprint(d)} seed={d['seed']} id={d['id']}: {d['detail'][:160]}\n"
            f"  reproduce: metamorphic_oracle.py run --seed {d['seed']} --id {d['id']} --op {d['operator']}"
        )
    print(f"{len(new)} divergences not in the known list")
    return 1 if new else 0


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--relate", default=shutil.which("relate"), help="relate CLI binary")
    r.add_argument("--seed", type=int, nargs="+", required=True)
    r.add_argument("--count", type=int, default=60, help="seed queries per seed")
    r.add_argument("--id", help="reproduce one query id, TEMPLATE.INDEX (needs one --seed)")
    r.add_argument("--op", choices=list(rel.RELATIONS), help="restrict to one operator")
    r.add_argument("--out", default="divergences.jsonl")
    r.set_defaults(func=cmd_run)
    c = sub.add_parser("canary")
    c.add_argument("--relate", default=shutil.which("relate"))
    c.set_defaults(func=cmd_canary)
    t = sub.add_parser("triage")
    t.add_argument("report")
    t.add_argument("--known")
    t.set_defaults(func=cmd_triage)
    args = ap.parse_args(argv)
    if args.cmd == "run" and args.id:
        if len(args.seed) != 1:
            ap.error("--id needs exactly one --seed")
        if not ID_SHAPE.match(args.id):
            ap.error(f"--id {args.id!r}: expected TEMPLATE.INDEX, e.g. t04.3")
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
