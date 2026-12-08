//! The URL a listening port is opened at (decision 0131): the last `http(s)` URL with that port that its terminal printed,
//! as dev servers print `Local: http://localhost:5173/`, else a guess from the socket's address.
//!
//! Also maps worktree dev-server ports and localhost URLs onto stable `<label>.orca.localhost` preview hosts (BRW-07,
//! decision 0254).

use std::collections::HashMap;
use std::sync::Mutex;

use massorca_protocol::{ErrorBody, codes};
use sha2::{Digest, Sha256};

const MAX_LABEL_LEN: usize = 48;
const PREVIEW_DOMAIN: &str = "orca.localhost";

/// The URL for `port`, and whether the terminal printed it. Only a printed URL on a loopback or wildcard host counts, the
/// last one printed; a URL on any other host (a dev server's `Network:` line, or anything a program prints) is ignored, so
/// the URL stays informational and never points away from the host.
pub(crate) fn advertised_url(screen: &str, port: u16, connect_host: &str) -> (String, bool) {
    let local = printed_urls(screen)
        .filter(|url| {
            authority(url).is_some_and(|(host, url_port)| url_port == port && is_local_host(host))
        })
        .last();
    match local {
        Some(url) => (without_query(url).to_owned(), true),
        None => (guessed_url(connect_host, port), false),
    }
}

/// A printed URL without its query and fragment, where dev servers put access tokens (Jupyter's `?token=`).
fn without_query(url: &str) -> &str {
    url.find(['?', '#']).map_or(url, |end| &url[..end])
}

/// The URL a socket is opened at when nothing printed one, or when the caller may not read what was printed. Ports 443
/// and 8443 are guessed as `https`, as the reference does.
pub(crate) fn guessed_url(connect_host: &str, port: u16) -> String {
    let scheme = if matches!(port, 443 | 8443) {
        "https"
    } else {
        "http"
    };
    if connect_host.contains(':') {
        format!("{scheme}://[{connect_host}]:{port}/")
    } else {
        format!("{scheme}://{connect_host}:{port}/")
    }
}

/// Every `http://` and `https://` URL in `text`, up to the first space, quote or closing bracket, without trailing
/// sentence punctuation.
fn printed_urls(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        loop {
            let start = ["http://", "https://"]
                .iter()
                .filter_map(|scheme| rest.find(scheme))
                .min()?;
            let candidate = &rest[start..];
            let end = candidate
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | '`')
                })
                .unwrap_or(candidate.len());
            let url = candidate[..end].trim_end_matches(['.', ',', ';', ':']);
            rest = &candidate[end..];
            if url.len() > "https://".len() {
                return Some(url);
            }
        }
    })
}

/// The host and explicit port of a URL; `None` without a port.
fn authority(url: &str) -> Option<(&str, u16)> {
    let after_scheme = url.split_once("://")?.1;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let (host, port) = authority.rsplit_once(':')?;
    if host.starts_with('[') != host.ends_with(']') {
        return None;
    }
    Some((
        host.trim_start_matches('[').trim_end_matches(']'),
        port.parse().ok()?,
    ))
}

/// `localhost`, or a loopback or wildcard address (127.0.0.0/8, `::1`, `0.0.0.0`, `::`).
fn is_local_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback() || address.is_unspecified())
}

/// Stable `<label>.orca.localhost` host assignment per workspace (BRW-07, decision 0254).
///
/// The same workspace keeps its label for the lifetime of the service session until it is removed. Colliding labels
/// across different workspaces are disambiguated deterministically from the workspace id.
#[derive(Debug, Default)]
pub(crate) struct WorktreePreviewBook {
    labels: Mutex<PreviewLabels>,
}

#[derive(Debug, Default)]
struct PreviewLabels {
    by_workspace: HashMap<String, String>,
    by_label: HashMap<String, String>,
}

