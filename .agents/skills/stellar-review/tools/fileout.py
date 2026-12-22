"""Shared file-output plumbing for the stellar-review tools (ADR-0271).
The one ensure-parent idiom lives here so units.py stays pure text
processing and every command module agrees on canonical output paths.
"""

import contextlib
import os
import shutil
import tempfile


def ensure_parent(path: str) -> str:
    """Create the output file's parent directory; returns the absolute
    path so every downstream use agrees on one canonical form."""
    out = os.path.abspath(path)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    return out


def write_text_atomic(path: str, text: str) -> None:
    """Temp file in the target's directory, fsynced, then os.replace — a
    reader never sees a half-written file and a crash keeps the previous
    one. Keeps an existing file's mode."""
    target = ensure_parent(path)
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(target), prefix=".atomic-", suffix=".tmp")
    try:
        with os.fdopen(fd, "w") as fh:
            fh.write(text)
            fh.flush()
            os.fsync(fh.fileno())
        with contextlib.suppress(FileNotFoundError):
            shutil.copymode(target, tmp)
        os.replace(tmp, target)
    except BaseException:
        os.remove(tmp)
        raise
