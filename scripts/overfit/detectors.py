"""Overfit pre-pass detectors D1-D4 and D7: small pure functions over one
scanned file. Each returns a list of Hit(offset, kind, excerpt-source); the
driver in prepass.py turns hits into candidates. D5 and D6 (shape
detectors) live in detectors_shape.py. Stdlib only."""

import re
from dataclasses import dataclass

from rustscan import Scan, match_close


@dataclass(frozen=True)
class Hit:
    off: int
    kind: str
    sym: str = ""  # explicit symbol (shape detectors); empty: enclosing item


_D1 = re.compile(r"(?<![A-Za-z])(ldbc|sf0|pokec|graph_benchmark|snb|fraud)(?![A-Za-z])", re.I)
_D2 = re.compile(r"fast[_ ]?path|(?<!st)(?<!w)rung|speciali[sz]\w*|fused|shortcut", re.I)
_D3 = re.compile(r"\b(PropCmp|BatchPred)\b")
_NUM_TYPE = re.compile(r"(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64)")
_CONST = re.compile(r"\b(const|static)\s+(?:mut\s+)?([A-Za-z_]\w*)\s*:\s*([^=;]+?)\s*=\s*([^;]*);", re.S)
_LIT = r"(?<![\w.])(\d[\d_]*\d)(?:_?(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize))?(?![\w.])"
_CMP_R = re.compile(r"(<=|>=|==|!=|(?<![<>=!\-])<(?![<=\-])|(?<![\-=>])>(?![>=]))\s*" + _LIT)
_CMP_L = re.compile(_LIT + r"\s*(<=|>=|==|!=|(?<![<>=!\-])<(?![<=\-])|(?<![\-=>])>(?![>=]))")
_ASSERT = re.compile(r"\b(?:debug_)?assert(?:_eq|_ne)?!\s*\(")
_SIZE_PIN = re.compile(r"\b(?:size_of|align_of)(?:_val)?\s*::\s*<")
_BOUND = re.compile(r"(?:<=?|>=?|==)\s*\d|\d\s*(?:<=?|>=?|==)")


def _regex_hits(sc: Scan, rx: re.Pattern, kind_of, text: str = None):
    t = sc.raw if text is None else text
    return [Hit(m.start(), kind_of(m)) for m in rx.finditer(t) if not any(a <= m.start() < b for a, b in sc.test_spans)]


def d1_bench_names(sc: Scan) -> list:
    """Benchmark / dataset vocabulary, in code or comments."""
    return _regex_hits(sc, _D1, lambda m: m.group(1).lower())


def d2_rung_vocabulary(sc: Scan) -> list:
    """Fast-path / rung / specialisation vocabulary, in code or comments."""
    def kind(m):
        w = m.group(0).lower()
        if w.startswith("fast"):
            return "fast-path"
        return "specialise" if w.startswith("speciali") else w
    return _regex_hits(sc, _D2, kind)


def d3_predicate_subsets(sc: Scan) -> list:
    """The predicate-subset types the bytecode rule retired."""
    return _regex_hits(sc, _D3, lambda m: m.group(1), sc.masked)


def _const_spans(sc: Scan):
    return [(it.start, it.end) for it in sc.items if it.kind in ("const", "static")]


def d4_numeric_consts(sc: Scan) -> list:
    """`const`/`static` items of a numeric type with a digit in the value."""
    out = []
    for m in _CONST.finditer(sc.masked):
        ty, val = m.group(3).strip(), m.group(4)
        if _NUM_TYPE.fullmatch(ty) and re.search(r"\d", val):
            out.append(Hit(m.start(), "numeric-const"))
    return out


def d4_threshold_comparisons(sc: Scan) -> list:
    """Comparisons against a 2+ digit integer literal outside const items."""
    spans = _const_spans(sc)
    seen, out = set(), []
    for rx, grp in ((_CMP_R, 2), (_CMP_L, 1)):
        for m in rx.finditer(sc.masked):
            at = m.start(grp)
            if any(a <= at < b for a, b in spans) or at in seen:
                continue
            if rx is _CMP_L and sc.masked[: m.start(grp)].rstrip()[-1:] == "<":
                continue  # `Foo<32>`: a const generic, not a comparison
            # a const generic (`Foo<32>`) is not a comparison
            tail = sc.masked[m.end(grp) : m.end(grp) + 4].lstrip()
            if rx is _CMP_R and m.group(1) == "<" and tail[:1] in (">", ","):
                continue
            seen.add(at)
            out.append(Hit(at, "threshold-literal"))
    return sorted(out, key=lambda h: h.off)


def d7_size_pins(sc: Scan) -> list:
    """`size_of::<T>() == N`-style pins and `assert!(.. < N)` bounds."""
    out, spans = [], []
    for m in _ASSERT.finditer(sc.masked):
        end = match_close(sc.masked, m.end() - 1)
        args = sc.masked[m.end() : end - 1]
        if _SIZE_PIN.search(args) and re.search(r"\d", args):
            out.append(Hit(m.start(), "size-of-assert"))
            spans.append((m.start(), end))
        elif m.group(0).startswith(("assert!", "debug_assert!")) and _BOUND.search(args) and re.search(r"\d{2,}", args):
            out.append(Hit(m.start(), "assert-bound"))
            spans.append((m.start(), end))
    cmp_rx = r"\b(?:size_of|align_of)(?:_val)?\s*::\s*<[^;{}]*?>\s*\(\s*\)\s*(?:==|!=|<=|>=|<|>)\s*\d+"
    for m in re.finditer(cmp_rx, sc.masked):
        if not any(a <= m.start() < b for a, b in spans):
            out.append(Hit(m.start(), "size-of-compare"))
    return sorted(out, key=lambda h: h.off)
