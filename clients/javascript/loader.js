"use strict";

// Library resolution and the ABI version gate — the one concern the
// client loads before anything else. Split from index.js (like
// errors.js / values.js / metadata.js / graph.js before it) so the
// entry module stays the ABI calls, not platform plumbing.

const koffi = require("koffi");
const fs = require("fs");
const path = require("path");

// Platform support, keyed by `${process.platform}-${process.arch}`; a key
// absent from the table is a combination release.yml does not build and
// resolves through UNKNOWN_PLATFORM below. `lib` is the single library
// filename release.yml ships into the platform package's lib/ directory;
// `repoExts` is the wider extension list the repo target/ fallback probes
// (a darwin repo build can produce .so from cross-builds). `repoBase`
// overrides the `librelate_ffi` filename stem the repo fallback probes
// — cargo names the Windows DLL relate_ffi.dll (no lib prefix). The npm
// platform package name is derived from the key:
// `@relate/relate-${key}` (ADR-0562).
const PLATFORMS = {
  "linux-x64": { lib: "librelate_ffi.so", repoExts: ["so"] },
  "linux-arm64": { lib: "librelate_ffi.so", repoExts: ["so"] },
  "darwin-x64": { lib: "librelate_ffi.dylib", repoExts: ["dylib", "so"] },
  "darwin-arm64": { lib: "librelate_ffi.dylib", repoExts: ["dylib", "so"] },
  "win32-x64": { lib: "relate_ffi.dll", repoBase: "relate_ffi", repoExts: ["dll"] },
};

// Fallback entry for a platform/arch release.yml does not build: no
// platform package exists to probe, and the repo fallback probes every
// extension under the default filename stem. Only the extension list
// is stated — the destructuring below supplies the `librelate_ffi`
// stem default, and a missing `lib` is the falsy "no platform package"
// case.
const UNKNOWN_PLATFORM = { repoExts: ["so", "dylib", "dll"] };

function findLib() {
  // (a) Explicit override.
  if (process.env.RELATE_LIB) return process.env.RELATE_LIB;
  const key = `${process.platform}-${process.arch}`;
  const { lib, repoBase = "librelate_ffi", repoExts } = PLATFORMS[key] ?? UNKNOWN_PLATFORM;
  // The platform package name; the placeholder form names the shape when
  // this platform/arch has no published package.
  const pkg = lib ? `@relate/relate-${key}` : "@relate/relate-<platform>-<arch>";
  // (b) The platform optionalDependency (published npm installs). A missing
  // package is not an error; keep looking. Only the shipped lib filename is
  // probed; the wider repo-fallback list lives in repoExts.
  if (lib) {
    try {
      const pkgDir = path.dirname(require.resolve(`${pkg}/package.json`));
      const p = path.join(pkgDir, "lib", lib);
      if (fs.existsSync(p)) return p;
    } catch (e) {
      // Only "the package is not installed" falls through to the repo
      // build. An installed but broken package — a corrupt manifest, a
      // permissions failure — is rethrown, never silently masked by
      // the fallback (no silent fallbacks: a stale repo build must not
      // impersonate the published library).
      if (e && e.code !== "MODULE_NOT_FOUND") throw e;
    }
  }
  // (c) Repo build output (development fallback).
  const root = path.resolve(__dirname, "../..");
  for (const dir of ["debug", "release"]) {
    for (const ext of repoExts) {
      const p = path.join(root, "target", dir, `${repoBase}.${ext}`);
      if (fs.existsSync(p)) return p;
    }
  }
  throw new Error(
    "librelate_ffi not found; looked in " +
      "(1) the RELATE_LIB environment variable, " +
      `(2) the platform package ${pkg} (lib/ directory), ` +
      "(3) the repo target/debug and target/release directories. " +
      "Set RELATE_LIB to the library path."
  );
}

const lib = koffi.load(findLib());

// ABI v2 gate (ADR-0502): resolve the version symbol before anything else.
// A library without it predates the version symbol; a library with a
// different version is one this client was never built against. Failing
// here names the problem instead of a missing walker symbol surfacing
// later at the first query.
let abi_version;
try {
  abi_version = lib.func("int relate_abi_version()");
} catch {
  throw new Error(
    "incompatible librelate_ffi: no relate_abi_version symbol " +
      "(the library predates the ABI version symbol); this client requires ABI v2"
  );
}
if (abi_version() !== 2) {
  throw new Error(
    `incompatible librelate_ffi: ABI version ${abi_version()}; this client requires 2`
  );
}

module.exports = { lib };
