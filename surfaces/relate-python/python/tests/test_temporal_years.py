"""Years outside the stdlib's 1..=9999 cross as the engine's ISO string."""

import datetime

import pytest


def _value(db, expr):
    return db.execute(f"RETURN {expr} AS v").single()["v"]


@pytest.mark.parametrize(
    "expr, text",
    [
        ("date('+10000-01-01')", "+10000-01-01"),
        ("date('+262143-12-31')", "+262143-12-31"),
        ("date('+999999999-01-01')", "+999999999-01-01"),
        ("date('0000-01-01')", "0000-01-01"),
        ("date('-0001-06-15')", "-0001-06-15"),
        ("localdatetime('+10000-01-01T12:30')", "+10000-01-01T12:30"),
        ("datetime('+10000-01-01T12:30Z')", "+10000-01-01T12:30Z"),
    ],
)
def test_year_outside_stdlib_range_is_iso_string(db, expr, text):
    assert _value(db, expr) == text


def test_stdlib_year_bounds_stay_stdlib_values(db):
    assert _value(db, "date('0001-01-01')") == datetime.date(1, 1, 1)
    assert _value(db, "date('9999-12-31')") == datetime.date(9999, 12, 31)
