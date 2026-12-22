#!/usr/bin/env python3
"""Tests for the Chocolatey package's install template
(distribution/chocolatey/tools/chocolateyinstall.ps1, ADR-0659). The
template is a definitions-plus-one-entry-call PowerShell script, so these
checks are source shape — the one layer that runs on every host, beside
the Scoop and winget template tests. The Windows-only executions (the
packed package's own install) live in the publish-registries workflow;
distribution/install.ps1's harness runs on Windows alone.

Run: python3 scripts/tests/test_chocolatey_install.py
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

from script_loader import ROOT

TEMPLATE = ROOT / "distribution" / "chocolatey" / "tools" / "chocolateyinstall.ps1"
ENTRY = "Install-RelateChocolatey"
TEXT = TEMPLATE.read_text()
# The canonical fragment that installs the verified binary: the stage-and-swap
# shared with install.ps1 (the install harness's drift guard holds the copies).
INSTALL_CALL = "Install-RelateBinary -Source $downloadPath"


def position(needle: str) -> int:
    """Locate a template fragment, failing loudly when it is absent: a
    missing fragment must not compare as -1 and pass an ordering check."""
    index = TEXT.find(needle)
    if index == -1:
        raise AssertionError(f"{needle!r} missing from the template")
    return index


class TemplateShape(unittest.TestCase):
    """The install script loads as definitions, then installs once."""

    def test_definitions_then_exactly_one_entry_call(self) -> None:
        lines = [line.strip() for line in TEXT.splitlines() if line.strip()]
        self.assertEqual(lines[-1], ENTRY)
        self.assertEqual(lines.count(ENTRY), 1)
        self.assertTrue(any(line.startswith("function ") for line in lines))


class SignatureGate(unittest.TestCase):
    """A downloaded binary with no valid Authenticode signature never
    reaches the tools directory."""

    def test_signature_status_valid_is_required(self) -> None:
        self.assertIn("Get-AuthenticodeSignature", TEXT)
        self.assertRegex(TEXT, r"\$signature\.Status\s+-ne\s+'Valid'")

    def test_signature_gate_runs_before_the_install(self) -> None:
        gate = position("Assert-RelateAuthenticodeSignature -Path $downloadPath")
        self.assertLess(gate, position(INSTALL_CALL))
        self.assertLess(gate, position("Install-BinFile"))


class VersionGate(unittest.TestCase):
    """The package version must form the release tag the download fetches."""

    def test_version_is_validated_against_the_release_tag_grammar(self) -> None:
        self.assertIn(r"\Av[0-9]+\.[0-9]+\.[0-9]+\z", TEXT)

    def test_the_refusal_is_authored(self) -> None:
        self.assertIn("is not a vX.Y.Z tag); installing nothing", TEXT)


class Staging(unittest.TestCase):
    """The signed checksum set and the binary are staged in one fresh
    directory under %TEMP% and only the verified binary reaches the tools
    directory."""

    def test_one_fresh_staging_directory_per_install(self) -> None:
        self.assertRegex(
            TEXT, r"\$staging\s*=\s*Join-Path \$env:TEMP \(\s*'relate-'\s*\+\s*\[Guid\]::NewGuid\(\)"
        )

    def test_the_staged_inventory_is_exactly_the_checksum_set_and_the_binary(self) -> None:
        # By name, not by count, over the whole template: the signed checksum
        # set, its signature and the binary are downloaded into the work
        # directory; allowed_signers is the one file written there, never
        # downloaded.
        staged = re.findall(r"Join-Path \$WorkDir (\S+)", TEXT)
        self.assertEqual(
            sorted(staged),
            sorted(["'SHA256SUMS'", "'SHA256SUMS.sig'", "$RelateAsset", "'allowed_signers'"]),
        )
        self.assertNotIn("assets.json", TEXT)

    def test_every_work_dir_use_is_a_declared_staging_form(self) -> None:
        # The invariant behind the named set above: nothing is staged under
        # the work directory by a spelling the inventory does not read. Every
        # non-comment $WorkDir occurrence is its parameter declaration, the
        # pass-through to a callee, or a Join-Path destination.
        code = "\n".join(l for l in TEXT.splitlines() if not l.lstrip().startswith("#"))
        stray = re.sub(
            r"\[string\] \$WorkDir|-WorkDir \$WorkDir|Join-Path \$WorkDir", "", code
        )
        self.assertNotIn("$WorkDir", stray)

    def test_no_predictable_download_path(self) -> None:
        self.assertNotRegex(TEXT, r"relate-assets-|relate-\$version")

    def test_the_binary_download_carries_the_signed_checksum(self) -> None:
        # Chocolatey moderation requires every Get-ChocolateyWebFile to pass
        # -Checksum; the binary's comes from the authenticated set.
        self.assertEqual(TEXT.count("Get-ChocolateyWebFile -PackageName"), 1)
        call = re.search(r"Get-ChocolateyWebFile -PackageName(?:[^\n]*`\n)*[^\n]*", TEXT)
        self.assertIsNotNone(call)
        self.assertIn("-Checksum $expected -ChecksumType 'sha256'", call.group(0))
        self.assertLess(
            position("Get-RelateSumsEntry -Sums $sums"),
            position("Get-ChocolateyWebFile -PackageName"),
        )

    def test_staging_directory_is_removed_after_the_install(self) -> None:
        self.assertIn("Remove-Item -LiteralPath $staging", TEXT)
        self.assertLess(
            position(INSTALL_CALL), position("Remove-Item -LiteralPath $staging")
        )

    def test_the_binary_is_swapped_in_beside_its_target_not_moved_from_temp(self) -> None:
        # Same-volume stage-and-swap (Install-RelateBinary, shared with
        # install.ps1), never a Move-Item -Force from %TEMP% onto the path.
        self.assertIn("function Install-RelateBinary {", TEXT)
        self.assertNotIn("Move-Item", TEXT)
        self.assertIn("-InstallDir $RelateToolsDir", TEXT)

    def test_the_provenance_marker_lands_before_the_binary(self) -> None:
        # A failure between the two must never leave a binary with no marker.
        marker = position("[IO.File]::WriteAllText(\n            (Join-Path $RelateToolsDir $RelatePackageMarker)")
        self.assertLess(marker, position(INSTALL_CALL))
        self.assertLess(marker, position("Install-BinFile"))
        self.assertEqual(TEXT.count("$RelatePackageMarker)"), 1)

    def test_the_sha256_gate_reads_the_signed_checksum_set(self) -> None:
        # The hash is computed through .NET, not Get-FileHash: Chocolatey's
        # PowerShell host does not reliably load the Utility module.
        self.assertIn("Get-RelateFileSha256 -Path $downloadPath", TEXT)
        self.assertIn("Get-RelateSumsEntry -Sums $sums -Asset $RelateAsset", TEXT)
        self.assertIn("-ine $expected", TEXT)


class SignedChecksumSet(unittest.TestCase):
    """The binary's expected hash comes from the SSHSIG-signed SHA256SUMS,
    verified against the pinned key, never from the unsigned asset manifest."""

    def test_checksum_set_and_signature_are_downloaded(self) -> None:
        self.assertIn("/SHA256SUMS\"", TEXT)
        self.assertIn("/SHA256SUMS.sig\"", TEXT)

    def test_signature_is_verified_against_the_pinned_key(self) -> None:
        self.assertIn("-Y verify", TEXT)
        self.assertIn("allowed_signers", TEXT)
        self.assertIn("$RelateSigningKey", TEXT)

    def test_a_failed_signature_refuses_the_install(self) -> None:
        self.assertIn("SHA256SUMS signature verification failed", TEXT)
        self.assertLess(
            position("Assert-RelateManifestSignature -Keygen"), position(INSTALL_CALL)
        )

    def test_the_signed_version_header_is_bound_before_the_entry_is_read(self) -> None:
        binding = position("Assert-RelateManifestVersion -Sums $sums -Tag $Tag")
        self.assertLess(binding, position("Get-RelateSumsEntry -Sums $sums"))
        self.assertLess(binding, position(INSTALL_CALL))


class SignerPin(unittest.TestCase):
    """A Valid Authenticode signature from any certificate but the pinned one
    is refused, and a package carrying no pin installs nothing."""

    def test_signer_thumbprint_is_pinned(self) -> None:
        self.assertIn("SignerCertificate.Thumbprint", TEXT)
        self.assertIn("signer-thumbprint.txt", TEXT)

    def test_a_missing_pin_refuses_the_install(self) -> None:
        self.assertIn("pins no Authenticode signer thumbprint", TEXT)

    def test_thumbprint_normalization_is_one_helper(self) -> None:
        # Both the pinned value and the signer's go through it; the
        # strip-spaces-and-uppercase expression is written once.
        self.assertEqual(TEXT.count("-replace ' ', ''"), 1)
        self.assertEqual(TEXT.count("ToUpperInvariant()"), 1)
        self.assertIn("ConvertTo-RelateThumbprint $thumbprint", TEXT)
        self.assertIn("ConvertTo-RelateThumbprint $signature.SignerCertificate.Thumbprint", TEXT)


def function_body(text: str, name: str) -> str:
    """The text of `function <name> { ... }`, up to its matching close brace."""
    start = text.find(f"function {name} {{")
    if start == -1:
        raise AssertionError(f"function {name} missing")
    depth = 0
    for index in range(start, len(text)):
        depth += text[index] == "{"
        depth -= text[index] == "}"
        if depth == 0 and index > start:
            return text[start : index + 1]
    raise AssertionError(f"function {name} never closes")


class SharedHelpers(unittest.TestCase):
    """The checksum helper both installers carry is one body, not two."""

    def test_the_sha256_helper_matches_install_ps1(self) -> None:
        installer = (ROOT / "distribution" / "install.ps1").read_text()
        self.assertEqual(
            function_body(TEXT, "Get-RelateFileSha256"),
            function_body(installer, "Get-RelateFileSha256"),
        )


if __name__ == "__main__":
    unittest.main()
