"""The classifier's state-document layer.

Everything the model reads in one request is assembled here: the context
budget over the whole assembled document (generated drops, per-file
caps, ADR caps — every cut stated in the omitted list and marked in the
text, because the model cannot infer what it was not given) and the
state document itself. Sits above the transport — `build_state` consumes
the fetched `AdrFetch` and the diff layer's `Section`s — and below the
policy.
"""

from __future__ import annotations

import json
from typing import Any

from pr_classify_diff import Section
from pr_classify_io import AdrFetch, Pr

# The assembled state document's budget: ~262k-token context minus
# headroom for the questions and the omission notes.
MAX_STATE_CHARS = 900_000
PER_FILE_PATCH_CHARS = 20_000
ADR_MAX_CHARS = 100_000

LOCKFILE_BASENAMES = ("Cargo.lock", "package-lock.json", "pnpm-lock.yaml", "yarn.lock")
GENERATED_SUFFIXES = (".snap",)
GENERATED_PREFIXES = ("baselines/",)


def _cap(what: str, text: str, limit: int) -> tuple[str, str | None]:
    """The one truncate-and-stated-omission policy: text over `limit` is
    sliced so its in-text marker fits inside the limit, and the omission
    note names what was cut. Returns (text, note) — note None when
    nothing was cut."""
    if len(text) <= limit:
        return text, None
    marker = f"\n… ({what} truncated)\n"
    return text[: limit - len(marker)] + marker, f"{what}: capped at {limit} chars"


def is_generated(path: str) -> bool:
    base = path.rsplit("/", 1)[-1]
    return (
        base in LOCKFILE_BASENAMES
        or base.endswith(GENERATED_SUFFIXES)
        or path.startswith(GENERATED_PREFIXES)
    )


def budget_sections(sections: list[Section], budget: int) -> tuple[str, list[str]]:
    """Fit the sections' text into `budget` chars — the caller's share of
    the document budget: drop generated files, then cap per file, then
    hard-cap the whole patch — every cut stated, because the model cannot
    infer what it was not given."""
    if sum(len(s.text) for s in sections) <= budget:
        return "".join(s.text for s in sections), []
    omitted: list[str] = []
    kept = []
    for section in sections:
        if is_generated(section.path):
            omitted.append(f"{section.path}: generated/lockfile content dropped")
        else:
            kept.append(section)
    if sum(len(s.text) for s in kept) > budget:
        recapped = []
        for section in kept:
            text, note = _cap(section.path, section.text, PER_FILE_PATCH_CHARS)
            recapped.append(section._replace(text=text))
            if note:
                omitted.append(note)
        kept = recapped
    out, note = _cap("patch", "".join(s.text for s in kept), budget)
    if note:
        omitted.append(note)
    return out, omitted


def build_state(
    repo: str, pr: Pr, sections: list[Section], adrs: AdrFetch
) -> dict[str, Any]:
    """Assemble the state document against MAX_STATE_CHARS: title and
    description in full, the ADR documents through the one cap policy
    (their wire shape starts and ends here), the file list with ±
    stats, and the patch budgeted into whatever the rest of the document
    left — every stated omission, ADR caps and patch cuts alike, in one
    list."""
    adr_documents = []
    adr_notes = []
    for document in adrs.documents:
        content, note = _cap(document.path, document.content, ADR_MAX_CHARS)
        adr_documents.append({"path": document.path, "content": content})
        if note:
            adr_notes.append(note)
    state: dict[str, Any] = {
        "repository": repo,
        "pr_number": pr.number,
        "title": pr.title,
        "description": pr.body,
        "is_draft": pr.is_draft,
        "adr_documents": adr_documents,
        "deleted_adrs": adrs.deleted,
        "files": [
            {"path": f.path, "additions": f.additions, "deletions": f.deletions}
            for f in pr.files
        ],
        "patch": "",
        "omitted": adr_notes,
    }
    # The rest of the document reserves its share of the budget; the
    # patch fits into what is left. The omission notes ride in the
    # document too, so once their own size is known the patch is re-fit
    # into what actually remains — each pass shrinks the budget by the
    # exact overage, and the notes are bounded (one per section plus the
    # hard cap), so the re-fit converges.
    budget = MAX_STATE_CHARS - len(json.dumps(state))
    state["patch"], patch_notes = budget_sections(sections, budget)
    state["omitted"] = adr_notes + patch_notes
    for _ in range(3):
        overage = len(json.dumps(state)) - MAX_STATE_CHARS
        if overage <= 0:
            break
        budget -= overage
        state["patch"], patch_notes = budget_sections(sections, budget)
        state["omitted"] = adr_notes + patch_notes
    return state
