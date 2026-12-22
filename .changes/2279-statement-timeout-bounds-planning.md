### Changed

- The statement timeout (`--timeout`, `set_statement_timeout`, `maxExecutionTime`, `tx_timeout`, `timeout_seconds`) and a host cancel now also end a statement that is still being parsed, bound or planned, not only one that is executing. A statement whose planning outlasts its timeout now fails with the usual timeout error instead of running on past it; a statement with no timeout, or one that plans within it, behaves as before.
