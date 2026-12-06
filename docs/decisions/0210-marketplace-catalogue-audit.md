# 0210: Marketplace catalogue audit

Status: accepted, 2026-12-01. Covers inventory row SKL-43.

## Context

There was no way to check how each Marketplace item page would look without opening the desktop. That covers whether the
page opens, which page parts it shows, and whether the item depends on something outside MassOrca. The desktop's page-part
rules live in `crates/desktop/src/model/marketplace/item_page.rs`, and the server cannot reach that code.

## Decision

- **Method.** `marketplace.catalog.audit` needs read permission and is listed as READS in the run guard (0191). Its
  capability is `marketplace-audit/1`. It reads the core item model and writes nothing.
- **One row per item.** Each built-in catalogue entry gets a row, and so does each installed package the catalogue does
  not list. A row carries:
  - the page state: it opens, or it is blocked with a code and a fixed reason when the item cannot be read;
  - the nine page parts in desktop order, each saying whether it applies and, if not, why;
  - native or external, with the dependencies;
  - a provenance line.
- **Blocked means unreadable.** A package whose files fail the trust check is not blocked, because the desktop still opens
  its page, with an alert.
- **External.** An item is external when it needs an agent CLI or a host program that its package does not install, or
  when the package came from a folder or a file. A table per item, like pv96's (gh login, glab, the Engram data folder,
  the agent MCP configuration), is left for later.
- **CLI.** `massorca marketplace audit` prints the rows. `--json` prints them as JSON. `--strict` exits with code 1,
  after printing the rows, when any page is blocked.
- **Rules kept in two places for now.** core-extensions keeps a copy of the desktop's page-part rules until the desktop
  moves onto the core rules. When the two differ, the desktop is the reference, and the copy must be fixed to match it.
