# 0182: GitHub owner avatar as a project icon

Status: accepted, 2026-11-27.

## Context

Decision 0180 leaves out the GitHub owner's avatar: the service crates had no HTTP client, and adding one was a separate
decision. This decision adds that client and the last icon source. It extends 0091 and 0180.

## Decision

- **When.** A project whose repository gives no icon from its files takes its GitHub owner's avatar. The fetch runs in
  the background after `project.add` answers, so the add never waits for it or fails because of it. An explicit
  `project update <PROJECT> --refresh-icon` runs detection again, from the files and then the avatar, and answers after
  it. A folder project never fetches.
- **Which owner.** Only when the primary remote (decision 0114: `origin`, else the first network remote) has host exactly
  `github.com`. The owner is that remote's account name, and a name that is not a GitHub account name fetches nothing.
- **What is fetched.** `https://github.com/<owner>.png?size=64`, and nothing else. Redirects are followed at most three
  times, and only to https addresses on `github.com` or a subdomain of `githubusercontent.com`. A redirect to any other
  scheme, host, port or credential is refused before it is requested. No token, cookie or other credential is sent.
- **Limits.** The whole fetch, redirects included, takes at most five seconds. The body is read up to the icon limit of
  0091, 256 KiB; a bigger body is refused, never truncated. Only a PNG or WebP, by its magic bytes, is accepted and kept
  as the image icon's data URI. A JPEG or any other body gives no icon.
- **Wire.** An avatar is a `file` image icon (`type: "image"`, `source: "file"`) with a new optional `origin: "avatar"`,
  absent for every other icon. `ProjectIconSource` gains no value for it: a new source value would be an unknown variant to
  an older client, and `origin` is a field an older client ignores. `origin` and `ProjectIconSource` each gain `unknown`
  for a value from a newer peer (`#[serde(other)]`, refused by validation, as `ProjectKind` and `IconColor` do). An
  avatar is refused on any source but `file`. A file icon and an avatar are detected (`ProjectIcon::is_detected`). A
  refresh replaces only a detected icon, and only the icon an owner set (`--icon`) is kept as it is, with no detection
  or fetch.
- **Refresh.** A refresh that finds neither a file icon nor an avatar keeps the icon the project already has. The
  capability `project-icon-refresh/1` offers `refresh_icon` on `project.update`; the CLI refuses `--refresh-icon` on a
  service that does not offer it, because an older service would ignore the flag.
- **Setting.** `projects.fetch_owner_avatar`, a boolean core setting, `true` by default. `false` stops every avatar fetch,
  on add and on refresh. File detection still runs.
- **Dependency.** `ureq` 3.5, with default features off and only `rustls`, added to the server crate alone. Its redirects
  are off (the policy above follows them), and no cookie store is compiled in. Its TLS roots are the ones ureq bundles:
  the workspace has no other root store to share.

## Consequences

- **Older clients show an avatar as a file icon.** They read the PNG or WebP as they read any file icon and ignore
  `origin`, so no client needs an update before a host stores an avatar. They do not know the origin, so they cannot tell
  an avatar from a file icon.
- The avatar is a copy taken when the project is added or refreshed. It does not follow later changes on GitHub until the
  next refresh.
- The request tells github.com which GitHub account is asked for, and the address it comes from. Nothing else about the
  project or the person leaves the machine.
