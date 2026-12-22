# Example: `.history` in the interactive shell

The interactive shell keeps its statements in a history file, so recall and
search reach back past the current session. `.history` lists, filters and
clears it (ADR-0945).

```text
cypher> RETURN 1;
cypher> MATCH (n:Person) RETURN count(n);
cypher> CREATE (:Person {name: 'Ada'});
cypher> .history 2
  2  MATCH (n:Person) RETURN count(n);
  3  CREATE (:Person {name: 'Ada'});
cypher> .history Person
  2  MATCH (n:Person) RETURN count(n);
  3  CREATE (:Person {name: 'Ada'});
cypher> .history clear
cypher> .history
cypher>
```

Entries keep their number in the whole history, a filtered listing is a
window onto it, and the `.history` lines themselves are never recorded. Run
with `--history in-memory` to keep the list out of any file, or `--history
disable` to record nothing:

```bash
relate --history in-memory
RELATE_HISTORY=disable relate
```

A piped or `-c` run keeps no history:

```bash
printf 'RETURN 1;\n.history\n' | relate   # prints the row for RETURN 1, no history lines
```
