### Added

- Bolt 5.4: the summary that ends a statement with notifications now also carries a `statuses` list in Neo4j's shape beside the unchanged `notifications` list, so a driver's `gql_status_objects` (Python, Go) reports the notification's specific status (`01N50` for an unknown label, `03N90` for a cartesian product) instead of the generic `01N42`/`03N42`. The list leads with the result status (`00000`, `02000` or `00001`); Bolt 4.4 summaries, statements without notifications and drivers that read only the legacy list are unchanged.
