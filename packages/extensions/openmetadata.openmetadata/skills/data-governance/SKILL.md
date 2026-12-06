---
name: data-governance
description: Plain-vanilla OpenMetadata workflow for catalog discovery, lineage tracing, glossary curation, ownership, and data quality governance.
---

# OpenMetadata Data Governance

Use this skill when inspecting or curating metadata assets managed in OpenMetadata.

## Safety and Access Posture

- Default to `read_profile` for catalog search, entity details, lineage graphs, and profiler/test results.
- Only use `write_profile` after explicit user confirmation for a specific metadata change.
- Never read, echo, or commit raw JWT tokens. Tokens are stored in MassOrca Vault and referenced solely by name via `read_token_ref` and `write_token_ref`.

## Core Workflows

### 1. Catalog Discovery and Schema Inspection
- Search by entity type (`table`, `topic`, `dashboard`, `pipeline`, `mlmodel`, `container`) and narrow by `service`, `database`, or `schema`.
- Always record the entity's fully qualified name (FQN), current owners, tier (`Tier.Tier1`..`Tier.Tier5`), and tags.

### 2. Lineage and Impact Analysis
- Inspect both upstream sources and downstream consumers before recommending schema or pipeline changes.
- Flag high-tier or PII-tagged downstream assets when upstream columns change type, semantics, or freshness.

### 3. Glossary, Classification, and Ownership
- Prefer existing glossary terms and classification tags (such as `PII.Sensitive`, `Tier.Tier1`) over creating duplicate taxonomy entries.
- Ensure every critical dataset has a clear domain and owner (user or team) before closing a governance review.

### 4. Data Quality and Observability
- Check existing test suites and test case results (schema, freshness, row count, null/uniqueness assertions) before diagnosing downstream data anomalies.
- Report failing tests with entity FQN, test case name, and last run status.
