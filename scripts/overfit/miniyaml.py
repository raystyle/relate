"""A YAML-subset reader for ADR frontmatter and the specialisations
inventory: block mappings, block sequences (scalars or mappings), inline
`[a, b]` lists, quoted and plain scalars, `null`/`~`, integers, comments, and `|`/`>` block scalars as a mapping
value. Anything else (anchors, flow mappings, a block scalar elsewhere,
an escape other than \\n \\t \\" \\\\ \\/) raises YamlError —
malformed input is loud, never guessed. Stdlib only."""

import re


class YamlError(ValueError):
    pass


_ESCAPES = {"n": "\n", "t": "\t", '"': '"', "\\": "\\", "/": "/"}


def _unescape(m) -> str:
    if m.group(1) not in _ESCAPES:
        raise YamlError(f"unsupported escape sequence: \\{m.group(1)}")
    return _ESCAPES[m.group(1)]


def _scalar(tok: str):
    t = tok.strip()
    if t == "" or t in ("~", "null"):
        return None
    if t[0] == '"':
        if len(t) < 2 or t[-1] != '"' or (len(t[:-1]) - len(t[:-1].rstrip("\\"))) % 2:
            raise YamlError(f"unterminated string: {tok!r}")
        return re.sub(r"\\(.)", _unescape, t[1:-1])
    if t[0] == "'":
        if len(t) < 2 or t[-1] != "'":
            raise YamlError(f"unterminated string: {tok!r}")
        return t[1:-1].replace("''", "'")
    if t[0] == "[":
        if t[-1] != "]":
            raise YamlError(f"unterminated list: {tok!r}")
        inner = t[1:-1].strip()
        return [] if not inner else [_scalar(p) for p in _split_flow(inner)]
    if t[0] in "{|>&*!":
        raise YamlError(f"unsupported YAML construct: {tok!r}")
    if t in ("true", "false"):
        return t == "true"
    if re.fullmatch(r"-?\d+", t):
        return int(t)
    return t


def _split_flow(s: str) -> list:
    parts, cur, q = [], [], None
    for ch in s:
        if q:
            cur.append(ch)
            if ch == q:
                q = None
        elif ch in "\"'":
            q = ch
            cur.append(ch)
        elif ch == ",":
            parts.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    parts.append("".join(cur))
    return parts


def _strip_comment(line: str) -> str:
    q = None
    for i, ch in enumerate(line):
        if q:
            if ch == q:
                q = None
        elif ch in "\"'" and (i == 0 or line[i - 1] in " \t:[,-"):
            q = ch
        elif ch == "#" and (i == 0 or line[i - 1] in " \t"):
            return line[:i]
    return line


def load(text: str):
    lines = []
    for no, raw in enumerate(text.splitlines(), 1):
        s = _strip_comment(raw).rstrip()
        if not s.strip():
            continue
        if "\t" in s[: len(s) - len(s.lstrip())]:
            raise YamlError(f"line {no}: tab indentation")
        lines.append((no, len(s) - len(s.lstrip()), s.strip()))
    if not lines:
        return None
    val, pos = _block(lines, 0, lines[0][1])
    if pos != len(lines):
        raise YamlError(f"line {lines[pos][0]}: unexpected indentation")
    return val


def _block(lines, pos, indent):
    if lines[pos][2].startswith("- ") or lines[pos][2] == "-":
        return _seq(lines, pos, indent)
    return _map(lines, pos, indent)


def _map(lines, pos, indent):
    out = {}
    while pos < len(lines):
        no, ind, s = lines[pos]
        if ind < indent:
            break
        if ind > indent:
            raise YamlError(f"line {no}: unexpected indentation")
        if s.startswith("- "):
            break
        m = re.match(r'("[^"]*"|\'[^\']*\'|[^:\s][^:]*?)\s*:(?:\s+(.*))?$', s)
        if not m:
            raise YamlError(f"line {no}: not a mapping entry: {s!r}")
        key = _scalar(m.group(1))
        if key in out:
            raise YamlError(f"line {no}: duplicate key {key!r}")
        rest = m.group(2)
        pos += 1
        if rest is not None and re.fullmatch(r"[|>][+-]?", rest.strip()):
            block = []
            while pos < len(lines) and lines[pos][1] > indent:
                block.append(lines[pos][2])
                pos += 1
            out[key] = ("\n" if rest.strip()[0] == "|" else " ").join(block)
            continue
        if rest is None or rest.strip() == "":
            if pos < len(lines) and (lines[pos][1] > indent or (lines[pos][1] == indent and lines[pos][2].startswith("- "))):
                out[key], pos = _block(lines, pos, lines[pos][1])
            else:
                out[key] = None
        else:
            out[key] = _scalar(rest)
    return out, pos


def _seq(lines, pos, indent):
    out = []
    while pos < len(lines):
        no, ind, s = lines[pos]
        if ind != indent or not (s.startswith("- ") or s == "-"):
            if ind > indent:
                raise YamlError(f"line {no}: unexpected indentation")
            break
        body = s[1:].strip()
        if not body:
            pos += 1
            if pos < len(lines) and lines[pos][1] > indent:
                v, pos = _block(lines, pos, lines[pos][1])
                out.append(v)
            else:
                out.append(None)
        elif re.match(r'("[^"]*"|\'[^\']*\'|[^:\s\[\'"][^:]*?)\s*:(\s|$)', body):
            # a mapping starting on the dash line: re-indent it
            sub_indent = indent + (len(s) - len(s[1:].lstrip()))
            lines[pos] = (no, sub_indent, body)
            v, pos = _map(lines, pos, sub_indent)
            out.append(v)
        else:
            out.append(_scalar(body))
            pos += 1
    return out, pos
