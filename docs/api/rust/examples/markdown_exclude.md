# Markdown exclusion example

Run with `cargo run -p relate --example markdown_exclude`.

A folder store's `relate.yaml` carries a `folder.exclude` key (ADR-0804,
ADR-0877; `markdown.exclude` is its alias, and the two declaring
different lists refuse the open): a list of store-root-relative glob
patterns — `*` matches within one path
segment, `?` one character, a whole `**` segment matches zero or more
segments, and a pattern matching a path or any of its ancestor
directories excludes it, so naming a directory keeps its whole subtree
out. The list resolves once at `Database::open` on a folder store — a
markdown vault, or a store a supplied folder codec reads — (the key is
inert on every other codec, its shape validating on every store), and
every walk role honors it: excluded paths are never
parsed, guarded, journaled, rendered into, pruned or counted, and the
checkpoint refuses a patch that would write a node or view file into
one (`folder codec 'markdown': encode: the patch writes '<path>',
which the store's exclude list keeps out of the walk; …`) — data the
next open cannot read back is never silently dropped.

The example builds a vault with an untrusted `inbox/` drop whose
frontmatter does not parse — the shape that refuses the whole
unexcluded open since ADR-0746 — declares the exclusion, and shows the
open succeeding with the graph exactly the admitted files, `SHOW
SETTINGS` reporting the resolved list (`relate.folder.exclude`, a
row while non-empty, value the JSON array of patterns), and a
closed-engine edit to the drop reopening clean: not drift, because the
drop was never engine content.
