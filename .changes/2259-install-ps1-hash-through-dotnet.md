### Fixed

- `install.ps1` no longer fails in Windows PowerShell 5.1 when it is started from a PowerShell 7 terminal: it computes the downloaded binary's SHA-256 through .NET instead of `Get-FileHash`, which that combination cannot find. The checksum check itself is unchanged.
