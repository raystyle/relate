---
type: adr
area: ecosystem
claim: a705bdabeb0f2148d3e3863a062f4e765f42161d
date: 2026-12-02
deciders: the maintainers
name: 0750-android-aar-artifact
status: accepted
tags:
  - clients
  - ffi
  - maven
  - release
title: Android ships as a second Maven Central artifact, an AAR of 64-bit natives
REFERENCES:
  - "[[adr/0490-java-bundled-natives]]"
  - "[[adr/0704-maven-central-publishes-with-every-release]]"
  - "[[adr/0630-maven-central-automatic-publish]]"
---

# 0750. Android ships as a second Maven Central artifact, an AAR of 64-bit natives

## Context

The Java client ([ADR-0490](./0490-java-bundled-natives.md)) ships JVM jars
that carry five desktop natives under `native/<key>/`, extracted at first
use; the jars publish to Maven Central with every release
([ADR-0704](./0704-maven-central-publishes-with-every-release.md)). None of
that runs on Android: the desktop natives are glibc or Mach-O, an APK ships
its libraries under `jniLibs/<abi>/` and loads them by name, there is no
writable `user.home` to extract into, and the Android Gradle Plugin ignores
native resources inside plain jars.

An outside reporter has shown the engine needs no source change: the FFI
crate cross-compiles for the Android targets with cargo-ndk, and the Java
client works from Kotlin through JNA's Android artifact after one change to
the library loader (load by name on Android). What is missing is a published,
supported artifact and the build that produces it.

Platform constraints as of this decision: Google Play requires apps with
native code to ship 64-bit libraries and, for updates from 2027-02-01, to
support 16 KB memory pages; NDK r28 and newer link 16 KB-aligned by default.
Android emulator images from API 31 on are 64-bit only. Rust tracks the
latest LTS NDK for its Android targets.

## Decision

**Publish an Android archive (AAR) as a second Maven Central artifact,
built from the Java client's existing sources, carrying 64-bit natives
only.**

1. **Coordinate and shape.** A new artifact beside the existing one, in the
   same group, packaged as an AAR: a manifest, the client classes, and
   `jni/<abi>/librelate_ffi.so` for `arm64-v8a` and `x86_64`. The classes
   are the Java client's own, compiled from the same sources, never forked;
   the JVM jars and their natives are untouched.
2. **Loader.** On the Android runtime the loader returns the library name
   and lets JNA resolve it from the APK's native directory; every other
   platform keeps the documented override, bundled-resource and cache order.
   The platform table stays desktop-only: Android is detected from the
   runtime, not added as a row.
3. **JNA.** The AAR depends on JNA's Android artifact (type `aar`), which
   carries JNA's own per-ABI native, and excludes the JVM jar. The version
   is the one the Java client pins.
4. **ABIs.** `arm64-v8a` (devices) and `x86_64` (emulators). No 32-bit
   ABIs: Play does not require them, and the engine targets 64-bit atomics
   and address space.
5. **Toolchain.** The native build is a release leg modelled on the
   XCFramework legs: one leg per Rust target, a pinned NDK of r28 or newer
   (16 KB alignment by default), cargo-ndk, stripped output, a checksum
   sidecar, and a CI assertion that every shipped library's load segments
   are 16 KB aligned. The AAR is assembled from the leg outputs without the
   Android SDK or Gradle (an AAR is a zip with a fixed layout), then signed
   and uploaded to the Central Portal by the existing Maven Central job, as
   a bundle in the Maven repository layout (the Maven plugin has no AAR
   packaging).
6. **Minimum API level.** The target is API 26, about 99% of active
   devices; the shipped value is the lowest of 26, 28, 29 and 31 for which
   the build and the emulator smoke below both pass. The outside report
   verified API 31 only, which is the fallback.
7. **Verification.** JVM unit tests drive the loader's Android branch
   through an injectable runtime probe; CI runs the x86_64 library on an
   emulator and executes a query through the packaged classes.

## Alternatives considered

- **Add an Android classifier to the existing jar.** Rejected: Gradle's
  Android plugin consumes native libraries from AARs, not from jar
  resources, and the fat jar would grow by two more natives for every JVM
  user.
- **A Gradle module on the Android Gradle Plugin.** Rejected for now: it
  puts Gradle and the Android SDK into the release path for a package that
  is classes plus two libraries; the zip layout is stable and checkable.
  Revisit if the AAR grows resources or code generation.
- **Publish only the shared library as a release asset.** Rejected as the
  sole delivery: every consumer would repeat the build recipe and loader
  patch; the assets may still ride the release for C ABI users.
- **Ship 32-bit ABIs.** Rejected: the audience that needs them shrinks every
  year, Play does not require them, and each ABI adds a library and a CI leg.
- **A separate native wrapper instead of JNA.** Rejected: clients wrap the
  C ABI through their one existing binding, not a parallel one.

## Consequences

- Android apps depend on one coordinate and need no build recipe; the
  library is 24.8 MB stripped for arm64-v8a (about 9.8 MB gzipped; the AAR
  with both ABIs is 20.5 MB). Measured levers on arm64: `opt-level = "s"`
  21.6 MB, `"z"` 18.6 MB, dropping the Parquet feature 18.4 MB (15.7 MB
  with `"s"`). `panic = "abort"` is not an option: the C ABI's
  `catch_unwind` contract needs unwinding. A size pass applying them is a
  follow-up, not a precondition.
- A release gains two Rust legs and an assembly step, and its Maven job
  publishes a second artifact with the same credentials and signing.
- Consumers need the Android Gradle Plugin 8.5.1 or newer so their package
  keeps uncompressed libraries on the 16 KB zip alignment; the docs say so.
- The pinned NDK, the API level and the alignment assertion are the
  maintained surface: a new LTS NDK is a deliberate bump, not drift.
