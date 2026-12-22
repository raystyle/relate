### Fixed

- `=~` with a left operand that is not a string at run time now returns
  null for that row, as the string predicates do, instead of failing the
  whole query: `UNWIND [1, 'abc'] AS x RETURN x =~ 'a.*'` answers
  `[null, true]`. The pattern is not checked for such a row, so runtime
  operands such as `x = 1, y = '['` or `y = 2` are null too
  (`UNWIND [[1, '['], [1, 2]] AS pair RETURN pair[0] =~ pair[1]`). A
  string left operand over a non-string pattern is still a type error,
  and a non-string literal operand is still rejected at plan time.
