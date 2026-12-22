### Changed

- A node or edge type specification in a graph type body with no label (`(a)`,
  `()`, `-[r]->`) is now a parse error ("does not have an explicitly denoted
  identifying label") instead of being recorded under an empty label.
