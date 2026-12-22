### Added

- The interactive shell now keeps a statement history. The arrow keys and Ctrl-R recall it, it persists across sessions in the project's `.relate/history` (when the working directory has a `.relate/` folder) or `$HOME/.relate/history`, and the new `.history` command lists it (`.history`, `.history N`), filters it (`.history [N] TEXT`) and clears it (`.history clear`). `--history PATH|in-memory|disable` and `RELATE_HISTORY` choose where it lives or turn it off. Piped and `-c` runs keep no history.
