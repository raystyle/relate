#!/usr/bin/env python3
"""Classify a relate.h diff as additive or breaking (ADR-0960).

The C header `surfaces/relate-ffi/include/relate.h` is the contract every
client wraps. This script reads two versions of it (the merge base and the
head), reduces each to a table of declarations, and compares the tables:

  - function prototypes: removed or changed return/parameter types = breaking
    (parameter names are not part of the ABI and are ignored)
  - enums: a removed member or a changed value = breaking; a new member = additive
  - structs and unions: any field change = breaking (layout), including appended
    fields; opaque pointer typedefs are plain typedefs and compare by text
  - typedefs and `#define` constants: removed or changed = breaking
  - anything new = additive

Exit 0 when the diff is additive or empty, 1 when breaking, 2 on usage or
parse errors. Run: python3 scripts/check_c_abi.py --base origin/main
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import remediation
from pathlib import Path

HEADER = "surfaces/relate-ffi/include/relate.h"


class ParseError(Exception):
    """The header holds a top-level shape the checker does not model."""


Shape = str | tuple[tuple[str, int], ...]
Key = tuple[str, str]


def strip_noise(text: str) -> str:
    return re.sub(r"//[^\n]*", " ", re.sub(r"/\*.*?\*/", " ", text, flags=re.S))


def collapse(s: str) -> str:
    s = re.sub(r"\s+", " ", s).strip()
    return re.sub(r"\s*([*,(){};])\s*", r"\1", s)


# Words that are part of a type, never a parameter name.
TYPE_WORDS = frozenset({"const", "volatile", "struct", "enum", "union", "unsigned", "signed",
                        "long", "short", "int", "char", "float", "double", "void"})


def drop_param_name(param: str) -> str:
    """`const char *uri` -> `const char*`. The trailing identifier is a
    name unless it is a type word, or only type words precede it
    (`unsigned int`, a bare `relate_status`)."""
    m = re.match(r"^(.*?)([A-Za-z_]\w*)$", param.strip(), flags=re.S)
    if m:
        head, last = m.groups()
        typed = head.rstrip().endswith("*") or any(w not in TYPE_WORDS for w in re.findall(r"[A-Za-z_]\w*", head))
        if last not in TYPE_WORDS and typed:
            return collapse(head)
    return collapse(param)


def normalize_prototype(decl: str) -> tuple[str, str]:
    m = re.match(r"^(.*?)\b([A-Za-z_]\w*)\s*\((.*)\)$", decl.strip(), flags=re.S)
    if not m:
        raise ParseError(f"unrecognised declaration: {decl!r}")
    ret, name, params = m.groups()
    plist = [drop_param_name(p) for p in params.split(",")] if params.strip() else []
    return name, f"{collapse(ret)} ({','.join(plist)})"


def parse_enum_body(body: str) -> tuple[tuple[str, int], ...]:
    members: list[tuple[str, int]] = []
    nxt = 0
    for item in (i.strip() for i in body.split(",")):
        if not item:
            continue
        name, _, val = (p.strip() for p in item.partition("="))
        if val:
            try:
                nxt = int(val, 0)
            except ValueError as e:
                raise ParseError(f"enum value is not an integer literal: {item!r}") from e
        members.append((name, nxt))
        nxt += 1
    return tuple(members)


def split_top_level(text: str) -> list[str]:
    """Split on `;` at brace depth 0, keeping the braces inside each unit."""
    units, depth, cur = [], 0, []
    for ch in text:
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        if ch == ";" and depth == 0:
            units.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    tail = "".join(cur).strip()
    if tail:
        units.append(tail)
    return units


MODELLED_CONDITIONALS = frozenset({("ifndef", "RELATE_H"), ("ifdef", "__cplusplus")})


def put(table: dict[Key, Shape], key: Key, shape: Shape) -> None:
    if key in table:
        raise ParseError(f"{key[0]} {key[1]} is declared twice")
    table[key] = shape


def parse(text: str) -> dict[Key, Shape]:
    """The declaration table of one header: (kind, name) -> shape."""
    clean = strip_noise(text)
    # Conditional compilation can hide a declaration from the line-based
    # reduction; only the include guard and the C++ guard are modelled.
    for m in re.finditer(r"^[ \t]*#[ \t]*(if\w*|elif|else)\b(.*)$", clean, flags=re.M):
        if (m.group(1), m.group(2).strip()) not in MODELLED_CONDITIONALS:
            raise ParseError(f"conditional compilation is not modelled: #{m.group(1)} {m.group(2).strip()}")
    table: dict[Key, Shape] = {}
    for m in re.finditer(r"^[ \t]*#[ \t]*define[ \t]+(\w+)(?:[ \t]+(.*))?$", clean, flags=re.M):
        put(table, ("define", m.group(1)), collapse(m.group(2) or ""))
    body = "\n".join(l for l in clean.splitlines() if not l.lstrip().startswith("#"))
    # `extern "C" {` opens the only block that wraps the declarations; its
    # closer is the last `}` left once the preprocessor lines are gone.
    body = re.sub(r'extern\s+"C"\s*\{', " ", body)
    body = re.sub(r"\}\s*$", " ", body.strip())
    for unit in (u.strip() for u in split_top_level(body)):
        if not unit:
            continue
        m = re.match(r"^(typedef\s+)?(enum|struct|union)\s*(\w*)\s*\{(.*)\}\s*(\w*)$", unit, flags=re.S)
        if m:
            _, kw, tag, inner, alias = m.groups()
            name = alias or tag
            if not name:
                raise ParseError(f"anonymous {kw} with no typedef name")
            if kw == "enum":
                put(table, ("enum", name), parse_enum_body(inner))
            else:
                put(table, (kw, name), ";".join(collapse(f) for f in inner.split(";") if f.strip()))
        elif unit.startswith("typedef"):
            m = re.match(r"^typedef\s+(.*?)(\w+)$", unit, flags=re.S)
            if not m:
                raise ParseError(f"unrecognised typedef: {unit!r}")
            put(table, ("typedef", m.group(2)), collapse(m.group(1)))
        else:
            name, sig = normalize_prototype(unit)
            put(table, ("fn", name), sig)
    return table


def diff_decl(key: Key, old: Shape, new: Shape) -> tuple[list[str], list[str]]:
    kind, name = key
    if old == new:
        return [], []
    if kind != "enum":
        return [f"changed: {kind} {name}: '{old}' -> '{new}'"], []
    assert not isinstance(old, str) and not isinstance(new, str)
    old_m, new_m = dict(old), dict(new)
    breaking = [f"removed enum member: {name}::{m}" for m in old_m if m not in new_m]
    breaking += [
        f"changed enum value: {name}::{m} {v} -> {new_m[m]}"
        for m, v in old_m.items()
        if m in new_m and new_m[m] != v
    ]
    return breaking, [f"added enum member: {name}::{m}" for m in new_m if m not in old_m]


def classify(old: str, new: str) -> tuple[list[str], list[str]]:
    """Return (breaking, additive) human-readable findings."""
    a, b = parse(old), parse(new)
    breaking: list[str] = []
    additive: list[str] = []
    for key in {**a, **b}:
        label = f"{key[0]} {key[1]}"
        if key not in b:
            breaking.append(f"removed: {label}")
        elif key not in a:
            additive.append(f"added: {label}")
        else:
            br, ad = diff_decl(key, a[key], b[key])
            breaking += br
            additive += ad
    return breaking, additive


def read_base(ref: str, path: str) -> str:
    """The header at the merge base of `ref` and HEAD. A ref that does not resolve is an error; a path
    absent from a resolvable ref is an empty contract (everything additive)."""
    if subprocess.run(["git", "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}"], capture_output=True).returncode != 0:
        raise ParseError(f"base ref {ref!r} does not resolve (fetch it first)")
    # The merge base, never the ref's tip: a head behind its base would
    # otherwise be blamed for every symbol the base added since the fork.
    merge_base = subprocess.run(["git", "merge-base", ref, "HEAD"], capture_output=True, text=True)
    if merge_base.returncode != 0:
        raise ParseError(f"no merge base between {ref!r} and HEAD: {merge_base.stderr.strip()}")
    fork = merge_base.stdout.strip()
    if subprocess.run(["git", "cat-file", "-e", f"{fork}:{path}"], capture_output=True).returncode != 0:
        return ""
    return subprocess.run(["git", "show", f"{fork}:{path}"], capture_output=True, text=True, check=True).stdout


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--base", default="origin/main", help="git ref holding the old header (default origin/main)")
    args = ap.parse_args(argv)
    try:
        old = read_base(args.base, HEADER)
        new = Path(HEADER).read_text()
        breaking, additive = classify(old, new)
    except Exception as e:  # any failure to reach a verdict is exit 2, never the waivable exit 1
        print(f"check_c_abi: {type(e).__name__}: {e}", file=sys.stderr)
        return 2
    for line in additive:
        print(f"additive  {line}")
    for line in breaking:
        print(f"BREAKING  {line}")
    if breaking:
        print(f"check_c_abi: {len(breaking)} breaking change(s) to the C ABI", file=sys.stderr)
        remediation.emit(
            "C ABI header diff",
            "ADR-0960 and AGENTS.md rule 2: the C ABI is the one contract every client wraps; a breaking header change breaks all of them.",
            "Keep the old symbol or signature and add the new one beside it (additive changes pass).",
            "the break is intended: escalate to the human driver, name it in the PR body and the governing ADR; a maintainer applies the `api-break-approved` label (not yours to apply).",
        )
        return 1
    print("check_c_abi: additive or unchanged")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
