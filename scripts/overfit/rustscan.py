"""A small, deterministic Rust source scanner shared by the overfit tools.

Not a parser: it blanks comments and string/char literals (same length, so
offsets and line numbers hold), finds item headers and their spans by brace
matching, and names the item enclosing an offset. Good enough to attribute a
textual hit to `Type::fn`, `CONST`, `Enum::Variant` — the symbol part of a
candidate id — and to exclude inline `#[cfg(test)]` modules. Stdlib only.
"""

import bisect
import re
from dataclasses import dataclass, field

_RAW = re.compile(r'b?r(#*)"')
_ITEM = re.compile(
    r"^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?"
    r'(?:(?:default|const|unsafe|async|extern(?:[ \t]+"[^"]*")?)[ \t]+)*'
    r"(fn|struct|enum|trait|impl|mod|const|static|union|type)\b",
    re.M,
)
_IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_ATTR = re.compile(r"\s*#!?\[")
_CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
_PAIRS = {"(": ")", "[": "]", "{": "}"}


@dataclass
class Item:
    kind: str  # fn struct enum trait impl mod const static union type variant
    name: str  # bare name; for impl the implemented type
    start: int  # offset of the header's first non-blank char
    end: int  # exclusive end of the item
    body: int  # offset of the opening `{` (-1 when none)
    symbol: str = ""  # qualified display symbol, filled by `scan`
    parent: int = -1  # index of the enclosing item
    fields: tuple = ()  # named fields (struct, variant)


@dataclass
class Scan:
    raw: str
    masked: str  # comments/strings blanked, test modules blanked
    strings: list  # (offset, text) of every string literal outside test code
    items: list = field(default_factory=list)
    line_starts: list = field(default_factory=list)
    test_mods: list = field(default_factory=list)  # `#[cfg(test)] mod x;` names
    test_spans: list = field(default_factory=list)  # (start, end) of blanked test items

    def line_of(self, off: int) -> int:
        return bisect.bisect_right(self.line_starts, off)

    def line_text(self, off: int) -> str:
        s = self.raw.rfind("\n", 0, off) + 1
        e = self.raw.find("\n", off)
        return self.raw[s : e if e >= 0 else len(self.raw)]


