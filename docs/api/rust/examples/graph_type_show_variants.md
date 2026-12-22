# Graph type SHOW variants example

Run with `cargo run -p relate --example graph_type_show_variants`.

`SHOW CURRENT GRAPH TYPE` has two display variants (ADR-0638), views of
the stored graph type: nothing is altered, created or persisted, and the
plain `SHOW CURRENT GRAPH TYPE` is byte-identical before and after. The
variants' registry row is hidden (ADR-0756): no preview source can name
it, so the example opts in through the typed `OpenOptions.preview`
field.

- `AS CONSOLIDATED` shows every independent property-existence and
  property-type constraint (one on a label or relationship type that
  identifies no element type) as a property of an element type for its
  label, creating one where the label has none. Undesignated key and unique
  constraints stay constraints.
- `AS FLATTENED` shows each node element type with everything it inherits
  through its implied labels, transitively: the full implied-label set, the
  effective properties (inherited defaults included) and the undesignated
  constraints of every ancestor. Independent constraints on non-identifying
  implied labels inherit as if they were dependent. Edge element types and
  relationship endpoints are untouched.

The example opts in through the typed `OpenOptions.preview` field — an
already-resolved set built with `PreviewFeatures::with_feature` (both
scopes are hidden, ADR-0756: no preview source can name them, so the
embedder's typed option is the one opt-in) — sets a graph type with an
inheritance edge
and two independent constraints, shows both variants as specification
strings, views one as a graph (`AS GRAPH`, which takes `SINGLE |
SEPARATE` as before), and checks the plain specification is unchanged
afterwards.

The variants are mutually exclusive and are written before `AS GRAPH`;
both words together, or a repeated variant, is a parse error. Either
variant fails closed with the row's own sentence:

```text
semantic error: SemanticError: the `SHOW CURRENT GRAPH TYPE` display variants (`AS CONSOLIDATED` / `AS FLATTENED`) are not supported
```
