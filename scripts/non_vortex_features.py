#!/usr/bin/env python3
"""The `--features` list of the all-features clippy lane (ADR-0963).

Workspace clippy enables no optional feature, so code behind one is never
linted. The lint stage runs one more workspace clippy with every feature of
every workspace package enabled (`<package>/<feature>` entries) except the
Vortex ones: experimental Vortex code stays out of the gates until it is
reworked, the way testing/relate-vortex-lab is excluded from the workspace.
A feature is Vortex when its name contains `vortex`, or when anything it
enables does (a dependency or another feature). `default` and relate-python
are skipped: default is already on, and the Python extension module does not
link as a plain workspace build (the default lint excludes it too).

Prints the comma-separated list. Usage:

  cargo clippy --workspace --all-targets --exclude relate-python \\
      --features "$(python3 scripts/non_vortex_features.py)" -- -D warnings
"""

import json
import sys

from crates_publish_order import read_cargo_metadata

EXCLUDED_PACKAGES = ("relate-python",)


def vortex_features(features: dict[str, list[str]]) -> set[str]:
    """The features of one package that are, or transitively enable, Vortex.

    `enables` entries are `dep:x`, `x/feat`, `x?/feat` or a sibling feature
    name; one that mentions vortex taints the feature, and so does one that
    names a tainted sibling (a fixpoint over the package's feature map).
    """
    tainted = {
        name
        for name, enables in features.items()
        if "vortex" in name or any("vortex" in e for e in enables)
    }
    while True:
        more = {
            name
            for name, enables in features.items()
            if name not in tainted and any(e in tainted for e in enables)
        }
        if not more:
            return tainted
        tainted |= more


def features(metadata: dict) -> list[str]:
    out = []
    for pkg in metadata["packages"]:
        if pkg["name"] in EXCLUDED_PACKAGES:
            continue
        tainted = vortex_features(pkg["features"])
        for name in sorted(pkg["features"]):
            if name != "default" and name not in tainted:
                out.append(f"{pkg['name']}/{name}")
    return out


def main() -> int:
    try:
        metadata = json.loads(read_cargo_metadata())
    except (ValueError, OSError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 2
    print(",".join(features(metadata)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
