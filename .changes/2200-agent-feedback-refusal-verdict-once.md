### Changed

- `relate agent-feedback` without a live grant now refuses with one `Not sent: …` verdict followed by the single next step (`relate feedback enable`), instead of repeating the lead and the guidance. Exit code and the outcome JSON are unchanged.
