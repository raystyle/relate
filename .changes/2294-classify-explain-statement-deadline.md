### Fixed

- The statement timeout now also bounds the plan-only classification and explain that the HTTP `READ` transaction gate and the MCP tools run before a statement: a statement whose planning outlasts its timeout fails with the usual timeout error there instead of being planned without a bound.