impl WorktreePreviewBook {
    /// Returns the stable label for `workspace_id`, deriving and reserving it from `workspace_name` on first lookup.
    pub(crate) fn label_for(&self, workspace_id: &str, workspace_name: &str) -> String {
        let mut guard = self
            .labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.by_workspace.get(workspace_id) {
            return existing.clone();
        }
        let base = sanitize_label(workspace_name);
        let chosen = if guard
            .by_label
            .get(&base)
            .is_none_or(|owner| owner == workspace_id)
        {
            base
        } else {
            let suffix = short_id_suffix(workspace_id);
            let prefix_max = MAX_LABEL_LEN.saturating_sub(suffix.len() + 1);
            let prefix = trim_dashes(&base[..base.len().min(prefix_max)]);
            let stemmed = if prefix.is_empty() {
                format!("wt-{suffix}")
            } else {
                format!("{prefix}-{suffix}")
            };
            if guard
                .by_label
                .get(&stemmed)
                .is_none_or(|owner| owner == workspace_id)
            {
                stemmed
            } else {
                let mut index = 2usize;
                loop {
                    let tail = format!("-{index}");
                    let cut = MAX_LABEL_LEN.saturating_sub(tail.len());
                    let head = trim_dashes(&stemmed[..stemmed.len().min(cut)]);
                    let candidate = format!("{head}{tail}");
                    if guard
                        .by_label
                        .get(&candidate)
                        .is_none_or(|owner| owner == workspace_id)
                    {
                        break candidate;
                    }
                    index += 1;
                }
            }
        };
        guard
            .by_label
            .insert(chosen.clone(), workspace_id.to_owned());
        guard
            .by_workspace
            .insert(workspace_id.to_owned(), chosen.clone());
        chosen
    }

    /// Releases the workspace's reserved label when the workspace is torn down.
    pub(crate) fn remove_workspace(&self, workspace_id: &str) {
        let mut guard = self
            .labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(label) = guard.by_workspace.remove(workspace_id) {
            guard.by_label.remove(&label);
        }
    }

    /// Stable `<label>.orca.localhost` hostname for `workspace_id`.
    pub(crate) fn preview_host(&self, workspace_id: &str, workspace_name: &str) -> String {
        let label = self.label_for(workspace_id, workspace_name);
        format!("{label}.{PREVIEW_DOMAIN}")
    }

    /// Maps a local TCP port to `(preview_url, preview_host, target_url)` for `workspace_id`.
    pub(crate) fn preview_url_for_port(
        &self,
        workspace_id: &str,
        workspace_name: &str,
        port: u16,
    ) -> (String, String, String) {
        let preview_host = self.preview_host(workspace_id, workspace_name);
        let scheme = if matches!(port, 443 | 8443) {
            "https"
        } else {
            "http"
        };
        let preview_url = format!("{scheme}://{preview_host}:{port}/");
        let target_url = guessed_url("localhost", port);
        (preview_url, preview_host, target_url)
    }

    /// Rewrites a localhost `http(s)` URL onto the workspace's stable `<label>.orca.localhost` preview host,
    /// returning `(preview_url, preview_host, target_url)`.
    pub(crate) fn rewrite_localhost_url(
        &self,
        workspace_id: &str,
        workspace_name: &str,
        raw_url: &str,
    ) -> Result<(String, String, String), ErrorBody> {
        let (scheme, _host, port, suffix) = parse_localhost_url(raw_url)?;
        let preview_host = self.preview_host(workspace_id, workspace_name);
        let port_part = port.map(|p| format!(":{p}")).unwrap_or_default();
        let tail = if suffix.is_empty() { "/" } else { suffix };
        let preview_url = format!("{scheme}://{preview_host}{port_part}{tail}");
        Ok((preview_url, preview_host, raw_url.to_owned()))
    }
}

