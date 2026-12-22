"""The one numeric-guard and keyed-view policy for the query-latency gate.

`compare-query-latency.py` judges a report against an envelope and
`freeze-query-latency-envelope.py` builds that envelope from reports; both
refuse the same malformed values and both index queries by (qid, index
profile). The guards were spelled three different ways in the comparator
(`isinstance(.., (int, float))` with a bool carve-out, `isinstance(.., int)`,
a bare `is None`) and the keyed view twice (a dict in the comparator, a
duplicate-key scan in the freeze), so the policy lives here exactly once.

The Optional contract: `number_at` returns None only when the key is
ABSENT from the entry; a present value that is not a real number is never
laundered into None or a default, `is_number` / `is_count` say so and the
caller turns that into a diagnostic. A bool is never a number (`True` is an
`int` in Python and would otherwise pass as 1).
"""

from __future__ import annotations

from typing import Any


def is_number(value: Any) -> bool:
    """A real int or float; never a bool, a string or None."""
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def is_count(value: Any) -> bool:
    """A real int (a store-read count); never a bool, float, string or None."""
    return is_number(value) and isinstance(value, int)


def number_at(entry: dict, key: str) -> float | None:
    """The entry's number at `key`, None when the key is absent.

    A present but non-numeric value raises: callers run the diagnostics
    layer first, so reaching this with a bad value is a broken call order.
    """
    if key not in entry:
        return None
    value = entry[key]
    if not is_number(value):
        raise TypeError(f"{key} is present but not a number: {value!r}")
    return value


def query_key(query: dict) -> tuple:
    """The (qid, index profile) identity of a query entry."""
    return (query.get("qid"), query.get("index_profile"))


def query_label(key: tuple) -> str:
    """The one spelling of a (qid, index profile) key in a diagnostic."""
    return f"q{key[0]}/{key[1]}"


def keyed(queries: list[dict], what: str) -> tuple[dict[tuple, dict], list[str]]:
    """The (qid, index profile) view of a report's or an envelope's queries,
    and a diagnostic per duplicated key: a later entry must never silently
    overwrite an earlier one."""
    view: dict[tuple, dict] = {}
    diags: list[str] = []
    for q in queries:
        key = query_key(q)
        if key in view:
            diags.append(f"{what}: duplicate (qid, index_profile) entry {query_label(key)}")
        view[key] = q
    return view, diags