def mask(src: str):
    """Return (masked, strings): comments and literal contents blanked."""
    out = list(src)
    strings = []
    i, n = 0, len(src)

    def blank(a, b):
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = src[i]
        if c == "/" and src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif c == "/" and src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth += 1
                    j += 2
                elif src.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            blank(i, j)
            i = j
        else:
            m = _RAW.match(src, i) if c in "rb" and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")) else None
            if m:
                close = '"' + m.group(1)
                j = src.find(close, m.end())
                j = n if j < 0 else j
                strings.append((i, src[m.end() : j]))
                blank(m.end(), j)
                i = j + len(close)
            elif c == '"' or (c == "b" and src.startswith('b"', i) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_"))):
                st = i + (2 if c == "b" else 1)
                j = st
                while j < n and src[j] != '"':
                    j += 2 if src[j] == "\\" else 1
                strings.append((i, src[st:j]))
                blank(st, j)
                i = j + 1
            elif c == "'":
                m2 = re.match(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\\'\n])'", src[i : i + 14])
                if m2:
                    blank(i + 1, i + m2.end() - 1)
                    i += m2.end()
                else:
                    i += 1  # a lifetime
            else:
                i += 1
    return "".join(out), strings


def match_close(masked: str, open_at: int) -> int:
    """Offset just past the bracket matching the opener at `open_at`."""
    stack = []
    n = len(masked)
    i = open_at
    while i < n:
        c = masked[i]
        if c in _PAIRS:
            stack.append(_PAIRS[c])
        elif c in ")]}":
            if stack and stack[-1] == c:
                stack.pop()
                if not stack:
                    return i + 1
        i += 1
    return n


def split_top(text: str) -> list:
    """Split on commas at bracket depth 0 (angle brackets tracked too)."""
    parts, depth, cur = [], 0, []
    prev = ""
    for ch in text:
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif ch == "<":
            depth += 1
        elif ch == ">" and prev != "-" and prev != "=":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
        prev = ch
    parts.append("".join(cur))
    return [p for p in parts if p.strip()]


def _blank_test_modules(masked: str) -> tuple:
    out = masked
    pos = 0
    names, spans = [], []
    while True:
        m = _CFG_TEST.search(out, pos)
        if not m:
            return out, names, spans
        k = m.end()
        while True:  # further attributes between the cfg and the item
            a = _ATTR.match(out, k)
            if not a:
                break
            k = match_close(out, out.index("[", a.start())) 
        hm = re.compile(r"\s*(?:pub(?:\([^)]*\))?\s+)?(mod|fn|impl|const|static)\b").match(out, k)
        if not hm:
            pos = m.end()
            continue
        end, body = _item_end(out, hm.end(), hm.group(1))
        if hm.group(1) == "mod" and body < 0:
            nm = _IDENT.search(out, hm.end())
            names.append(nm.group(0))
        spans.append((m.start(), end))
        blank = "".join("\n" if ch == "\n" else " " for ch in out[m.start() : end])
        out = out[: m.start()] + blank + out[end:]
        pos = end


def _item_end(masked: str, i: int, kind: str):
    """(end, body_open) for an item whose keyword ends at `i`."""
    n = len(masked)
    depth = 0
    semi_only = kind in ("const", "static", "type")
    while i < n:
        c = masked[i]
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
        elif depth == 0 and c == ";":
            return i + 1, -1
        elif depth == 0 and c == "{" and not semi_only:
            return match_close(masked, i), i
        elif depth == 0 and c == "{" and semi_only:
            i = match_close(masked, i)
            continue
        i += 1
    return n, -1


def _impl_name(header: str) -> str:
    h = header.strip()
    if h.startswith("<"):  # drop leading generics
        d = 0
        for k, ch in enumerate(h):
            d += ch == "<"
            d -= ch == ">"
            if d == 0:
                h = h[k + 1 :]
                break
    h = re.split(r"\bwhere\b", h)[0]
    if re.search(r"\bfor\b", h):
        h = re.split(r"\bfor\b", h, maxsplit=1)[1]
    h = h.strip().lstrip("&").strip()
    h = re.sub(r"^(?:mut|dyn)\s+", "", h)
    m = re.match(r"(?:[A-Za-z_]\w*::)*([A-Za-z_]\w*)", h)
    return m.group(1) if m else "?"


def _field_names(body: str) -> tuple:
    names = []
    for part in split_top(body):
        p = re.sub(r"#\s*\[[^\]]*\]", "", part).strip()
        p = re.sub(r"^pub(?:\([^)]*\))?\s+", "", p)
        m = re.match(r"([A-Za-z_]\w*)\s*:", p)
        if m:
            names.append(m.group(1))
    return tuple(names)


def _variants(masked: str, body: int, end: int):
    inner_start = body + 1
    inner = masked[inner_start : end - 1]
    off = 0
    for part in split_top(inner):
        idx = inner.find(part, off)
        off = idx + len(part)
        t = re.sub(r"#\s*\[[^\]]*\]", lambda m: " " * len(m.group(0)), part)
        m = re.match(r"\s*([A-Za-z_]\w*)", t)
        if not m:
            continue
        s = inner_start + idx + m.start(1)
        rest = t[m.end() :]
        fields_, bo = (), -1
        rs = rest.lstrip()
        if rs.startswith("{"):
            bo = inner_start + idx + m.end() + (len(rest) - len(rs))
            cl = match_close(masked, bo)
            fields_ = _field_names(masked[bo + 1 : cl - 1])
        yield Item("variant", m.group(1), s, inner_start + idx + len(part), bo, fields=fields_)


def scan(src: str, blank_tests: bool = True) -> Scan:
    masked, strings = mask(src)
    masked, test_mods, test_spans = _blank_test_modules(masked) if blank_tests else (masked, [], [])
    sc = Scan(src, masked, [], [], [0], test_mods=test_mods, test_spans=test_spans)
    for k, ch in enumerate(src):
        if ch == "\n":
            sc.line_starts.append(k + 1)
    # string literals living inside blanked test modules are not code
    sc.strings = [(o, s) for o, s in strings if masked[o : o + 1] in ('"', "b", "r")]
    items = []
    for m in _ITEM.finditer(masked):
        kind = m.group(1)
        if kind == "const" and re.match(r"\s*(?:fn|unsafe|async|extern)\b", masked[m.end() :]):
            continue
        if kind in ("unsafe", "extern"):
            continue
        start = m.start() + (len(m.group(0)) - len(m.group(0).lstrip()))
        after = m.end()
        end, body = _item_end(masked, after, kind)
        nm = _IDENT.search(masked, after)
        if kind == "impl":
            hdr_end = body if body >= 0 else end
            name = _impl_name(masked[after:hdr_end])
        elif nm:
            name = nm.group(0)
        else:
            continue
        flds = ()
        if kind == "struct" and body >= 0:
            flds = _field_names(masked[body + 1 : end - 1])
        items.append(Item(kind, name, start, end, body, fields=flds))
        if kind == "enum" and body >= 0:
            items.extend(_variants(masked, body, end))
    items.sort(key=lambda it: (it.start, -it.end))
    # parent links and qualified symbols
    stack = []
    for idx, it in enumerate(items):
        while stack and not (items[stack[-1]].start <= it.start < items[stack[-1]].end):
            stack.pop()
        it.parent = stack[-1] if stack else -1
        stack.append(idx)
    for it in items:
        chain, p = [it], it.parent
        while p >= 0:
            chain.append(items[p])
            p = items[p].parent
        chain.reverse()
        names = [c.name for c in chain if c.kind in ("impl", "fn", "enum", "struct", "trait", "const", "static", "variant", "union", "type")]
        # a fn nested in a fn keeps both names; mods are the file path's job
        it.symbol = "::".join(names)
    sc.items = items
    return sc


def enclosing(sc: Scan, off: int) -> str:
    """Symbol of the innermost non-mod item containing `off` — or, for a hit
    inside a comment, of the item the comment documents; `(module)` when
    none."""
    if sc.masked[off : off + 1] == " " and sc.raw[off : off + 1] != " ":
        k = off
        n = len(sc.masked)
        while True:
            while k < n and sc.masked[k].isspace():
                k += 1
            a = _ATTR.match(sc.masked, k)
            if not a:
                break
            k = match_close(sc.masked, sc.masked.index("[", a.start()))
        for it in sc.items:
            if it.start == k and it.kind != "mod":
                return it.symbol
    best = None
    for it in sc.items:
        if it.kind == "mod":
            continue
        if it.start <= off < it.end and (best is None or it.start >= best.start):
            best = it
    return best.symbol if best else "(module)"
