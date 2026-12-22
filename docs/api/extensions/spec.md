# Extensions — spec

One extension is one package directory that mounts as a CLI command and
speaks MCP stdio to a host-owned store. This document is the contract for
package authors and host-side callers: the manifest schema, the discovery
walk, the mount's wire and caps, the host execution lifecycle, the error
classes, and the verbs.

Decisions: [ADR-0429](../../adr/0429-cli-extension-registry.md) (the
registry and the `run` mount), [ADR-0431](../../adr/0431-cli-extension-distribution.md)
(distribution — the verbs and the channel, shipped with this CLI; see
[Verbs and lifecycle](#verbs-and-lifecycle)), [ADR-0449](../../adr/0449-github-install-trust-pins.md)
(the `--github` commit-pin tier and its per-user trust store),
[ADR-0442](../../adr/0442-extension-mcp-stdio-wire.md)
(the MCP stdio mount and its five tools), [ADR-0447](../../adr/0447-extension-single-wire.md)
(the mount speaks MCP stdio only; it supersedes ADR-0430's dual wire),
[ADR-0834](../../adr/0834-folder-codec-extensions.md) (the `codec` kind:
folder codecs, [below](#codec-extensions)), [ADR-0837](../../adr/0837-folder-codec-commit-gate-and-ontology.md)
(the commit-time codec gate and the ontology opt-in),
[ADR-0863](../../adr/0863-folder-codec-file-selection-and-spec-mappings.md)
(the codec's `select` step and the `structured` codec's spec mappings). The
verb's user-facing CLI contract (synopsis, help pages, did-you-mean, exit
codes) is [the `run` command](../cli/spec.md#run-command) in the CLI spec.

Ships in the `relate` binary through the `extensions` Cargo feature
(`full` — the default — and `agent`; not `minimal`). The
`run` word is reserved in every build: without the feature the command
keeps the shared not-included error (exit 2), and a store named `run`
stays reachable as `relate --database run`.

## The mount

```
relate run <name> [flags]
```

`<name>` is an installed action's mount name — the manifest's `name`
field. Installed names never enter the CLI's command-word vocabulary, so
the top-level grammar and `--help` stay byte-stable across installs
(ADR-0429 §1). The dynamic installed-actions listing lives on
`run --help` and the bare-`run` usage error, never the top-level page.

Only an installed extension mounts under `run`: with the `lab` surface
retired (ADR-0431 §12), every name the registry does not resolve fails
closed with the pinned discovery error (below).

## The manifest (`extension.json`)

One package directory is `extension.json` plus the executable. The
manifest is JSON, decoded strict and fail-closed: an unknown field, an
unknown vocabulary value, a mistyped default, or malformed JSON fails the
load loudly, naming the offending value — no entry is skipped, nothing
flows by default.

`kind` is the extension stratum, a closed vocabulary from day one:
`command` (below) and `codec` ([Codec extensions](#codec-extensions),
ADR-0834). The later strata (`callables`, `starter`, `engine-plugin`)
arrive as new values, and a manifest naming one today is a refusal naming
the value and the vocabulary — never a future-proofed install
(ADR-0429 §3).

Command-stratum fields:

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `kind` | `"command"` | required | The stratum; the only v1 value |
| `name` | string | required | The mount name — the `<name>` of `run <name>`. Collision-checked at load |
| `version` | string | required | The package's own version (shown in listings and the child's `clientInfo`) |
| `protocol` | string | required | The MCP revision at the `command` mount point. Must equal the revision this host serves (`2025-06-18`); another value is a usage error naming both (exit 2, before anything runs) |
| `flags` | array | required (may be empty) | The flag table the host parses argv from — one entry per flag, below |
| `positional` | object \| absent | absent | The optional positional, `{"name": "DIR"}`; at most one positional is accepted |
| `requires-fresh-store` | boolean | `false` | Run the ADR-0394 fresh-store check: refuse a target that already holds nodes, before the child spawns |
| `commit` | `"whole-import"` \| `"per-batch"` | required | The commit policy that frames the session's writing calls (below) |
| `hidden` | boolean | `false` | Still parses and runs, appears in no listing, its flags never reach did-you-mean |
| `executable` | string | required | The executable, a path relative to the package directory. An absolute, rooted, or parent-escaping path is a load refusal |

The flag table — one entry per flag, tagged by `kind`. The default rides
the tag's own field, so a default that does not parse as its flag's kind
fails the decode:

| Flag kind | Entry | Value grammar |
| --- | --- | --- |
| `string` | `{"kind": "string", "name": "…", "default": "…"}` | `--name VALUE` |
| `integer` | `{"kind": "integer", "name": "…", "default": 0}` | `--name N` — a value that does not parse as an integer is a usage error naming the flag and the value |
| `boolean` | `{"kind": "boolean", "name": "…", "default": false}` | `--name` — bare; sets the value `true` |
| `repeatable` | `{"kind": "repeatable", "name": "…", "default": []}` | `--name VALUE` — repeatable, one value per occurrence, appended to the default-initialized list |

Two grammar refusals the host's parse adds over the decode (both exit 2):
a flag table that declares a flag twice (the first would silently shadow
the second), and a flag named `database` or `db`, which collides with
the host's own store flag — the host resolves `-d`/`--database` itself
(ADR-0383), so no manifest flag may spell it.

A well-formed manifest exercising every field:

```json
{
  "kind": "command",
  "name": "greet",
  "version": "1.2.3",
  "protocol": "2025-06-18",
  "flags": [
    {"kind": "string", "name": "message", "default": "hello"},
    {"kind": "integer", "name": "count", "default": 3},
    {"kind": "boolean", "name": "shout", "default": false},
    {"kind": "repeatable", "name": "tag", "default": []}
  ],
  "positional": {"name": "DIR"},
  "requires-fresh-store": true,
  "commit": "whole-import",
  "executable": "greet.sh",
  "hidden": false
}
```

## Discovery

The registry walks `$XDG_CONFIG_HOME/relate/extensions/` (falling
back to `~/.config/relate/extensions/` when `$XDG_CONFIG_HOME` is
unset, empty, or relative — a relative value is treated as unset, so the
walk is never resolved against the working directory) and nothing else —
never the working directory, never a project-local directory. That is the
drive-by-execution guard: the grammar a `relate` invocation accepts is
a property of the user's machine, never of the directory the command
happens to run in, so cloning a checkout can never add executables to the
grammar (ADR-0429 §6).

A *package* is a directory directly under the extensions dir. The walk is
sorted, so the enumeration and every refusal are deterministic. A missing
extensions directory is the ship-with-zero state — an empty registry, not
an error.

Every load-time violation refuses the load loudly, with a pinned text
naming the offender — never skipped, never first-wins, never silent. A
refusal is an exit-2 usage error (ADR-0430 §5's manifest class):

| Refusal | Text |
| --- | --- |
| No manifest in the package dir | `extension '<pkg>': no extension.json in the package directory` |
| Manifest unreadable | `extension '<pkg>': cannot read extension.json: <io>` |
| Manifest malformed (bad JSON, unknown kind/field, mistyped default) | `extension '<pkg>': invalid manifest: <decode detail>` |
| Name collides with a reserved command word | `extension name '<name>' collides with the reserved command word '<word>'` |
| Name collides with an installed extension (either kind) | `extension name '<name>' collides with the already-installed extension (package '<dir>')` |
| Codec format spells a built-in snapshot codec | `codec format '<format>' collides with the built-in snapshot codec '<codec>'` |
| Codec format declared by another installed codec | `codec format '<format>' collides with the already-installed extension (package '<dir>')` |
| Executable escapes the package dir | `extension '<pkg>': executable path '<path>' escapes the package directory` |

Every `run` invocation resolves the registry first, and a load refusal
fails the verb closed — exit 2 with the refusal, the `run` synopsis, and
the help hint — help pages included, never a partial grammar or a partial
listing.

## Codec extensions

A `kind: "codec"` package is a folder codec
([ADR-0834](../../adr/0834-folder-codec-extensions.md)): it opens a folder
of foreign files as a live writable store. It never mounts under `run`
(`relate run <codec>` is the
discovery error like any uninstalled action); it is selected by the
query session's store flags:

```
relate -d DIR --snapshot-format FORMAT [STATEMENT]
```

`FORMAT` is not a built-in codec name, so it resolves to the installed
codec whose manifest declares it. The store's sidecar records the format
(`.relate/manifest.json`, `codec_name`) and the package version
(`codec_version`), so the folder reopens with that codec without the flag;
a store recorded by a codec that is no longer installed, or a `FORMAT` no
installed codec declares, fails the open (exit 2) naming the format and,
for the flag, the installed formats. A codec format beside `--load` is a
usage error (exit 2): a load never creates a folder store. A built-in
`--snapshot-format` on a folder store is that codec's request, never the
recorded codec: the open refuses with the engine's codec mismatch (exit
1, `snapshot codec mismatch: directory is folder, requested json`), as a
built-in naming the wrong codec of any store does. The open resolves in
one order — a remote `--database` target's refusal (exit 2) first, then
the format, the codec child launching last; `serve` resolves it after its
admission limits and binds, so a taken port refuses before a child starts.
The engine side
of a folder store — the guards, the journal, the key maps — is the
[Rust spec's folder codecs](../rust/spec.md#folder-codecs-adr-0834)
section. `serve` opens a folder store exactly as the query session does
(the [CLI spec's `serve --snapshot-format`](../cli/spec.md)); `clone` does
not open folder stores.

A store can name its codec itself: `relate.yaml`'s `folder.codec` is the
format (`codec: lines`) or a map pinning it (`codec: {name: lines,
version: '^1.2', sha256: '<64 hex digits>'}`). With no flag the open
resolves the declared format — else the one the sidecar records — to the
installed codec declaring it, from every native surface: the CLI and
`serve`, the Python module (registered at import), and the C ABI with the
clients that wrap it (registered at its first path open). The version
requirement is checked against the manifest's `version` before the child
spawns and the executable's SHA-256 before every spawn; a package outside
the pin refuses the open (CLI exit 1, `folder codec 'F' does not match the
store's pin: …`), an uninstalled declared codec too (CLI exit 2). The store
names a codec; it never supplies one. The open's lookup reads only the
`kind: codec` packages — a package of another kind, or one whose
`extension.json` is missing, larger than 1 MiB, or not a JSON object, is
skipped, so a broken command extension never blocks an open — while a
manifest spelling `kind` twice, a malformed codec manifest (a key spelled
twice among them), a codec name or format two codecs claim, or a format
that is no codec name or spells a built-in codec refuses it. Each native
surface resolves the config dir once, when it registers the provider. The
WASM build resolves no codec extension.

Codec-stratum fields (all required; an unknown field fails the decode):

| Field | Type | Meaning |
| --- | --- | --- |
| `kind` | `"codec"` | The stratum |
| `name` | string | The package name; shares the command names' namespace and collision checks. The child's `initialize` must answer it |
| `version` | string | The package's version, recorded as the store's `codec_version` |
| `protocol` | string | `relate-codec/1`, the one revision this host speaks; another value fails the install and the open (exit 2 / 1) naming both |
| `format` | string | The `--snapshot-format` value that selects the codec, recorded as the store's `codec_name`. 1 to 64 characters of `A-Z`, `a-z`, `0-9`, `.`, `_` and `-`, never a built-in codec name (`parquet`, `json`, `markdown`, `rkyv`, `vortex`, `folder`, any case) and unique among installed codecs — each a load and install refusal |
| `executable` | string | The executable, relative to the package directory, as for a command |

```json
{
  "kind": "codec",
  "name": "lines-codec",
  "version": "0.1.0",
  "protocol": "relate-codec/1",
  "format": "lines",
  "executable": "lines-codec"
}
```

The wire is `relate-codec/1` (ADR-0834 §5): JSON-RPC 2.0 over the child's
stdio, one message per line, the host the client. The host keeps one
session per store open (ADR-0837 §1): it spawns the child and runs the
`initialize` handshake once — its params `{protocol, settings?}`, the
codec's settings a JSON object absent while empty; its answer `{protocol,
codec}`, the `codec` object the codec's `CodecInfo` ([below](#codec-info))
— then sends every call on that session — `select` and `decode` at open
([file selection](#file-selection)), `implicitKeys` and
`legacyRelIdentities` when the open needs them ([codec
state](#codec-state)), `check` at every commit of a codec that refuses at
commit (the [commit gate](#the-commit-gate)), and `encode` at every
checkpoint. A
child that exited between calls is spawned again for the
next one; the host closes the child's input and reaps it when the store
closes:

| Bound | Value |
| --- | --- |
| Line cap, either direction | 256 MiB (`relate_wire::codec::MAX_CODEC_MESSAGE_BYTES`); a request encodes once under it and one past it (or one that does not encode) fails the call before it is sent, the session kept; an answer past it fails the call |
| Answer values | at most `relate_wire::codec::MAX_CODEC_ANSWER_VALUES` (one per 8 bytes of the line cap, about 33.5 million) JSON values in one answer, counted before the answer is decoded — a realistic graph spells about 8 bytes per value, so it meets this at about the line cap, while a dense list of small values is bounded at about 4 GiB decoded; a denser answer fails the call as a transport failure (`the codec's answer carries up to … JSON values, past the …-value decode budget`) |
| Call deadline | 120 s from a request to its answer; a child that does not answer in time is killed and reaped |
| Identity | the `initialize` answer's `codec.name` and `codec.version` must equal the manifest's `name` and `version` |
| Exit | a child that ends before answering fails the call; one that exited between calls is respawned at the next, and the respawned child's handshake must declare every `codec` member the first one did — a different answer fails the call (`the restarted codec declared …, but the store opened with …`) |
| Respawns | at most 3 fresh sessions within 60 s; the call that would need a fourth latches the store's codec failed (`codec package '<name>' <version> restarted 3 times within 60s; it serves no more calls until the store is reopened`), and every later call refuses the same way until the store is reopened |

A codec refusal (JSON-RPC error `-32001` malformed, `-32002`
unsupported) fails the call typed — the engine's codec-refused error,
keeping the kind — and the session stays; `-32003` (cache miss on a
`sessionCache` child, [below](#session-cache)) also keeps the session
and triggers one inline retry; any other failure is a
transport failure and kills and reaps the child. A failed call fails the
open, the commit, or the checkpoint before any file is touched. Every
package- or store-authored name reaches the error text sanitized (control
characters stripped, line breaks folded), like every other extension
failure; a refusal names the package and its version
(`codec package '<name>' <version>: …`), never a host path. The child's
stderr never reaches the error text — a remote client may read it — but
the host's own stderr, sanitized, on one line.

**Isolation: the child runs at least privilege.** Before every spawn —
the first session's and every respawn's — the host resolves the package
directory and the executable through their links: an executable that
resolves outside the package directory (a symlink out of it) refuses
(`its executable resolves outside the package directory`), and on unix a
package directory a group or other account can write refuses (`its
package directory is writable by group or others (mode 775); clear the
group and other write bits`; `extension install` creates the directory
without those bits), as does a resolved executable a group or other
account can write (`its executable is writable by group or others (mode
777); clear the group and other write bits`; `extension install` lands
every file with the group and other write bits cleared, whatever the
archive member's or the source file's mode). The extensions directory
holding the package is held to the same write rule (`its extensions
directory is writable by group or others (mode 775); …`; `extension
install` creates it, and any missing parent, with mode `0755`, which the
umask can only narrow; an existing one keeps its mode), and on unix each of
the three must be owned by the user running relate or by root (`its
executable is owned by another account (uid 502); it must be owned by the
user running relate (uid 501) or by root`). A pinned SHA-256 is checked over the resolved file,
and the child is spawned by that resolved path: a file swapped in between
the checks and the exec by an account that can already write the
owner-only package directory is the one residual race. The child starts
with its environment cleared to `PATH`, `HOME`, `LANG`, `LC_*` and
`TMPDIR` (on Windows also `SYSTEMROOT`, `TEMP`, `TMP`, `USERPROFILE` and
`PATHEXT`), never the host's other variables, with its package directory
as its working directory, and on unix as the leader of its own process
group: a session that breaks kills the whole group, so a process the
child started never outlives it (on Windows the child alone is killed,
best effort).

**Trust: a recorded codec launches on open.** A folder store's sidecar
records its codec's format, so opening the store with no
`--snapshot-format` launches the installed codec that declares it — a
`relate -d DIR` run executes an installed package's child without naming
it. The sidecar names only a format, never a path or a package: the
lookup goes through the registry, so only a package installed on this
machine (through `extension install`, with its trust tier) can run, and a
format no installed codec declares is the exit-2 refusal above. Treat
installing a codec like installing any extension: from then on, any
directory whose sidecar names its format opens through it.

First-party codecs ship separately as installable packages — the
`storage-codec-structured` package
(`extensions/relate-storage-codec-structured`, [below](#the-structured-mapping))
maps CSV, line, JSON and YAML files through the store's ontology; a codec is
any package whose child speaks the wire, in any language. A Rust child is
one `relate_wire::codec::serve(open)` call over any
`relate_model::folder_codec::FolderCodec` — the trait an in-process codec
implements too ([Rust spec](../rust/spec.md#folder-codecs-adr-0834)) —
where `open` builds the codec from the handshake's settings (an `Err`
answers the handshake with the refusal and ends the session);
`relate_wire::codec::Loopback` serves one through the same framing in
process. `extension install`,
`list`, `remove` and `check` treat a codec like any package (the check's
codec stages are [below](#the-check-verb)).

### File selection

The codec picks its files (ADR-0863). `select` takes params
`{paths, ontology?}` and answers `{paths}`:

```json
{"jsonrpc":"2.0","id":2,"method":"select","params":{"paths":[".env","CODEOWNERS","web/package.json"]}}
{"jsonrpc":"2.0","id":2,"result":{"paths":[".env","web/package.json"]}}
```

| Rule | Behavior |
| --- | --- |
| Offer | At open the host walks the folder and offers every file in one call, sorted, as `/`-separated folder-relative paths: hidden files (`.env`, `sub/.npmrc`) included when the codec declares `walksHiddenFiles` ([codec info](#codec-info)); never anything under a hidden directory (`.relate/`, `.git/`), never a hidden entry that is not a plain file, never a name carrying a control character, never the store's own files (`relate.yaml`, `relate.loaded.yaml`, `ontology.yaml`, `ontology.json`, the file `folder.ontology` names). A visible symlink still refuses the open |
| Answer | A subset of the offer, each path decided on its path (and the ontology) alone — the host may offer any subset. A path outside the offer fails the open (`select: the codec answered '<path>', which the host did not offer`); a codec refusal fails it typed |
| Reads | Only the selected files are read, sent on `decode` and `encode` (and on `check`, the ones it names), and guarded: an edit to an unselected file while the store is open is not a change; a reload selects afresh |
| Patches | A patch writes and deletes only selected files. A written path the folder does not hold yet is offered to `select` alone at checkpoint, and one the codec does not select refuses (`encode: the patch path '<path>' is not one of the codec's selected files`); a written path the load did not read but the folder now holds — created, or left unselected, after the load — refuses as a folder changed on disk (`encode: the patch writes '<path>', which the folder holds but the load did not read; …`), the file untouched; a delete of an unselected file refuses as a file the folder does not hold. A checkpoint's written files join the selection. A patch path may name a hidden file outside every hidden directory, never `.relate` or `.cypherlite` |
| Ontology | Sent on `select` too, to a codec that asked for it ([below](#the-ontology-opt-in)) |

A Rust codec served by `relate_wire::codec::serve` answers through
`FolderCodec::select(paths, ontology)`; the default keeps every path whose
file extension `CodecInfo::file_extensions` declares
(`CodecInfo::has_file_extension`; `.env` and `CODEOWNERS` have none). A
codec in another language must answer `select`.

### Codec info

The `initialize` answer's `codec` object
(`relate_model::folder_codec::CodecInfo`); every member after
`fileExtensions` is absent while it holds its default, and an unknown
member fails the handshake:

| Member | Default | Meaning |
| --- | --- | --- |
| `name`, `version` | — | Must equal the manifest's `name` and `version` |
| `fileExtensions` | — | The extensions (without the dot) a default `select` keeps |
| `wantsOntology` | `false` | Asks for the store's ontology ([below](#the-ontology-opt-in)) |
| `refusalPoint` | `commit` | Where the codec refuses ([the commit gate](#the-commit-gate)) |
| `walksHiddenFiles` | `false` | `true`: the walk offers hidden files too — an opt-in |
| `viewFileNames` | `[]` | File names (any depth, ASCII case-insensitive) of the codec's generated views: never offered or guarded, rewritten by a patch that writes them, deleted at the checkpoint whose patch does not. Each is one plain file name — non-empty, no `/` or `\`, not `.` or `..`, no control character, none of the store's own files (`relate.yaml`, `relate.loaded.yaml`, `ontology.yaml`, `ontology.json`, any case) — else the handshake fails (`the codec declared the view file name '<name>': …`) |
| `checksLoadedGraph` | `true` | `false`: the open does not check the decoded graph against the store's graph type |
| `sessionCache` | `false` | `true`: the child keeps a bounded per-session cache of inline files and ontologies and accepts content-addressed `sha256` / `ontologySha256` references ([below](#session-cache)) |

### The ontology opt-in

Two optional members extend `relate-codec/1` additively (ADR-0837 §4); a
codec that never uses them sees the wire unchanged:

| Member | Where | Meaning |
| --- | --- | --- |
| `wantsOntology` | `initialize` result, `codec` object | `true` asks for the store's ontology. Absent means `false`, and `false` is never written (`relate_model::folder_codec::CodecInfo::wants_ontology`) |
| `ontology` | `select`, `decode`, `encode` and `check` params | The store's committed ontology document as canonical JSON (the `label` shorthand and property flags expanded, ADR-0667), sent only to a codec that asked and only when the store has one; absent otherwise (`relate_model::folder_codec::CodecOntology`) |

The host locates the document through `relate.yaml`'s
`folder.ontology` key (or its alias `markdown.ontology`), else the root
`ontology.yaml` / `ontology.json`, and validates it before any call. The
document and `relate.yaml` are never handed to a codec as files and are
never valid patch paths; an edit to either while the store is open
refuses like any guarded file. A Rust codec served by
`relate_wire::codec::serve` receives it as the `ontology` argument of
`FolderCodec::select` / `check` and the `ontology` member of the
`DecodeInput` / `EncodeInput` that `decode` / `encode` take (`None` when
absent).

### Codec state

A codec may keep its own state — learned facts — in the store's
sidecar beside the host's (ADR-0877). Four more members extend
`relate-codec/1`, so a codec that keeps no state sees `decode`
and `encode` unchanged but for `valueEncoding`:

| Member | Where | Meaning |
| --- | --- | --- |
| `state` | `decode` and `encode` params | The codec's state as the sidecar last recorded it: a JSON object. Absent while empty |
| `state` | `decode` and `encode` results | The codec's state as the load or the checkpoint leaves it; the host records it in the sidecar at the next sidecar write. Absent or empty means none: a codec that never answers it keeps none |
| `valueEncoding` | `decode` params | The store's value-encoding marker (ADR-0127): how files carrying the engine's tagged property values were written (`relate_model::folder_codec::value_marker`). Always sent by the host, and a `decode` without it is invalid params; a codec whose files carry no tagged values ignores it |
| `vectorProperties` | `encode` params | The `(label, property)` pairs a vector index covers, as `[["Doc","embedding"], …]`, sorted. Absent while empty |

```json
{"jsonrpc":"2.0","id":3,"method":"decode","params":{"files":[],"state":{"seen":1},"valueEncoding":2}}
{"jsonrpc":"2.0","id":3,"result":{"nodes":[],"rels":[],"state":{"seen":2}}}
```

A Rust codec served by `relate_wire::codec::serve` reads them from the
`DecodeInput` / `EncodeInput` that `FolderCodec::decode` / `encode` take,
and answers a `Decoded` / `Encoded` (an empty state is never written).

Two optional methods read the state (ADR-0877). A child that does not
serve one answers it `-32601` (method not found), which the host reads as
the method's empty answer, the session kept:

| Method | Params → result | Meaning |
| --- | --- | --- |
| `implicitKeys` | `{state?}` → `{keys: {"<Label>": "<property>"}}` | The label → key-property pairs the recorded state names unique; the open installs each as a uniqueness constraint. Asked at every open of a store whose sidecar exists |
| `legacyRelIdentities` | `{rels: [{type, start, end, props}]}` → `{identities: [string \| null]}` | The identity an older engine recorded each decoded relationship's id under, one per relationship in order (`null`: none). Asked once per load, for the relationships the sidecar holds no id for; an answer of another length fails the open |

A Rust codec answers them through `FolderCodec::implicit_keys` and
`FolderCodec::legacy_rel_identities`, both defaulted empty.

### Session cache

A codec may opt into content-addressed session caching to avoid
re-sending unchanged file bytes and the store's ontology across calls on
one live session. Every member is additive; a legacy codec that leaves
`sessionCache` absent (`false`) always receives full inline file bytes
and inline `ontology`, byte-for-byte unchanged:

| Member | Where | Meaning |
| --- | --- | --- |
| `sessionCache` | `initialize` result, `codec` object | `true` opts into per-session caching (`relate_model::folder_codec::CodecInfo::session_cache`). Absent means `false`, and `false` is never written |
| `files[]` | `decode`, `encode` and `check` params | Each entry (`relate_wire::codec::WireFile`) is either inline `{"path": "<path>", "bytes": "<base64>"}` or a content-addressed reference `{"path": "<path>", "sha256": "<64 lowercase hex digits>"}` naming the SHA-256 of the file's raw bytes. Carrying both `bytes` and `sha256`, an unknown field, or a digest that is not 64 hex digits is `-32602` invalid params |
| `ontologySha256` | `select`, `decode`, `encode` and `check` params | 64 lowercase hex digits naming the SHA-256 of the canonical compact JSON encoding of `ontology` (object keys sorted lexicographically by UTF-8 byte order, no extraneous whitespace; `relate_wire::codec::ontology_sha256`). Mutually exclusive with `ontology` — carrying both is `-32602` invalid params |

```json
{"jsonrpc":"2.0","id":4,"method":"encode","params":{"files":[{"path":"people.csv","sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}],"graph":{"nodes":[],"rels":[]},"ontologySha256":"44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"}}
{"jsonrpc":"2.0","id":4,"error":{"code":-32003,"message":"cache miss: file 'people.csv' (sha256 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855)"}}
{"jsonrpc":"2.0","id":5,"method":"encode","params":{"files":[{"path":"people.csv","bytes":""}],"graph":{"nodes":[],"rels":[]},"ontology":{}}}
{"jsonrpc":"2.0","id":5,"result":{"writes":[],"deletes":[],"keys":[]}}
```

| Rule | Behavior |
| --- | --- |
| Population | Every inline file and inline ontology sent on a `sessionCache: true` session enters the child's bounded LRU cache (default 64 MiB `DEFAULT_SESSION_CACHE_BYTES`). Items larger than the cache budget are served inline without being retained |
| Cache miss | If the child no longer holds a referenced file or ontology (e.g. after LRU eviction), it answers JSON-RPC error `-32003` (`relate_wire::codec::CODEC_CACHE_MISS`) and keeps the session open. The host drops the call's referenced digests from its session tracker and retries the call once on the same live session with full inline bytes and inline ontology. A `-32003` answer to a fully inline request fails as a transport error and kills the child |
| Disabled | Sending a `sha256` file ref or `ontologySha256` to a child that did not declare `sessionCache: true` is `-32602` invalid params |
| Respawn | The host scopes its tracked digests to one live child process; when the child exits or breaks and is respawned, the fresh session starts with an empty tracker and sends full inline bytes and inline ontology |

A Rust codec served by `relate_wire::codec::serve` gets the bounded
per-session cache, reference resolution, and `-32003` cache-miss answers
automatically whenever its `CodecInfo::session_cache` is `true`.

### The commit gate

A codec declares where it refuses a graph state its files cannot express
(ADR-0837 §1) as `refusalPoint` in its `initialize` answer's `codec`
object:

| `refusalPoint` | Commits | Pipelined write batches |
| --- | --- | --- |
| `commit` (absent means this; never written) | Every local commit — autocommit, explicit transaction, each `IN TRANSACTIONS` or bulk batch — is checked before its WAL append, one at a time | Never opened: each statement commits, or is refused, on its own |
| `checkpoint` | Unchecked; the codec refuses when a checkpoint encodes | Kept |
| `total` | Unchecked; the codec expresses every state | Kept |

`check` judges a commit by what the commits since the last checkpoint
leave of the nodes they wrote — never the whole folder. A node is
written when a commit created, deleted or changed it, or created,
deleted or changed a relationship at it; the set survives a reopen
(the open's WAL replay rebuilds it) and a checkpoint drops what its cut
covers. Params `{paths, files, delta, ontology?}`; the `delta`
(`relate_model::folder_codec::GraphDelta`):

| Member | Meaning |
| --- | --- |
| `nodes` | Every written node that still lives, as it stands once the commit lands: `{id, key, labels, props}`, `key` `null` for a node created since the last checkpoint |
| `rels` | Every relationship at a node of `nodes`: `{id, type, start, end, props}` between engine ids |
| `endpoints` | `{id, key}` of every node `rels` names that `nodes` does not carry — unwritten since the last checkpoint, so the folder holds it |
| `deleted` | `{id, key}` of every written node that is gone and that the folder holds; a deleted node took every relationship at it |

The answer (`relate_model::folder_codec::CheckAnswer`) admits the commit
or names folder paths the codec must read first; a refusal is the usual
`-32001` / `-32002` error and fails the commit with its kind:

```json
{"jsonrpc":"2.0","id":7,"method":"check","params":{"paths":[],"files":[],"delta":{"nodes":[{"id":9,"key":null,"labels":["File"],"props":{"path":"a.txt"}}],"rels":[],"endpoints":[],"deleted":[]}}}
{"jsonrpc":"2.0","id":7,"result":{"answer":"need","paths":["a.txt"]}}
{"jsonrpc":"2.0","id":8,"method":"check","params":{"paths":["a.txt"],"files":[{"path":"a.txt","bytes":"YWxwaGEK"}],"delta":{"nodes":[{"id":9,"key":null,"labels":["File"],"props":{"path":"a.txt"}}],"rels":[],"endpoints":[],"deleted":[]}}}
{"jsonrpc":"2.0","id":8,"error":{"code":-32002,"message":"two :File nodes share path 'a.txt'"}}
```

| Rule | Behavior |
| --- | --- |
| First call | `paths` and `files` empty |
| `{"answer":"need","paths":[…]}` | The host calls again with every path asked for so far in `paths` and, in `files`, those the folder holds — a path absent from `files` is no file. At most four calls per commit (`check: the codec still needed files after 4 calls`); an empty list (`check: the codec needed no path`), a path asked for again (`check: the codec needed '<path>' again`), a path that is not plain or is one of the store's own files (`check: the needed path '<path>' …`) fail the commit |
| Reads | Only the named files are read, each guarded: a selected file that changed since the last checkpoint, or a named path the load did not read that the folder now holds, fails the commit as a folder changed on disk. The store's own files (`relate.yaml`, the ontology) are guarded at every check too; an edit to any other file is caught by the next checkpoint |
| `{"answer":"admit"}` | The commit appends; nothing is written to the folder until a checkpoint |
| Refusal | Nothing reaches the WAL and no file is touched; earlier committed batches stand |

A commit's check costs the writes pending since the last checkpoint and
the files the codec names, not the folder's size; the checkpoint's
encode stays the backstop for any state only a whole encode refuses. A
Rust codec served by `relate_wire::codec::serve` answers through
`FolderCodec::check(paths, files, delta, ontology)` and declares
`CodecInfo::refusal_point`.

At open, after `decode`, the host checks the decoded graph against the
store's current graph type — the committed ontology's, once applied —
with the scan `db.ontology.apply` runs, for every codec that declares
`checksLoadedGraph` (the default) whether or not it asked for the
ontology. The first node or relationship breaking a
derived constraint refuses the open (exit 1) naming its codec key (a
relationship as `(<start key>)-[:TYPE]->(<end key>)`), the property and
its declared type, and the constraint — never a later, unrelated write
(the [Rust spec's open check](../rust/spec.md#folder-codecs-adr-0834)).

### The `structured` mapping

The `storage-codec-structured` package (format `structured`,
`wantsOntology: true`, `walksHiddenFiles: true`, `refusalPoint`
`commit`) maps CSV files, line files (`.env`, `CODEOWNERS`), and JSON and
YAML documents to a graph; it takes no settings. A store names it with
`folder: {codec: structured}` in its `relate.yaml`, as every example
folder does. It
reads the mapping from the store ontology's own
`extensions.data_source_tables` and `extensions.data_source_mappings`, in
the Ontology Graph Spec 2.0 shape
([ADR-0863](../../adr/0863-folder-codec-file-selection-and-spec-mappings.md),
[ADR-0874](../../adr/0874-ontology-graph-spec-2-0-0-bump.md)). The host
hands the codec the canonical document, so an ontology file written in an
earlier spec version reaches it migrated to 2.0. Each table is a view over
the files its glob selects. `NODE` mappings key the table's rows as nodes,
and `RELATIONSHIP` mappings join rows to relationships. Its `select`
answer is every offered path some table's glob matches. Its handshake's
file extensions (`csv`, `yaml`, `yml`, `json`) serve only hosts without
`select`. If the store has no ontology, or the mapping does not compile,
the decode is refused (`malformed`) with the mapping list entry, table or
column named. Ready-to-run folders for every source type are in
[`extensions/relate-storage-codec-structured/examples/`](../../../extensions/relate-storage-codec-structured/examples/).

**Mappings and write-back.** A node mapping names its
`identifying_properties`, or `identifying_columns` read as the properties
those columns map (a column no property maps refuses the compile, naming
it). A relationship mapping matches each end through
`from_node_identifier` / `to_node_identifier` entries — `{node_property,
relationship_column}`, or `{node_column, relationship_column}` read the
same way. A relationship from an end node's own table is a foreign-key
cell; from any other table, each row is one relationship. Writes become
minimal cell writes, row appends and row deletes; untouched rows stay
byte-identical. The codec keeps no [codec state](#codec-state). Its
`check` needs, in one round, the files the pending writes touch — the
file of every written, deleted or endpoint node's key, and the file that
holds the row of a newly created node or of a join-table relationship at
a written node: the table's literal `files` glob, or the path its `$file`
column names — and admits the commit only when an encode over those files
succeeds. An edit the files cannot express (an unmapped label or
property, two nodes with one key, a row in a wildcard-glob table that
names no file) fails its own statement and nothing is written. Tables, paths, values, identity, joins and every
write-back rule are in
[the `structured` mapping contract](structured-mapping.md).

## The mount's wire: MCP stdio

The host spawns the executable over std pipes — no shell, no argv at all.
The child receives exactly one request on stdin: its resolved flag values
(every flag's typed default when absent, its given value when present) and
its positional when one was given, keyed by the names the manifest
declares — one compact JSON line. It never sees raw argv, the
`--database` value, a store path, or any other host flag (ADR-0430 §6):
all store handling is host property. The child inherits the user's working
directory.

From then on the traffic is MCP's: the child writes JSON-RPC 2.0 requests
on stdout and reads the host's responses from stdin. The child is the MCP
client (it drives the import); the host is the MCP server (it alone owns
the `Database`) — `initialize`, `notifications/initialized`, `tools/list`
and `tools/call`, the subset the five tools need. A child written against
an MCP SDK keeps the SDK's protocol layer, which completes the handshake
and the JSON-RPC traffic unchanged; the one extension-specific step is the
envelope line read first, over a transport the child builds on the two
pipes it was handed (the SDKs' stock stdio transport spawns a server,
where here the host spawned *us*). Stderr is the child's own; the host
drains it capped (64 KiB retained, past that truncated with a marker) and
rides it into the exit-failure errors, sanitized.

A session whose first request is not `initialize`, or which ends without
one, fails closed (exit 1).

### The Transport contract

Everything a child has to implement, in language-neutral terms — the
section the generated glue (`relate extension init`, [Verbs and
lifecycle](#verbs-and-lifecycle)) is a copy of. Every generated glue file
names this section as its source of truth: when the contract changes here,
a package re-scaffolds or copies this section again. There is no client
package to version, no lockfile to pin, and nothing to publish.

1. **Read the envelope.** One line on stdin, before anything else: a compact
   JSON object keyed by the manifest's flag names, each resolved to its
   declared default or to the value given on the command line. A declared
   positional rides under the exact name the manifest declares (`{"DIR": "."}` for `"positional": {"name": "DIR"}`). Nothing else
   arrives — no argv, no `--database` value, no store path.
2. **Speak JSON-RPC 2.0 over the same two pipes.** The child writes one
   request per line on stdout and reads the host's answers on stdin; ids
   correlate requests and answers, so a reader that skips a message it did
   not ask about stays correct. `initialize` is the first request, the
   id-less `notifications/initialized` follows it, and `tools/call` carries
   every unit of work.
3. **Call the five tools by name** — `write_cypher`, `read_cypher`,
   `update_schema`, `batch_cypher`, `report_output` — with the arguments of
   [The five tools](#the-five-tools). A result is the tool's JSON object
   carried as MCP `content[0].text`; a refusal is an answered JSON-RPC error
   (`-32602`), never a closed pipe.
4. **Stay inside the caps** of [The caps](#the-caps): 8 MiB per statement and
   per response line, 1000 rows per writing call, 4096 statements per batch
   call, and — under `whole-import` framing only — 128 MiB across the
   session. The `initialize` result republishes
   them (`maxStatementBytes`, `maxRowsPerStatement`, `maxStatements`,
   `maxStreamBytes`) together with the store's capacity, so a child sizes its
   chunks from the handshake instead of hard-coding numbers; a `per-batch`
   session has no whole-run cap (ADR-0598) — its bounds are the per-call
   caps and the store's live-graph limit.
5. **End quietly.** The last call is `report_output` (the run's summary);
   the child then ends its stdout and exits 0. A non-zero exit, a killed
   child, or a stream that never initializes fails the run — and under
   `whole-import` rolls the session's transaction back (exit 1).

The reference implementations of this contract ship with the repository:
`examples/mcp-client.sh` (bash, the kit a bash package inlines),
`examples/so-to-graph.py` and `examples/so-to-graph.ts` (the same walk on the
official MCP SDKs' `Client` with a transport over the pipes the child was
handed), and `extensions/relate-wire`'s `mcp::serve`/`McpChild` (Rust, the
kit both sides of the mount share).

#### Language tiers

| Tier | Languages | What the author gets |
| --- | --- | --- |
| **First-class** — `extension init --lang` | `sh`, `py`, `ts`, `rust` | The generated glue above: the envelope read, the JSON-RPC transport, a minimal client (or, for Rust, the wire kit's usage as source), a TODO-marked `walk()`, and a README quickstart — with no published client dependency to install or manage |
| **Supported by construction** | `go`, `java`, `csharp`, `swift`, `lua`, `elixir`, `ruby` | Any MCP client works: an official SDK's `Client` over a `Transport` implemented on the two pipes the child was handed (the SDKs' stock stdio transports spawn a server; here the host spawned *us*), or the raw JSON-RPC path of the five moves above. This one is the SDK's own custom-transport seam, not a Relate package |

Both tiers are the same wire; the first-class four are the ones this CLI can
generate a package for.

### The caps

The host caps what an untrusted child can make it hold, ADR-0377's
semantics — each bound a named constant, every refusal a typed error with
pinned text, each per-call refusal *before* the store write it would have
fed:

| Cap | Value |
| --- | --- |
| Statement bytes (and the same bound per response line) | 8 MiB |
| Rows per `write_cypher` call | 1000 |
| Statements per `batch_cypher` call | 4096 |
| Stream bytes across the session — `whole-import` framing only | 128 MiB |

The numbers are the wire kit's (`relate_wire`), the handshake publishes
them as `maxStatementBytes`, `maxRowsPerStatement`, `maxStatements` and
`maxStreamBytes`, and the child kit chunks its rows against them so a
first-party import refuses loudly instead of being killed.

The stream cap is scoped by the commit policy (ADR-0598): it guards the
one framing that retains work across calls — a `whole-import` session's
single transaction, whose overlay holds every write until its one commit.
A `per-batch` session retains nothing between calls, so it has no
whole-run cap at all: every call is bounded by the per-call caps, and
the retained work is bounded by the store's live-graph limit, which the
write engine enforces with a typed capacity refusal. That is what lets a
per-batch import (git-to-graph) stream a history whose wire bytes exceed
128 MiB — and lets re-running the same command complete a partially
imported store, the contract per-batch framing exists to keep.

### Handshake

The handshake is MCP's: the child's `initialize` names the revision it
speaks (`protocolVersion`) and its identity; the host answers with the
revision it serves, its capabilities and its identity, plus the mount's
own store facts; the child then confirms with the id-less
`notifications/initialized`.

Child → host (the envelope reached it first, one line on stdin):

```json
{"jsonrpc":"2.0","id":1,"method":"initialize",
 "params":{"protocolVersion":"2025-06-18","capabilities":{},
           "clientInfo":{"name":"my-importer","version":"0.1.0"}}}
```

Host → child (the `initialize` result):

```json
{
  "protocolVersion": "2025-06-18",
  "capabilities": {"tools": {"listChanged": false}},
  "serverInfo": {"name": "relate", "version": "0.13.0"},
  "freshStoreRequired": false,
  "commitPolicy": "per-batch",
  "caps": {
    "maxStatementBytes": 8388608,
    "maxRowsPerStatement": 1000,
    "maxStatements": 4096,
    "maxStreamBytes": 134217728,
    "maxRequestBytes": 50332672
  },
  "capacity": {
    "storeLimitBytes": 1073741824,
    "storeUsedBytes": 258,
    "storeRemainingBytes": 1073741566
  }
}
```

Child → host (no id: a notification, never answered):

```json
{"jsonrpc":"2.0","method":"notifications/initialized"}
```

`protocolVersion` is the MCP revision the mount serves (`2025-06-18`); a
client that names another revision is answered with this one — MCP's rule
for a version the server does not speak — and a client that cannot speak
it fails the handshake on the decode. `initialize` params without a
string `protocolVersion` are the `-32602` refusal
`invalid tools/call params: initialize requires a string
"protocolVersion"`, and the session stays uninitialized.

`maxRequestBytes` is the per-request framing cap: the statement cap plus
the JSON envelope allowance, derived by the wire kit's one function
(`request_bytes_cap`), which the host's capped line read uses too. A
statement of exactly `maxStatementBytes` therefore always fits one
request line.

### Store capacity

The handshake publishes the host-owned store's capacity — the engine's
live-graph accounting (ADR-0042), read through `Database::memory_usage`
— so an importer can size its work against the budget it is filling
before it writes.

| Field | Meaning |
| --- | --- |
| `storeLimitBytes` | The configured live-graph + index cap in bytes. `18446744073709551615` (`u64::MAX`) means unlimited — the engine's zero-cap spelling, published as a bound so one derivation covers both cases |
| `storeUsedBytes` | The store's live logical bytes at the handshake |
| `storeRemainingBytes` | `storeLimitBytes - storeUsedBytes`, saturated at zero |

All three are raw-byte `u64`s, and `storeUsedBytes == storeLimitBytes -
storeRemainingBytes` holds whether the store is capped or not. The
numbers are the store's committed state: the host reads them from the
`Database` it owns after each writing call, never from the child's
requests.

Every `write_cypher` and `batch_cypher` result repeats the remaining
side after its write, so a child needs no second call to learn what it
has left. Subtracting two results gives exactly the bytes its own calls
cost:

```text
usage between calls = storeRemainingBytes(before) - storeRemainingBytes(after)
```

Under `per-batch` every writing call commits, so the number moves per
call. Under `whole-import` the store holds the session's writes in one
transaction until the session's commit, so the numbers stay at the
handshake's reading for the whole session; a child that needs per-call
feedback declares `per-batch`.

After the handshake the host serves `tools/list` and `tools/call`. A
`tools/call`'s `arguments` is an object (absent or `null` is the empty
object); `null` is absent for every optional member (`parameters`,
`parameters.rows`, `starters`), including on `report_output`. A
message without an id is a notification and is read and ignored;
`notifications/*` are the only methods that may omit the id — a `tools/call`
without one is fatal (`the MCP request 'tools/call' carries no id; only
notifications may omit it`), because a child waiting for an answer it can
never get would hang the session. The tool names, the `tools/list` result,
the MCP revision, and the JSON-RPC record shapes are the wire kit's single
home (`relate_wire::mcp`); the child-side client kit is `McpChild` in
that module.

### The five tools

Result content is the tool's JSON object carried as MCP
`content[0].text` (`{"content": [{"type": "text", "text": "<json>"}],
"isError": false}`). `tools/list` marks `read_cypher` and
`report_output` with `readOnlyHint: true`; `write_cypher` and
`batch_cypher` carry `destructiveHint: true`, `read_cypher`,
`update_schema` and `report_output` carry `destructiveHint: false`. The
child reads each response under the same 8 MiB record
cap it writes its requests under, so a result must fit one line.

| Tool | Params | Result content | Notes |
| --- | --- | --- | --- |
| `write_cypher` | `{statement: string, parameters: object}` | `{counts: {...}, storeRemainingBytes: u64}` | `parameters` feeds `query_with_params`; a `rows` array feeds `$rows` — the importer shape, one call per chunk. Counters are the shared wire vocabulary (`nodes_created`, …). `storeRemainingBytes` is the store's budget after the write (see [Store capacity](#store-capacity)) |
| `read_cypher` | `{statement, parameters}` | `{columns: string[], rows: array}` | Classified through `EXPLAIN`'s plan-derived type, so an `OPTIONAL MATCH` read passes (the pattern's optionality never changes the class); a non-read statement is refused with `Only MATCH queries are allowed for read-query` |
| `update_schema` | `{statement: string}` | `{created: string[]}` | DDL (indexes, constraints), guarded by the plan's own type through `EXPLAIN`: a data write or a read is refused with `Only DDL queries are allowed for update-schema` before it touches the graph. `created` is the set difference of the `SHOW INDEXES` / `SHOW CONSTRAINTS` names across the call |
| `batch_cypher` | `{statements: [{statement, parameters}]}` | `{results: [counts…], storeRemainingBytes: u64}` | All statements in ONE transaction (one per call under `per-batch`; the session's one transaction under `whole-import`). A failing statement is atomic per call: `per-batch` rolls the call back and answers `-32602`; `whole-import` ends the run (the session's one transaction cannot roll a single call back) with `the extension MCP batch failed inside the whole-import transaction: <detail>`, so nothing commits. `storeRemainingBytes` is the store's budget after the call |
| `report_output` | `{text: string, starters?: string[]}` | `{}` | The run's summary: the host stores text + starters and prints/hands them off through `print_summary` and the REPL handoff |

### Traps and framing

The host owns the store lifecycle: the `requires-fresh-store` check runs
before the child spawns (and its fact is published in the initialize
result); the manifest's commit policy
frames the session through the shared write layer (`per-batch` commits
each writing call, `whole-import` opens one transaction around the whole
session and closes it at the end); the run ends with the same summary
rendering, interactive handoff and final checkpoint. There is no
begin/end transaction tool — external transaction control is not
exposed.

The child's exit is classified at the request stream's end, inside that
framing: a child that completes its tool calls and then exits non-zero
fails the run and — under `whole-import` — rolls the session back, so a
failed run never leaves a committed store.

The caps bound every call: the statement byte cap, the rows-per-statement
cap, the statements-per-call cap, the whole-import stream cap (scoped by
the commit policy — a `per-batch` session runs uncapped across the
session, ADR-0598), the per-request
framing cap (derived from the statement cap plus its JSON envelope
allowance), and — in the response direction — the statement cap one
response line may carry (the same 8 MiB the child's capped response read
runs under, so a result the child could not read is refused instead of
written). Every payload is checked before it reaches the engine. A
per-call cap, an unknown tool, a bad payload, a read or DDL refusal, and
an engine failure are JSON-RPC error responses:

| Situation | JSON-RPC code | Message |
| --- | --- | --- |
| A line the strict decode refuses (not JSON, a missing required member such as `jsonrpc` or `method`, an unknown member) | `-32700` | `malformed JSON-RPC message: <detail>` |
| A request that is not JSON-RPC 2.0 | `-32600` | `unsupported JSON-RPC version '<version>'` |
| An unknown (non-notification) method | `-32601` | `unknown method '<method>'` |
| An unknown tool | `-32602` | `unknown tool '<name>'` |
| A malformed `tools/call` payload (including a non-object `arguments`: `"arguments" must be an object`) | `-32602` | `invalid tools/call params: <detail>` |
| The statement byte cap | `-32602` | `the statement exceeds the <n>-byte statement cap` |
| The rows cap | `-32602` | `the call carries <n> rows, over the <n>-row cap` |
| The statements cap | `-32602` | `the call carries <n> statements, over the <n>-statement cap` |
| A read of a writing/schema statement | `-32602` | `Only MATCH queries are allowed for read-query` |
| A data write or read through `update_schema` | `-32602` | `Only DDL queries are allowed for update-schema` |
| A tool result over the response line cap | `-32602` | `the tools/call result would exceed the <n>-byte response cap` |
| An engine refusal | `-32602` | `engine error: <engine text>` |

The per-request framing cap (`maxRequestBytes`), the whole-import stream
cap (a `per-batch` session is never refused on it — its retained work is
bounded by the store's live-graph limit, ADR-0598), a
request that needs an answer but carries no id, a failed `batch_cypher`
under `whole-import`, a session that never initializes, and a child that
writes no first request within ten seconds are fatal: the host kills and
reaps the child (`the extension MCP request exceeds the <n>-byte record
cap`, `the extension MCP request stream exceeds the <n>-byte
whole-import stream cap; window the import or move the package to
per-batch framing`,
`the MCP request '<method>' carries no id; only notifications may omit
it`, `the extension MCP batch failed inside the whole-import transaction:
<detail>`, `the extension child ended its MCP session without an
initialize request`, `the extension wrote no MCP request within 10s`).

The read deadline bounds the handshake window only: the host waits at most
ten seconds for the child's first request line, so a child that holds its
pipes and writes nothing fails the run with its own refusal instead of
hanging it. Once that first request has arrived the session is established
and later reads block without a bound — a child may do arbitrarily
expensive work (a whole tree walk, a full `git log`) before its first tool
call without being killed. Streaming rows as you collect them remains the
recommended pattern, but it is not required to survive the deadline. The
`check` verb differs deliberately: as a diagnostic it applies the same
ten-second bound to every stage, while the mount applies it only to the
handshake. A child waiting for an answer the host will never write — an
id-less non-notification — is likewise turned into a failure instead of a
hang.

## Host execution

The `run` verb dispatches into the host, which runs the same import
lifecycle the CLI's compiled-in importers used (ADR-0430 §7):

1. **Open the host-owned store** — the `:memory:` default, or the target
   an explicit `-d`/`--database` named. The child is never told either.
2. **Fresh-store check** — a `requires-fresh-store` action refuses a
   target that already holds nodes *before* the child spawns, so a
   refusal costs no child: `the extension '<name>' requires a fresh
   store, but the target holds N nodes` (exit 1).
3. **Spawn and admit** — spawn the executable (an unreadable or
   non-executable path is the spawn-time refusal, exit 1), write the
   envelope, then drive the JSON-RPC session: the child's requests are
   answered until its stdout ends, every writing call runs through the
   shared write layer under the manifest's commit policy, and
   `report_output` supplies the summary.
4. **The summary** — the child's one-line result, then each starter
   indented two spaces, printed through the host's sanitization.
5. **Handoff and exit** — an explicit `--database` exits after the
   summary (a persistent target takes its final checkpoint); an omitted
   one opens the interactive shell on a TTY with the graph and the
   starters in it (ADR-0286), or exits on a non-TTY.

The commit policy is the manifest's, and the whole session runs inside it:
`whole-import` frames everything in one explicit transaction, so any
failure rolls the entire import back (ADR-0157); `per-batch` commits each
writing call as it lands, so every call before a failure stays committed
(ADR-0392). A `write_cypher` call carrying zero rows writes nothing — no
chunk, no transaction.

## Errors and exit codes

ADR-0430 §5's split, the CLI's closed map:

| Exit | Class | When |
| --- | --- | --- |
| `0` | success | The session ended clean (with or without a report) |
| `2` | usage | The invocation was malformed before anything ran: a manifest problem (unknown kind/field, a collision, an escaping executable, a protocol this host does not speak, a duplicate or store-spelling flag), a flag problem (unknown flag, a value that does not parse as its kind), an uninstalled name, a missing name, a registry load refusal |
| `1` | runtime | The work was invited and failed: a protocol violation (a request before `initialize`, an id-less request that needs an answer, a fatal framing or whole-import stream cap), a non-zero child exit, a killed child, a failed `batch_cypher` under `whole-import`, a fresh-store refusal. Per-call refusals (a malformed line, an unknown method, an unknown tool, a cap on one payload, a read or DDL guard, an engine failure) are answered as JSON-RPC errors and do not fail the run |

A runtime failure renders as one `Error:` line and exits 1; a usage
error renders the refusal, the relevant synopsis (`run`'s own, or the
action's — manifest data, sanitized), an optional `Did you mean` line
drawn from the action's own flag table, and the help hint, and exits 2.
The action-scope synopsis is rendered from the manifest (the action's
`Usage: relate run <name> [DIR] [--flag VALUE] …` line), and every
manifest- or child-authored fragment prints through the host's
sanitization, so a package author can never forge a second line, ANSI, or
control characters into the host's output.

The uninstalled-name refusal is pinned byte-for-byte (ADR-0429 §7,
ADR-0840) — discovery lists what is installed, it never fetches and
never claims the channel carries the name:

```text
Error: no installed action 'git-to-graph' — 'relate extension list --available' lists the channel's packages; 'relate extension install git-to-graph' installs one
Usage: relate run <name> [flags]
Run 'relate run --help' for more information.
```

## Verbs and lifecycle

Two verbs are the extension program's reserved words (ADR-0429 §1):
`run` — the mount, this surface — and `extension` — the lifecycle verb
(ADR-0431, LABS-469):

```text
relate extension init <name> [--lang sh|py|ts|rust]
relate extension install <name> [--github REPO@TAG|@SHA] [--url URL]
                               [--from DIR|URL] [--version V] [--force]
                               [--re-approve | --approve SHA]
relate extension list [--available | --trust]
relate extension remove <name> [--forget-pin]
relate extension check <dir>
```

Both ship with this CLI. `extension` is a recognized command word in
every build — without the `extensions` feature it answers with the
not-included error (ADR-0104). `init`, `list`, `remove` and `check` ride
`extensions` (dependency-free); `install` and `list --available` ride
`extension-install` (`full` and `agent`, never `minimal` — the network
dependencies gate the install verbs only).

`init` scaffolds a package in the working directory: `<name>/` with the
manifest, the executable of `--lang` (`sh`, `py` — the default — `ts` or
`rust`) and a README quickstart. The executable is the language's minimal MCP
client generated inline — the [Transport contract](#the-transport-contract)'s
glue, a TODO-marked `walk()`, and no published client dependency — so the
directory is installable and runnable as it is:

```text
relate extension init my-ext            # ./my-ext/{extension.json,my-ext.py,README.md}
relate extension install my-ext --from ./my-ext
relate run my-ext -d ./store
```

The generated manifest declares the command stratum, the name, version
`0.1.0`, this host's MCP revision as `protocol`, one sample flag (`--name`,
default `there`) and the `per-batch` commit policy; the author extends it
as the walk grows. The sample `walk()` binds that flag end to end — the
envelope value becomes a Cypher parameter and the read's result is the
summary — so the contract an author must get right is demonstrated, not
just described. The
directory is created fresh — an existing one is a refusal (exit 1), never a
merge — and a failed scaffold leaves nothing behind. The name is held to the
installer's one package-name rule — a single directory segment — and never a
reserved command word; a bad name, an unknown `--lang` or a missing name is a
usage error (exit 2).
The [author guide](authoring.md) walks the full loop. The host still ships with
zero installed extensions, and a hand-placed directory under the XDG
extensions dir works. The contract (ADR-0431, ADR-0449): first-party is
the release channel and its one signing root (`extensions.json` beside
`releases.json`, SSHSIG like `upgrade`); `--github REPO@TAG|@SHA` installs
a package from a GitHub release pinned to a commit (below); `--from DIR` installs an
unpacked package directory offline — the CI and air-gap path, the
executable resolving inside the directory it names (an
intermediate-directory symlink is a refusal), and `--from URL` the same
loose-files layout over the network — the URL names the manifest (a last
path segment ending in `.json`) or a path `extension.json` is appended
to, a pasted `github.com` `blob`/`tree` URL is rewritten to its raw form
first (a GitHub page that names no content — a bare repository URL, a
URL stopped at the verb — is refused with the form that works), and the
executable is fetched from the manifest's own folder or a
relative subfolder of it (an empty or escaping path is a refusal before
the executable fetch; third-party tier, the same transport gate as `--url`);
`--url URL` is the
explicit third-party trust act, https only — a non-https URL is a usage
error before any fetch; every install runs the same manifest, protocol
and collision checks and records provenance; nothing pre-seeds, nothing
auto-installs.

### The GitHub pin tier (`--github`)

`--github OWNER/REPO@TAG` and `--github OWNER/REPO@<FULL-COMMIT-SHA>`
install a package from a GitHub release. There is no signature root for
a third-party repository, so the pin is the trust: the first install
records exactly which commit a tag resolved to and which bytes the
platform asset had, and every later install is compared against that
record.

- **An untagged `OWNER/REPO` is a usage error** — a repository without a
  pin is a moving target — as is anything that is not `owner/repo@ref`.
  A 40-hex value after `@` is read as the commit pin.
- **Resolution** (before the package itself is fetched): the REST API's
  commit lookup resolves the tag to its commit (`GET
  /repos/OWNER/REPO/commits/TAG`), and the release-tag lookup yields the
  release's assets (`GET /repos/OWNER/REPO/releases/tags/TAG`). The
  package asset is the one whose name matches the first-party
  convention `<name>-<version>-<os>-<arch>.tar.gz` for the host platform
  and the requested package name; zero or several candidates refuse. Its
  SHA256 is GitHub's own recorded `digest` (`sha256:<hex>`); an asset
  without one refuses. A `@commit` pin scans the newest 100 releases for
  the tag that targets that commit; none or several refuse.
- **The trust store** is the per-user file
  `$XDG_CONFIG_HOME/relate/extensions-trust.json` (falling back to
  `~/.config/relate/extensions-trust.json` through the
  config-dir rule), a flat object keyed by extension name, each entry
  `{repo, tag, commit, assetSha256}`. The first install records its pin;
  the invocation is the approval. The store is read *before* any
  package fetch and it outlives `remove`, so removing the package and
  reinstalling cannot bypass the pin. A pin is recorded only once its
  package has landed: a failed install leaves the store byte-identical
  to before the attempt.
- **A moved pin refuses before any fetch**: when the same tag resolves
  to a different commit, or the asset's SHA256 changed, the install
  exits 1 naming the recorded pin beside the resolved one. Nothing is
  downloaded and nothing lands.
- **Re-approval** is explicit: `--re-approve` accepts whatever the pin
  resolves to now, and `--approve <FULL-COMMIT-SHA>` accepts only a
  resolution whose commit is exactly that SHA. Either way the new asset
  must verify against its resolved SHA256 first; only then is the
  recorded pin updated. A reinstall with the identical pin succeeds
  without either flag.
- **Inspecting and clearing** are offline, dependency-free operations:
  `relate extension list --trust` prints every recorded pin (name,
  repo, tag, commit, asset SHA256), and `relate extension remove
  <name> --forget-pin` clears one. A plain `remove` keeps it.
- **The download** rides the same probe-then-fallback route as the
  first-party channel: the direct
  `https://github.com/OWNER/REPO/releases/download/<tag>/<asset>` URL,
  falling back to the authenticated API asset route on a typed 404 with
  `GITHUB_TOKEN` set (`RELATE_RELEASE_DOWNLOAD_URL` and
  `RELATE_GITHUB_API_URL` are the documented mirror and test
  seams). The downloaded bytes must match the resolved SHA256 before
  anything unpacks.
- **Provenance**: the marker records the tier `github-pin`, the source
  `OWNER/REPO@TAG`, and the pin (`repo`, `tag`, `commit`, `assetSha256`)
  itself. `extension list` shows the tier; the loud install line names
  the repository, the tag and the commit.

The result is the tier ladder's fourth rung: first-party (the signed
channel), github-pin (a commit-pinned GitHub release), third-party
(`--url` and `--from URL`, unsigned — the invocation is the act), local
(`--from DIR`, the directory is the act).

The importer extraction has landed (ADR-0431 §11): `fs-to-graph` and
`git-to-graph` are first-party extension crates speaking MCP stdio — the
channel's first real content. The crates live in the workspace's
`extensions/` group
(the placement ADR-0431 §11 records), each with its committed
`package/extension.json` beside its source — the manifest the release
pipeline will pack beside the built executable, and the one manifest the
CLI e2e installs and drives (`surfaces/relate-cli/tests/integration/e2e_fs_to_graph.rs`
and `surfaces/relate-cli/tests/integration/e2e_git_to_graph.rs`, the per-subject
importer suites).
Two summary deltas the wire forces on the importers, recorded here because
the e2e pins them: the child's summary names its target `the store` (the
child never sees the store path, ADR-0430 §6), and the closing pointer to
the question catalog rides as the summary's last starter (the summary
record's shape: text, then starters).

### The check verb

`relate extension check <dir>` runs a package directory through the
stages the mount itself needs, in the mount's order, printing one line per
stage and stopping at the first failure:

| Stage | Passes when | Failure class (exit) |
| --- | --- | --- |
| `manifest` | `extension.json` is present, decodes strictly, the executable stays inside the package directory, the mount name is not a reserved command word, and the manifest is a grammar the mount accepts (the `protocol` this host serves, no duplicate or store-shadowing flag names) | 2 |
| `executable` | the declared file exists, is a regular file, and carries the exec bit | 2 |
| `spawn` | the child starts over the mount's std pipes and takes its request envelope (the flag table's defaults) | 1 |
| `initialize` | the child's first request is `initialize`, names the MCP revision this host serves, and is answered with the mount's own `initialize` result | 1 |
| `notifications/initialized` | the child confirms the handshake with MCP's id-less notification | 1 |
| `tools/list` | the check serves the shared [tool table](#the-five-tools); a `tools/list` request is answered with it and a `tools/call` must name one of its tools | 1 |

A codec package runs `manifest` (its `protocol` must be `relate-codec/1`),
`executable`, and then one `initialize` stage — the `relate-codec/1`
handshake an open runs, the child's answer naming the manifest's `name`
and `version` —
which prints `initialize: ok (relate-codec/1, format <format>, files <ext>, …)`.

A clean run then closes with one status line about the package's recorded
GitHub pin ([ADR-0449](../../adr/0449-github-install-trust-pins.md)):

| Line | Meaning |
| --- | --- |
| `pin: approved (repo@tag commit …)` | the provenance marker's pin is exactly the [trust store](#the-github-pin-tier---github)'s recorded approval for this extension |
| `pin: drifted (…)` | the marker's pin is not the approval — a moved tag, a changed asset, or no entry at all; the line names both sides and the `--re-approve` command |
| `pin: not from a GitHub source (first-party \| third-party \| local \| unmarked)` | the package did not arrive by the `--github` tier, so there is no pin to compare |
| `pin: unknown (…)` | the marker or the trust store could not be read (or a `github-pin` marker carries no pin); the refusal is named, never worn as one of the states |

The pin line is a report, never a stage: **it does not change the exit
code**. A drifted pin still mounts — the installed bytes are the ones that
were approved and the mount never consults the marker — so the check keeps
answering "would this package mount". Drift is refused where it matters,
before any fetch, by `install --github`'s pin comparison (the remedy the
line names).

The verb opens no store, writes nothing and runs no tool: the handshake it
answers publishes an empty, unlimited capacity, the session ends once the
tool table is served, and the child's own walk never runs. Its two local
reads — the package's provenance marker and the per-user trust store — are
files, never a graph store, and nothing is fetched. So a check cannot touch
any store, needs no network, and proves the mount contract rather than the
import. It is **not a sandbox**: stages `spawn` through `tools/list` start the
package's own executable as a child process of the calling user, so a package
runs its startup code (everything before it answers the handshake) during a
check. Check only a package you would run. No `--database` is accepted — the directory is the whole
invocation.

Exit codes are the split of [Errors and exit codes](#errors-and-exit-codes): **2** for the package's
declaration and contents (the two stages above it), **1** for what it does
when run, **0** when it would mount. Each expected request waits at most
ten seconds — the same value the `run` mount's handshake window uses, but
applied here to every stage because the check is a diagnostic — so a child
that writes nothing fails its stage instead of hanging the verb. A clean
package prints:

```text
$ relate extension check ./greet
manifest: ok (greet 0.1.0, protocol 2025-06-18)
executable: ok (run.sh)
spawn: ok
initialize: ok (MCP 2025-06-18, server relate 0.13.0)
notifications/initialized: ok
tools/list: ok (the shared tool table: 5 tools; the extension calls 'report_output')
pin: not from a GitHub source (unmarked)
```

## The channel and its publisher

The first-party channel is this repository's release channel
(ADR-0431 §1): "first-party" means *published here*, nothing else —
one signing root (the release key that also signs `SHA256SUMS`),
one route machinery (`upgrade`'s probe-then-fallback), one os/arch
vocabulary shared with the platform binaries the upgrade picks. The
index and the packages are release artifacts:

- **The index** — `extensions.json` and its SSHSIG signature
  `extensions.json.sig` at the website root beside `releases.json`,
  written only by the release pipeline
  (`.github/scripts/publish-extensions-json.sh`, run by
  `publish-extensions-json.yml`), never hand-edited. It is a full
  snapshot regenerated from the live release list on every publish and
  backfill (the ADR-0250 §6 publisher contract), and it is signed or
  not published at all. Each package row's `hidden` is the newest
  published version's manifest `hidden` (false when the manifest has no
  such key); a non-boolean `hidden`, or assets of one release that
  disagree on it, refuse the publish.
- **The packages** — one GitHub release per package version, tagged
  `relate-extensions-<name>-<X.Y.Z>`, carrying the per-platform
  tarballs `<name>-<X.Y.Z>-<os>-<arch>.tar.gz` as assets (`os`/`arch`
  in the channel scope: `darwin`/`linux`, `amd64`/`arm64`). A package
  release bumps only its index row; the CLI release need not move
  (ADR-0431 §8). The publisher refuses anything that breaks the
  convention — an unparseable tag, an off-convention asset name, a
  tarball whose manifest names another package — never a silently
  partial index.
- **The release path** — the manual dispatch
  `.github/workflows/release-extensions.yml` builds the listed
  package (one row of `distribution/extension-packages.json`: the
  package name, the crate directory that builds its executable, and
  its `extension.json`) for the four channel platforms, signs and
  notarizes the darwin executables (the CLI binary's own machinery),
  packs the ADR-0431 §2 tarballs, tags after green builds, cuts the
  release, then chains the index publisher and the website deploy.

The package table lists the first-party packages
(`distribution/extension-packages.json`: command packages such as
`fs-to-graph` and `git-to-graph`, ADR-0431 §11, and folder codecs such as
`storage-codec-structured`, ADR-0834) — the rows the release workflow's
dispatch resolves. The channel itself opens with no published index at
all: until the first publisher run the website file does not exist and
`extension list --available` fails closed with the missing-index
refusal; once the pipeline has published (a release or the backfill
dispatch), the same command answers the signed catalog — an empty
`packages` list until the first package release, then one row per
released package — and `extension install <name>` answers the
unknown-package refusal naming the channel until that package's first
release.

Compatibility: the manifest's `protocol` — the MCP revision for `command`
packages (`2025-06-18`, ADR-0447) or `relate-codec/1` for `codec` packages
(ADR-0834 §5) — is the only coupling between a host and a package, not the
CLI version nor the release tag. The host and a package rev freely while
both name the same revision; a revision bump is a new string, and old hosts
fail closed on the mismatch, naming both (ADR-0431 §8, ADR-0447 §2).

## Telemetry

A `run` reports command `run`, action `extension` — never the installed
action's name (ADR-0429 §9, ADR-0079's anonymity rule). Builds without the
`telemetry` feature (the `agent` and `minimal` bundles) record and send
nothing.

## The `ideas` package

A first-party, `hidden` command-kind package (crate `extensions/relate-ideas`):
a small linked idea store inside the host's store. It parses and runs like any
extension but appears in no `run` listing and no did-you-mean. The child links
no `Database` and no surface; every verb is `read_cypher` / `batch_cypher`
through the wire kit, and the summary goes out through `report_output`.

```bash
relate extension install ideas --from extensions/relate-ideas/package
relate run ideas -d ideas.rl --command seed
```

Flags (the manifest's table; `commit` is `per-batch`):

| Flag / positional | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `--command` | string | `list` | The verb: `add`, `link`, `related`, `list`, `show`, `seed` |
| `idea` (positional) | string | absent | The idea title: the new title for `add`, the source for `link`, the subject of `related` / `show` |
| `--tag` | repeatable | none | `add`: tags to attach (at most 8; lowercase `a-z 0-9 - _`, at most 32 characters). `list`: filter by one tag |
| `--to` | string | empty | `link`: the target idea (required for `link`) |
| `--as` | string | `RELATED_TO` | `link`: the link type, one of `RELATED_TO`, `INSPIRED_BY`, `COMPLEMENTS`, `VARIANT_OF`, `SAME_DATA` (case-insensitive; `-` or space read as `_`) |
| `-d`, `--database` | host flag | `:memory:` | The store; see [Host execution](#host-execution) |

Verbs:

| Verb | Contract |
| --- | --- |
| `add <title> [--tag t]...` | Creates `(:Idea {name})` and `(:Tag)` / `[:TAGGED]` edges in one atomic batch. Titles are trimmed, 1-120 characters, no control characters, unique case-insensitively; adding an existing title only adds tags |
| `link <a> --to <b> [--as T]` | `MERGE`s `(a)-[:T]->(b)`; both ideas must exist (case-insensitive lookup), no self-links; idempotent |
| `related <idea>` | One line per link, `-> TYPE other` outgoing and `<- TYPE other` incoming |
| `show <idea>` | Summary, category, tags and links |
| `list [--tag t]` | Titles with categories, ordered by title, at most 200 rows |
| `seed` | One atomic batch of `MERGE`s loading the embedded seed set (34 ideas, 46 links: title, one-line summary, category and the links between them). Re-running refreshes and never duplicates |

Output: the first line is the report's summary; row lines ride the report's
`starters`, which the host prints one per line, indented, through its
sanitizer (no ANSI or control characters reach the terminal). A user mistake
(unknown idea, bad tag, off-vocabulary link type, unknown verb) fails the run
with the message on stderr and exit 1. The seed's idea nodes carry
`source: 'seed'`; user-added ones `source: 'user'`.

## Examples

[authoring.md](authoring.md) — the author guide: the `init → edit → check →
install --from → run` loop, the language tiers, the worked scaffold, a
worked failing check with its fix, publishing, and the manifest fields to
grow; the check verb's six stages and exit-code split are
[above](#the-check-verb). [install.md](install.md) — the install guide: the
trust tiers, what the loud install line and the provenance marker mean, and
`list`/`remove`.

[quickstart.md](quickstart.md) — scaffold a package or copy a shipped
template, `extension install --from`, `relate run`, and read the graph
back: the shipped example in bash, Python and TypeScript
(`examples/so-to-graph.sh|.py|.ts`). All three walk the live Stack Exchange
API (a live Stack Overflow corpus), so they need network access
and a fresh store, and CI gate them for syntax only — [`scripts/check-extension-examples.sh`](../../../scripts/check-extension-examples.sh)
(`bash -n` both shell files and the inlined-kit pin, `python3 -m
py_compile` plus the example's parse path when the `mcp` SDK is installed,
`node --check` after a type strip). The offline, executed coverage is the
fixture suites below: the shipped children are not run in CI.

[examples/run.md](examples/run.md) — author and install a fixture
package, run it into a store, and query the result. Its runnable form is
the end-to-end suite
[`surfaces/relate-cli/tests/integration/e2e_run.rs`](../../../surfaces/relate-cli/tests/integration/e2e_run.rs),
which runs the same fixture child through the real binary in CI (the
wire-driven tests are unix-gated, like the host and protocol suites).

[examples/ideas.md](examples/ideas.md) — the `ideas` package end to end. Its
runnable form is the crate's unit suite
(`cargo test -p relate-ideas`: the verbs through a recording host, the seed
asset's parse, the manifest's agreement with the child).

[examples/folder-codec.md](examples/folder-codec.md) — install the
test-only `lines` codec, open a folder with `--snapshot-format`, edit,
reopen by the recorded codec, and see a commit the codec cannot write
back refused. Its runnable forms are the end-to-end suites that build and
install the same child:
[`e2e_folder_codecs.rs`](../../../surfaces/relate-cli/tests/integration/e2e_folder_codecs.rs),
[`e2e_folder_codec_gate.rs`](../../../surfaces/relate-cli/tests/integration/e2e_folder_codec_gate.rs)
and
[`e2e_serve_folder_codec.rs`](../../../surfaces/relate-cli/tests/integration/e2e_serve_folder_codec.rs).

[examples/mcp-mount.md](examples/mcp-mount.md) — the MCP stdio mount's
line protocol: the envelope, the `initialize` handshake and its
confirmation, and the five tools. Its runnable form is
[`surfaces/relate-cli/tests/integration/e2e_extension_mcp.rs`](../../../surfaces/relate-cli/tests/integration/e2e_extension_mcp.rs)
plus the compiled fixture child the suite installs.
