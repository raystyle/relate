"""The one gh policy shared by the repo's gh-wrapping scripts.

pr_review_digest.py and pr_classify.py both transport their GitHub reads
through `gh` and both need the same refusals — a typed error naming the
failure, never a raw traceback, and a strict field read at the payload
edge. These were verbatim per-script copies (the wrapper in pr_classify
added the subprocess timeout; the JSON decode and the field policy lived
private in each), so the whole boundary lives here exactly once. Each
caller owns its refusals: every helper takes the caller's typed error
class and raises it, so messages and exits stay the calling script's own
(the scripts/lib convention the changelog grammar module states).
"""

from __future__ import annotations

import json
import subprocess
from typing import Any, Literal, TypeVar, overload

GH_TIMEOUT_S = 120

E = TypeVar("E", bound=Exception)
T = TypeVar("T")


def run_gh(args: list[str], *, error: type[E], timeout: int = GH_TIMEOUT_S) -> str:
    """Run one `gh` invocation, raising the caller's typed error on any
    failure — a non-zero exit or a hang past `timeout` seconds."""
    try:
        proc = subprocess.run(
            args, capture_output=True, text=True, check=False, timeout=timeout
        )
    except subprocess.TimeoutExpired as err:
        raise error(f"gh timed out after {timeout}s: {args[:4]}") from err
    if proc.returncode != 0:
        raise error(f"gh failed ({proc.returncode}): {proc.stderr.strip()}")
    return proc.stdout


def decode_json(text: str, *, error: type[E]) -> Any:
    """The one JSON decode refusal: undecodable text raises the caller's
    typed error, never a raw JSONDecodeError traceback."""
    try:
        return json.loads(text)
    except json.JSONDecodeError as err:
        raise error(f"not valid JSON: {err}") from err


def gh_json(args: list[str], *, error: type[E], timeout: int = GH_TIMEOUT_S) -> Any:
    """run_gh plus the decode: the response flows through decode_json, so
    non-JSON stdout raises the caller's typed error."""
    return decode_json(run_gh(args, error=error, timeout=timeout), error=error)


def flatten_pages(payload: Any, what: str, *, error: type[E]) -> list[Any]:
    """Flatten a `gh api --paginate --slurp` payload — a JSON array of page
    arrays — into its entries; anything else is the caller's typed refusal.
    The one page-shape check behind every slurped read."""
    if not isinstance(payload, list) or not all(isinstance(page, list) for page in payload):
        raise error(f"{what} payload is not a JSON array of page arrays")
    return [item for page in payload for item in page]


# The statuses GitHub's list-files endpoint reports for a changed file —
# the one vocabulary every consumer decodes against, so an unknown status
# is refused at each edge instead of read as a default.
FILE_STATUSES = frozenset({"added", "modified", "changed", "copied", "removed", "renamed"})


def resolve_repo(*, error: type[E]) -> str:
    """The checkout's OWNER/NAME (GH_REPO under Actions resolves the same)."""
    out = run_gh(
        ["gh", "repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"],
        error=error,
    )
    repo = out.strip()
    if not repo:
        raise error("gh repo view returned an empty repository name")
    return repo


@overload
def field(
    container: Any,
    key: str,
    kind: type[T],
    *,
    error: type[E],
    optional: Literal[False] = False,
) -> T: ...


@overload
def field(
    container: Any,
    key: str,
    kind: type[T],
    *,
    error: type[E],
    optional: Literal[True],
) -> T | None: ...


def _missing_error(container: Any, key: str, *, error: type[E]) -> E:
    return error(f"entry without '{key}': {json.dumps(container)[:200]}")


def field(
    container: Any,
    key: str,
    kind: type[T],
    *,
    error: type[E],
    optional: bool = False,
) -> T | None:
    """One gh-payload field with its expected type — the one field policy
    (moved from pr_review_digest's private copy). `type(...) is kind`, not
    isinstance, so a bool never passes as an int and a str never as a
    number; `optional` admits an omitted key or explicit null (gh omits
    binary `patch` and sends null bodies), returning None."""
    if not isinstance(container, dict):
        raise _missing_error(container, key, error=error)
    if key not in container:
        if optional:
            return None
        raise _missing_error(container, key, error=error)
    value = container[key]
    if optional and value is None:
        return None
    if type(value) is not kind:
        raise error(f"field '{key}' is not {kind.__name__}: {value!r}")
    return value


def strict_number(value: Any, *, error: type[E], what: str) -> int | float:
    """A number — never a bool or a numeric string; the payload is JSON.
    The one numeric-strictness guard, consulted by field callers and
    model-answer edges alike."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise error(f"{what} is not a number: {value!r}")
    return value
