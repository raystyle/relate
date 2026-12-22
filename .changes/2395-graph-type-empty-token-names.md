### Fixed

- A graph type body that names an empty label, relationship type or property key is refused with `'' is not a valid token name`, instead of failing with an internal storage error when a relationship pattern referred to the empty label.
