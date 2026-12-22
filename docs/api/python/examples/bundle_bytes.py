"""Open and clone a store from `.rl` bundle bytes (ADR-0835).

The two grammars over one in-memory source: `Database.open_bytes(data)`
for the ephemeral read-only view, `Database.clone_from_bytes(data, dest)`
for a durable store. `data` is the exact content of a `.rl` file — a
downloaded artifact, an HTTP response body, an attachment — handed to the
engine with no temp file and no lock.
"""

import tempfile
from pathlib import Path

import relate

# Build a `.rl` bundle: a writable single-file store, checkpointed on close.
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    bundle = root / "friends.rl"
    db = relate.Database(str(bundle))
    db.execute("CREATE (:Person {name: 'Ada'})")
    db.close()
    data = bundle.read_bytes()  # the bytes a download would deliver

    # Grammar 1 — the ephemeral read-only view: query the bytes directly.
    view = relate.Database.open_bytes(data)
    print(view.execute("MATCH (p:Person) RETURN p.name AS name").data)
    try:
        view.execute("CREATE (:Nope)")
    except relate.RelateNativeError as error:
        print("write refused:", error.kind)  # WriteOnReadOnlyAccessDatabase
    view.close()

    # Grammar 2 — the durable target: clone the bytes into a new writable store.
    restored = root / "restored"
    relate.Database.clone_from_bytes(data, str(restored))
    conn = relate.connect(str(restored))
    print(conn.execute("MATCH (p:Person) RETURN count(p) AS n").single()["n"])
    conn.execute("CREATE (:Person {name: 'Grace'})")  # the clone is writable
    conn.close()