fn parse_localhost_url(raw_url: &str) -> Result<(&str, &str, Option<u16>, &str), ErrorBody> {
    if raw_url.chars().any(char::is_control) || raw_url.chars().any(char::is_whitespace) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the URL must not contain whitespace or control characters",
        ));
    }
    let (scheme, rest) = if let Some(rest) = raw_url.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = raw_url.strip_prefix("https://") {
        ("https", rest)
    } else {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "preview URL mapping requires an http:// or https:// localhost URL",
        ));
    };
    let split_at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = &rest[..split_at];
    let suffix = &rest[split_at..];
    if auth.is_empty() || auth.contains('@') {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "preview URL mapping requires a plain localhost authority",
        ));
    }
    let (host, port) = if auth.starts_with('[') {
        let Some(end) = auth.find(']') else {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                "invalid IPv6 host in URL",
            ));
        };
        let host = &auth[1..end];
        let after = &auth[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            Some(parse_nonzero_port(p)?)
        } else {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                "invalid port in URL",
            ));
        };
        (host, port)
    } else if let Some((h, p)) = auth.rsplit_once(':') {
        (h, Some(parse_nonzero_port(p)?))
    } else {
        (auth, None)
    };
    let is_preview_domain = host
        .strip_suffix(&format!(".{PREVIEW_DOMAIN}"))
        .is_some_and(|prefix| !prefix.is_empty());
    if !is_local_host(host) && !is_preview_domain {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "preview URL mapping only applies to localhost URLs",
        ));
    }
    Ok((scheme, host, port, suffix))
}

fn parse_nonzero_port(text: &str) -> Result<u16, ErrorBody> {
    let port: u16 = text.parse().map_err(|_| {
        ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("`{text}` is not a valid TCP port"),
        )
    })?;
    if port == 0 {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "port 0 is not valid for a browser preview URL",
        ));
    }
    Ok(port)
}

