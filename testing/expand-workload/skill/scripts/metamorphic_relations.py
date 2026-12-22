import json
import re
from collections import Counter
from dataclasses import dataclass, field, replace
from typing import Callable, Dict, Iterator, List, NamedTuple, Optional, Tuple

import mutate_queries as mq

Rows = List[dict]
Check = Callable[[Dict[str, Rows]], Optional[str]]

_AGGREGATE = re.compile(r"\b(count|collect|sum|avg|min|max|percentile\w*|stdev\w*)\s*\(", re.I)
_LIMIT_SKIP = re.compile(r"\b(LIMIT|SKIP)\b", re.I)
_SKIP = re.compile(r"\bSKIP\b", re.I)
_ORDER_BY = re.compile(r"\bORDER\s+BY\b", re.I)
_UNION = re.compile(r"\bUNION\b", re.I)
_RETURN = re.compile(r"\bRETURN\b", re.I)


def require_total_order(what: str, query: str, total_order: bool) -> None:
    """A declared total order must have an ORDER BY to be total over."""
    if total_order and not _ORDER_BY.search(query):
        raise ValueError(f"{what}: total_order declared without an ORDER BY")


class Stmt(NamedTuple):
    query: str
    params: dict


@dataclass(frozen=True)
class Instance:
    """One concrete seed query. `total_order` declares the ORDER BY total; it is
    validated here, once, so every relation can trust it."""

    template: str
    index: int
    query: str
    params: dict
    total_order: bool

    def __post_init__(self):
        require_total_order(self.id, self.query, self.total_order)

    @property
    def id(self) -> str:
        return f"{self.template}.{self.index}"

    @property
    def stmt(self) -> Stmt:
        return Stmt(self.query, self.params)

    def mutant(self, out) -> Stmt:
        """The mutant statement for an operator result `(query, extra_params)`."""
        query, extra = out
        return Stmt(query, {**self.params, **extra})


@dataclass(frozen=True)
class Plan:
    """The base and mutant statements, auxiliary statements by name, and the pure
    check over the rows of every role (keys `base`, `mutant`, then the aux names)."""

    base: Stmt
    mutant: Stmt
    check: Check
    aux: Dict[str, Stmt] = field(default_factory=dict)

    def statements(self) -> Iterator[Tuple[str, Stmt, str]]:
        """(role, statement, error kind when it fails): base first, auxiliaries count against the mutant side."""
        yield "base", self.base, "base-error"
        yield "mutant", self.mutant, "mutant-error"
        for role, stmt in self.aux.items():
            yield role, stmt, "mutant-error"


Relation = Callable[[Instance], Optional[Plan]]


def canon(row: dict) -> str:
    return json.dumps(row, sort_keys=True, separators=(",", ":"))


def bag(rows: Rows) -> Counter:
    return Counter(canon(r) for r in rows)


def _bag_eq(a: Rows, b: Rows) -> bool:
    return bag(a) == bag(b)


def _ordered_eq(a: Rows, b: Rows) -> bool:
    return [canon(r) for r in a] == [canon(r) for r in b]


def _subbag(small: Rows, big: Rows) -> bool:
    return not (bag(small) - bag(big))


def _brief(rows: Rows, n: int = 5) -> str:
    return f"{len(rows)} rows {[canon(r) for r in rows[:n]]}"


def _equal_check(ordered: bool) -> Check:
    """Base and mutant rows are equal as a bag, or as a sequence under a declared total order."""

    def check(r):
        same = _ordered_eq(r["base"], r["mutant"]) if ordered else _bag_eq(r["base"], r["mutant"])
        return None if same else f"base {_brief(r['base'])} != mutant {_brief(r['mutant'])}"

    return check


# --- dir-flip --------------------------------------------------------------
# Relation: reversing a whole linear path (node order reversed, every arrow
# turned round) is the same pattern, so the bag of rows is unchanged. The
# string flip in mutate_queries.flip_direction rewrites only the arrow and so
# asks a different question; this relation uses the endpoint-swapping form.

def dir_flip(inst: Instance) -> Optional[Plan]:
    if _LIMIT_SKIP.search(inst.query) and not inst.total_order:
        return None
    mutant = mq.reverse_path(inst.query)
    if mutant is None or mutant == inst.query:
        return None
    return Plan(inst.stmt, inst.mutant((mutant, {})), _equal_check(inst.total_order))


# --- opt-wrap --------------------------------------------------------------
# Relation: when the base returns rows, its first-clause MATCH produced
# bindings, and OPTIONAL MATCH keeps exactly those bindings, so the bag of
# rows is unchanged. With an empty base OPTIONAL MATCH adds a null row: no
# claim. Aggregates (an empty base can still return one row), paging and
# clauses that run per input row are excluded.

_OPT_BLOCK = re.compile(r"\b(WITH|UNION|CALL|UNWIND|OPTIONAL|FOREACH|MERGE|CREATE|SET|DELETE)\b", re.I)


