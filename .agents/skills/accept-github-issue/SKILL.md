---
name: accept-github-issue
description: |
  WHEN: deliberately invoked to accept a public GitHub issue into the internal Linear tracker — one issue in, one card filed, one public acknowledgment
  WHAT: read the gh issue → resolve the Linear team (from PR/issue cross-references, else ask the invoker) → file the Linear card with the issue contents copied + a source-of-truth note → reply on the gh issue, terse and dry with any humor on us, that we'll take it from there
  WHEN NOT: a question that wants an answer, not work (answer it instead); an issue already tracked in Linear (say which card); an issue the invoker never asked to accept
metadata:
  version: "1.2"
---

# Accept GitHub Issue

Move a public GitHub issue into the internal Linear tracker: file the card,
thank the reporter publicly, and hand ownership of the facts to Linear.

The input is a linked GitHub issue — a number or URL from the invoker. No
issue reference → ask which one; never pick an issue yourself.

**Linear access is whatever this environment has** — MCP, everything-cli,
a native CLI, raw GraphQL; the tooling is incidental, the contract is not.
Nothing below prescribes how a card is created: every step says what the
card must carry, never which tool or flags file it.

## Step 1 — read the issue

`gh issue view <n>` — title, body, author, url, state, and every comment so
far, with authors and timestamps. The reporter's body and their own
follow-up comments are the payload: clarifications from the reporter are
part of the report and get copied. Maintainer comments are context, not
content.

Guard: a question wanting an answer rather than work, or a duplicate of
another open issue → stop and say so to the invoker instead of filing.

## Step 2 — resolve the team

1. See how work is tracked: recent merged PR titles carry the Linear team
   prefix (`REL8-NNNN` — the REL8 team, formerly LABS; an old `LABS-NNNN`
   reference means REL8). Issue/PR cross-references name the teams in use.
2. Exactly one team in use → that's the team. Today that is REL8, for
   everything.
3. More than one team, or none visible → map the issue's subject to the
   team whose PRs touch that area; still not decisive → **prompt the
   invoker** with the candidates and your best guess. Never guess silently.

## Step 3 — file the Linear card

Create the issue in the resolved team — mechanism unspecified by design;
use the Linear access this environment has. What the card must carry, per
AGENTS.md's rules for every ticket: the `relate` project, exactly one Area
label (`engine`, `cypher`, `surface`, `cli`, `infra`, `ecosystem`) + one
Theme label (`perf`, `correctness`, `observability`, `code-health`,
`enhancement`, `agent-dx`); bug = its Area + `correctness`, speed = +
`perf`. Leave it in the team's default intake state — nobody is working it
yet.

**Duplicates first:** search Linear for the gh issue number (e.g.
`#1071`). A card already referencing it → stop, tell the invoker which
card, comment nothing.

Title: the gh issue title carried over (noise prefixes like `[issue]` may
be dropped).

Body, in this order:

1. Attribution: `Reported by @<author> in <gh issue url> (<date>).`
2. The reporter's issue body, copied verbatim — command, error output,
   versions, repro, their diffs. This copy is the snapshot; GitHub issues
   can be edited after acceptance, so fidelity here is the point.
3. The reporter's substantive follow-up comments (repro details,
   clarifications), each attributed and dated.
4. The source-of-truth note, verbatim:

   > **Source of truth:** from this moment this Linear card is the source
   > of truth, not the GitHub issue — GitHub issues can be edited after
   > the fact, and the copy above is the snapshot taken at acceptance.
   > Later GitHub edits and comments are not synced here; anything
   > material goes on this card.

## Step 4 — reply on the GitHub issue

Write the reply to a file and post it with `gh issue comment <n>
--body-file <file>`; never an inline `--body` argument. The reply quotes
reporter text, and untrusted content never rides inside a shell string
(the PR-description template's body-file rule, for the same reason).

Each reply is written fresh for the issue in front of it. All it has to
land is the thanks and that we'll take it from here; one or two
sentences. Specific means one concrete detail from the report ("the
clean repro", "the per-type error sweep"), stated flatly. The register
is dry, close to bitter, and any joke is on us, drawn from what this
issue actually contains — a decision we made, code we shipped, a case
we never tried, a feature nobody prioritized — said flat and unforced.
The reporter is thanked by contrast, their work plain beside our part
in it, never by praise stacked on their work, and never the butt of a
joke. When nothing honest is funny, plain dry thanks and the handoff; a
forced joke is worse than none. No fixed opener, no fixed closer, no
phrase that survives three replies in a row; the repo's older replies
recycled one warm shape and one emoji, and are history, not a template.

Style and disclosure:

- No em-dashes anywhere in the reply; commas, periods, and colons carry
  the same pauses without the stiffness.
- No emoji anywhere in the reply, not even the 🙏 the older replies
  carry.
- The reply ends with the disclosure footer as its own last line,
  verbatim: `_(this message was automated)_` (italic, parenthesized). The
  comment is agent-written in the project's voice; CONTRIBUTING.md's
  AI-disclosure rule applies to us too.

Never in the public comment: Linear or ticket ids or any internal
reference — the card is internal, the comment is public. No timelines or
promises beyond taking it from here unless the invoker said otherwise. If
the reporter offered a diff, credit lands in the eventual PR's
`Co-authored-by`, not here.

Order matters: the card exists before the comment is posted. A failed
card creation leaves the issue uncommented.

## Step 5 — report back

To the invoker: the Linear card id + link, the team, the Area/Theme
labels applied (so they can be corrected), and the comment link. One
glance shows the acceptance is complete.

## Invariants — the whole skill in four lines

1. One run = one gh issue → one Linear card → one public reply; the card
   is filed before the reply is posted.
2. Team resolved from existing PR/issue cross-references; unclear → ask,
   never guess.
3. The card carries the issue contents verbatim, attribution, and the
   source-of-truth note; from acceptance on, Linear is the truth and
   GitHub is the record of the acceptance.
4. The public reply is terse, dry, specific, freshly worded every time,
   its only humor at the maintainers' expense: no em-dashes, no emoji,
   no internal references, and it closes with the disclosure footer
   _(this message was automated)_.
