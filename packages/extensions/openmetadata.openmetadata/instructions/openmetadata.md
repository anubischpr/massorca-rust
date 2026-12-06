# OpenMetadata Catalog and Governance Guidance

When working with OpenMetadata assets in this workspace:

1. **Read-only by default**: Use the configured `read_profile` (default `reader`) for discovery, schema inspection, lineage traversal, glossary lookups, and data quality checks.
2. **Explicit confirmation for writes**: Never create, update, or delete metadata entities, tags, glossary terms, ownership assignments, or test suites using `write_profile` unless the user explicitly requested that mutation.
3. **Use qualified names**: Refer to assets using their OpenMetadata fully qualified names (`<service>.<database>.<schema>.<table>` or equivalent entity FQN) so lineage and ownership references stay unambiguous.
4. **Protect credentials**: Authentication tokens belong in MassOrca Vault and are referenced by secret name through `read_token_ref` and `write_token_ref`. Never paste, log, or persist raw JWTs or bearer tokens in files, prompts, or settings.
5. **Respect domain boundaries**: When proposing governance changes (descriptions, tiers, PII tags, or owners), verify upstream/downstream impact via entity lineage before applying edits.