fn sanitize_label(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= MAX_LABEL_LEN {
            break;
        }
    }
    let trimmed = trim_dashes(&out);
    if trimmed.is_empty() {
        "worktree".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn trim_dashes(s: &str) -> &str {
    s.trim_matches('-')
}

fn short_id_suffix(workspace_id: &str) -> String {
    let digest = Sha256::digest(workspace_id.as_bytes());
    format!("{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2])
}

#[cfg(test)]
mod tests {
    use super::{WorktreePreviewBook, advertised_url};

    #[test]
    fn a_printed_local_url_with_the_port_wins_over_a_network_one() {
        let screen = "  VITE ready\n  ➜  Local:   http://localhost:5173/app/\n  ➜  Network: http://192.168.1.5:5173/app/\n";
        assert_eq!(
            advertised_url(screen, 5173, "localhost"),
            ("http://localhost:5173/app/".to_owned(), true)
        );
    }

    #[test]
    fn the_scheme_path_and_last_print_are_kept_and_other_ports_ignored() {
        let screen = "listening on https://127.0.0.1:8443/old\nother http://localhost:3000/\nnow at https://127.0.0.1:8443/new.";
        assert_eq!(
            advertised_url(screen, 8443, "127.0.0.1"),
            ("https://127.0.0.1:8443/new".to_owned(), true)
        );
        let token =
            "Jupyter at http://127.0.0.1:8888/lab?token=abc#cell and http://localhost:9000#x";
        assert_eq!(
            advertised_url(token, 8888, "127.0.0.1"),
            ("http://127.0.0.1:8888/lab".to_owned(), true)
        );
        assert_eq!(
            advertised_url(token, 9000, "localhost"),
            ("http://localhost:9000".to_owned(), true)
        );
        // A URL on any other host is not trusted: the guess stands in for it.
        let network_only = "Network: http://10.0.0.2:4000 or https://evil.example:4000/login";
        assert_eq!(
            advertised_url(network_only, 4000, "localhost"),
            ("http://localhost:4000/".to_owned(), false)
        );
        for host in ["127.1.2.3", "[::1]", "0.0.0.0", "[::]"] {
            let screen = format!("at http://{host}:4000/x");
            assert_eq!(
                advertised_url(&screen, 4000, "localhost"),
                (format!("http://{host}:4000/x"), true)
            );
        }
    }

    #[test]
    fn without_a_printed_url_it_is_guessed_from_the_address() {
        assert_eq!(
            advertised_url(
                "no url here http://localhost/ (\"https://",
                3000,
                "localhost"
            ),
            ("http://localhost:3000/".to_owned(), false)
        );
        assert_eq!(
            advertised_url("", 3000, "::1"),
            ("http://[::1]:3000/".to_owned(), false)
        );
        assert_eq!(
            advertised_url("see http://[::1]:3000/x", 3000, "::1"),
            ("http://[::1]:3000/x".to_owned(), true)
        );
    }

    #[test]
    fn ports_443_and_8443_are_guessed_as_https_but_a_printed_url_still_wins() {
        assert_eq!(
            advertised_url("", 443, "localhost"),
            ("https://localhost:443/".to_owned(), false)
        );
        assert_eq!(
            advertised_url("", 8443, "::1"),
            ("https://[::1]:8443/".to_owned(), false)
        );
        assert_eq!(
            advertised_url("", 8080, "localhost"),
            ("http://localhost:8080/".to_owned(), false)
        );
        assert_eq!(
            advertised_url("serving http://localhost:8443/app", 8443, "localhost"),
            ("http://localhost:8443/app".to_owned(), true)
        );
    }

    #[test]
    fn worktree_preview_labels_are_stable_and_disambiguate_collisions() {
        let book = WorktreePreviewBook::default();
        let (url_a, host_a, target_a) = book.preview_url_for_port("ws-1", "Feature / Fix #1", 5173);
        assert_eq!(host_a, "feature-fix-1.orca.localhost");
        assert_eq!(url_a, "http://feature-fix-1.orca.localhost:5173/");
        assert_eq!(target_a, "http://localhost:5173/");

        // Same workspace keeps the exact same host across ports and lookups.
        let (url_a2, host_a2, _) = book.preview_url_for_port("ws-1", "Feature / Fix #1", 8443);
        assert_eq!(host_a2, host_a);
        assert_eq!(url_a2, "https://feature-fix-1.orca.localhost:8443/");

        // A second workspace with the same sanitized name gets a distinct non-colliding host.
        let (url_b, host_b, _) = book.preview_url_for_port("ws-2", "Feature / Fix #1", 5173);
        assert_ne!(host_b, host_a);
        assert!(host_b.starts_with("feature-fix-1-"), "{host_b}");
        assert!(host_b.ends_with(".orca.localhost"), "{host_b}");
        assert_eq!(url_b, format!("http://{host_b}:5173/"));

        // Teardown removes the reservation so the label can be reused later.
        book.remove_workspace("ws-1");
        let (_, host_c, _) = book.preview_url_for_port("ws-3", "Feature / Fix #1", 5173);
        assert_eq!(host_c, "feature-fix-1.orca.localhost");
    }

    #[test]
    fn worktree_preview_rewrites_localhost_urls_and_refuses_remote_origins() {
        let book = WorktreePreviewBook::default();
        let (rewritten, host, target) = book
            .rewrite_localhost_url("ws-1", "my-branch", "http://127.0.0.1:3000/app?tab=1")
            .unwrap();
        assert_eq!(host, "my-branch.orca.localhost");
        assert_eq!(rewritten, "http://my-branch.orca.localhost:3000/app?tab=1");
        assert_eq!(target, "http://127.0.0.1:3000/app?tab=1");

        let (ipv6, _, _) = book
            .rewrite_localhost_url("ws-1", "my-branch", "https://[::1]:8443")
            .unwrap();
        assert_eq!(ipv6, "https://my-branch.orca.localhost:8443/");

        assert!(
            book.rewrite_localhost_url("ws-1", "my-branch", "https://example.com/")
                .is_err()
        );
        assert!(
            book.rewrite_localhost_url("ws-1", "my-branch", "http://localhost:0/")
                .is_err()
        );
    }
}
