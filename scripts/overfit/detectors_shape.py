"""Shape detectors: D5 (fixed key sets, the `Payload::Triple` signature)
and D6 (single-constructor enum variants with named fields)."""

import re

from detectors import Hit
from rustscan import Scan, enclosing, match_close, split_top

_ARRAY = re.compile(
    r"\b(?:const|static)\s+([A-Za-z_]\w*)\s*:\s*\[\s*&\s*(?:'static\s+)?str\s*;\s*[^\]]+?\]\s*=\s*\["
)
_IDENT = re.compile(r"[A-Za-z_]\w*")


def _file_literals(sc: Scan) -> set:
    """The file's string literals, case-folded: the key matcher folds the
    identifier side, so both sides compare folded."""
    return {s.lower() for _, s in sc.strings}


def _array_keys(sc: Scan, open_at: int, close_at: int, literals: set) -> list:
    """Keys of a `[&str; N]` initializer: its string literals, else the
    elements' identifiers matched (case-folded) against the file's literals."""
    lits = [s.lower() for o, s in sc.strings if open_at <= o < close_at]
    if lits:
        return lits
    keys = []
    for el in split_top(sc.masked[open_at + 1 : close_at - 1]):
        for tok in _IDENT.findall(el):
            if tok.lower() in literals:
                keys.append(tok.lower())
                break
    return keys


def d5_key_sets(sc: Scan) -> list:
    """Const `[&str; N]` key arrays (N >= 2) and enum variants / structs
    whose named fields equal such an array's keys, or equal whole string
    literals of the same file."""
    literals = _file_literals(sc)
    out, twinned = [], set()
    arrays = []
    for m in _ARRAY.finditer(sc.masked):
        open_at = m.end() - 1
        close_at = match_close(sc.masked, open_at)
        if len(split_top(sc.masked[open_at + 1 : close_at - 1])) < 2:
            continue
        arrays.append((m.start(), _array_keys(sc, open_at, close_at, literals)))
    shapes = [it for it in sc.items if it.kind in ("variant", "struct") and len(it.fields) >= 2]
    for start, keys in arrays:
        twins = [it for it in shapes if keys and {f.lower() for f in it.fields} == set(keys)]
        kind = "const-key-array" + ("+field-twin" if twins else "")
        out.append(Hit(start, kind))
        for it in twins:
            twinned.add(it.start)
            out.append(Hit(it.start, "fields-equal-key-array", it.symbol))
    for it in shapes:
        if it.start not in twinned and all(f.lower() in literals for f in it.fields):
            out.append(Hit(it.start, "fields-equal-string-literals", it.symbol))
    return out


def named_field_variants(sc: Scan) -> list:
    """(enum, variant, item) for every named-field variant of the file."""
    out = []
    for it in sc.items:
        if it.kind == "variant" and it.fields and it.parent >= 0:
            out.append((sc.items[it.parent].name, it.name, it))
    return out


_CTOR = re.compile(r"\b([A-Za-z_]\w*)::([A-Za-z_]\w*)\s*\{")
_PATTERN_AFTER = re.compile(r"[)\]\s,]*(?:=>|\|(?!\|)|if\b|=(?![=>]))")


def _is_pattern(masked: str, open_at: int) -> bool:
    close = match_close(masked, open_at)
    inner = masked[open_at + 1 : close - 1]
    if re.search(r"(?:^|,)\s*\.\.\s*(?:,|$)", inner) or re.search(r"\b(?:ref|mut)\s+\w", inner):
        return True
    return bool(_PATTERN_AFTER.match(masked[close : close + 60]))


def constructions(sc: Scan, targets: set) -> list:
    """(enum, variant, off) for each non-pattern `Enum::Variant {` of a
    targeted (enum, variant); `Self::V {` resolves via the enclosing impl."""
    out = []
    for m in _CTOR.finditer(sc.masked):
        enum, var = m.group(1), m.group(2)
        if enum == "Self":
            best = None
            for it in sc.items:
                if it.kind == "impl" and it.start <= m.start() < it.end and (best is None or it.start >= best.start):
                    best = it
            if best is None:
                continue
            enum = best.name
        if (enum, var) not in targets:
            continue
        if _is_pattern(sc.masked, m.end() - 1):
            continue
        out.append((enum, var, m.start()))
    return out