def opt_wrap(inst: Instance) -> Optional[Plan]:
    q = inst.query
    if not q.lstrip().upper().startswith("MATCH") or _OPT_BLOCK.search(q):
        return None
    if _AGGREGATE.search(q) or _LIMIT_SKIP.search(q):
        return None
    out = mq.opt_wrap(q)
    if out is None:
        return None

    same = _equal_check(False)

    def check(r):
        return None if not r["base"] else same(r)

    return Plan(inst.stmt, inst.mutant(out), check)


# --- distinct --------------------------------------------------------------
# Relation: RETURN DISTINCT x yields exactly the set of rows of RETURN x:
# no duplicates, same members, never more rows than the plain form. The
# operator toggles, so either side may be the base. Paging, ORDER BY, UNION
# and multiple RETURNs are excluded (DISTINCT before LIMIT is a different query).


def distinct(inst: Instance) -> Optional[Plan]:
    q = inst.query
    if (
        len(_RETURN.findall(q)) != 1
        or _LIMIT_SKIP.search(q)
        or _ORDER_BY.search(q)
        or _UNION.search(q)
    ):
        return None
    out = mq.distinct(q)
    if out is None:
        return None
    base_is_distinct = bool(mq.DISTINCT_RETURN.search(q))

    def check(r):
        d, p = (r["base"], r["mutant"]) if base_is_distinct else (r["mutant"], r["base"])
        if len(bag(d)) != len(d):
            return f"DISTINCT result has duplicates: {_brief(d)}"
        if set(bag(d)) != set(bag(p)):
            return f"distinct set {_brief(d)} != plain set {_brief(p)}"
        if len(d) > len(p):
            return f"distinct has more rows ({len(d)}) than plain ({len(p)})"
        return None

    return Plan(inst.stmt, inst.mutant(out), check)


# --- limit-page ------------------------------------------------------------
# Relation, always: the mutant SKIP k LIMIT k returns min(k, max(0, |full|-k))
# rows, all drawn from the full (unpaged) result as a bag. When the ORDER BY
# is total (the seed declares it) the pages are exactly slices of the full
# result: base = full[:n], page 1 = full[:k], mutant = full[k:2k]. Without
# ORDER BY there is no relation (unspecified order); with ties only the
# subset form holds, since a top-k and a skip-limit may break ties apart.
# The LIMIT must end the query; the split point comes from the operator.


def limit_page(inst: Instance) -> Optional[Plan]:
    q = inst.query
    split = mq.limit_split(q)
    if split is None or not _ORDER_BY.search(q) or _SKIP.search(q):
        return None
    n, k = split.n, split.k
    if split.after.strip() not in ("", ";") or n < 2:
        return None
    out = mq.limit_page(q)
    full_q = split.before.rstrip()

    def check(r):
        full, mutant = r["full"], r["mutant"]
        want = min(k, max(0, len(full) - k))
        if len(mutant) != want:
            return f"page has {len(mutant)} rows, expected {want} of {len(full)}"
        if not _subbag(mutant, full):
            return f"page rows not drawn from the full result: {_brief(mutant)}"
        if inst.total_order:
            if not _ordered_eq(mutant, full[k : 2 * k]):
                return f"page != full[{k}:{2 * k}]: {_brief(mutant)} vs {_brief(full[k:2 * k])}"
            if not _ordered_eq(r["page1"], full[:k]):
                return f"page 1 != full[:{k}]"
            if not _ordered_eq(r["base"], full[:n]):
                return f"base != full[:{n}]"
        return None

    return Plan(
        inst.stmt,
        inst.mutant(out),
        check,
        aux={
            "full": Stmt(full_q, inst.params),
            "page1": Stmt(full_q + f" LIMIT {k}", inst.params),
        },
    )


# --- param-lift ------------------------------------------------------------
# Relation: a literal and the same value bound as $p1 give the same result
# (bag, or exact order when the ORDER BY is total).


def param_lift(inst: Instance) -> Optional[Plan]:
    out = mq.param_lift(inst.query)
    if out is None:
        return None
    return Plan(inst.stmt, inst.mutant(out), _equal_check(inst.total_order))


RELATIONS: Dict[str, Relation] = {
    "dir-flip": dir_flip,
    "opt-wrap": opt_wrap,
    "distinct": distinct,
    "limit-page": limit_page,
    "param-lift": param_lift,
}

EXCLUDED = {
    "agg-swap": "count->collect, avg->sum, min->max change the answer; no relation links the two results",
    "with-split": "sound (a WITH * boundary is the identity) but outside the first slice; follow-up",
    "order-expr": "sound without paging but outside the first slice; follow-up",
}

# Every mutate_queries operator is related or excluded with a reason, never neither.
assert not set(RELATIONS) & set(EXCLUDED), "an operator is both related and excluded"
assert set(RELATIONS) | set(EXCLUDED) == set(mq.OPERATORS), "an operator has neither relation nor exclusion"


def wrong_distinct(inst: Instance) -> Optional[Plan]:
    """Canary: distinct with a deliberately wrong check (bag equality); must diverge on duplicates."""
    plan = distinct(inst)
    if plan is None:
        return None

    def check(r):
        return None if _bag_eq(r["base"], r["mutant"]) else "canary: bag equality does not hold under DISTINCT"

    return replace(plan, check=check)
