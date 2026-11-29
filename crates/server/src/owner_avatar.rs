//! The avatar of a GitHub owner, taken as the icon of a project that has none of its own (decision 0182): the one request
//! it makes, the redirects it follows and the image it accepts. A transport performs the request; it sends nothing but
//! the URL.

use std::fmt::Debug;
use std::time::{Duration, Instant};

use massorca_protocol::methods::projects::{MAX_PROJECT_ICON_IMAGE_BYTES, ProjectIcon};

/// The total time an avatar fetch may take, every redirect included.
pub const AVATAR_TIMEOUT: Duration = Duration::from_secs(5);
/// The redirects an avatar fetch follows.
pub const MAX_REDIRECTS: usize = 3;

/// Performs one HTTPS GET. It follows no redirect, keeps no cookie, sends no credential, reads at most `limit + 1` bytes
/// of body and gives up after `timeout`.
pub trait AvatarTransport: Debug + Send + Sync {
    fn get(&self, url: &str, timeout: Duration, limit: usize) -> Result<AvatarReply, String>;
}

/// The status, the `Location` of a redirect and the body of one reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarReply {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// The avatar of GitHub account `owner` at 64 pixels; `None` when `owner` is not an account name, so no other URL is asked.
pub fn avatar_url(owner: &str) -> Option<String> {
    is_account_name(owner).then(|| format!("https://github.com/{owner}.png?size=64"))
}

/// The avatar of `owner` as an icon, fetched within [`AVATAR_TIMEOUT`]. `None` on any failure: an error of the transport, a
/// status other than 200 after the redirects, a body that is not a PNG or WebP, or one over the icon limit.
pub fn fetch_owner_avatar(transport: &dyn AvatarTransport, owner: &str) -> Option<ProjectIcon> {
    fetch_within(transport, owner, Instant::now() + AVATAR_TIMEOUT)
}

fn fetch_within(
    transport: &dyn AvatarTransport,
    owner: &str,
    deadline: Instant,
) -> Option<ProjectIcon> {
    let mut url = avatar_url(owner)?;
    for redirects in 0..=MAX_REDIRECTS {
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())?;
        let reply = transport
            .get(&url, timeout, MAX_PROJECT_ICON_IMAGE_BYTES)
            .ok()?;
        match reply.status {
            200 => {
                return ProjectIcon::avatar_from_bytes(
                    &reply.body,
                    Some(format!("github.com/{owner}")),
                )
                .ok();
            }
            301 | 302 | 303 | 307 | 308 if redirects < MAX_REDIRECTS => {
                url = redirect_target(&url, reply.location.as_deref()?)?;
            }
            _ => return None,
        }
    }
    None
}

/// The URL a redirect to `location` names, when the policy follows it: an https address on github.com or on a subdomain of
/// githubusercontent.com, with no credential and no port. A `location` that starts with a single `/` stays on the host
/// of `current`.
pub fn redirect_target(current: &str, location: &str) -> Option<String> {
    let location = location.trim();
    let target = if location.starts_with('/') && !location.starts_with("//") {
        format!("https://{}{location}", https_host(current)?)
    } else {
        location.to_owned()
    };
    let host = https_host(&target)?;
    allowed_host(&host).then_some(target)
}

/// The lowercased host of an https address, when it has no credential, no port and a plain host name.
fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (!authority.contains(['@', ':']) && is_host_name(authority))
        .then(|| authority.to_ascii_lowercase())
}

fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

/// github.com, or a subdomain of githubusercontent.com where GitHub serves its avatars.
fn allowed_host(host: &str) -> bool {
    host == "github.com"
        || host
            .strip_suffix(".githubusercontent.com")
            .is_some_and(|label| !label.is_empty())
}

/// A GitHub account name: 1 to 39 letters, digits and single hyphens, neither starting nor ending with a hyphen.
fn is_account_name(name: &str) -> bool {
    (1..=39).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use massorca_protocol::methods::projects::{MAX_PROJECT_ICON_IMAGE_BYTES, ProjectIcon};

    use super::{
        AVATAR_TIMEOUT, AvatarReply, AvatarTransport, MAX_REDIRECTS, avatar_url,
        fetch_owner_avatar, fetch_within, redirect_target,
    };

    const OWNER: &str = "example-owner";
    const START: &str = "https://github.com/example-owner.png?size=64";

    #[derive(Debug, Clone, PartialEq)]
    struct Request {
        url: String,
        timeout: Duration,
        limit: usize,
    }

    /// Answers each request with the next scripted reply, and records each request it gets.
    #[derive(Debug, Default)]
    struct Scripted {
        replies: Mutex<VecDeque<Result<AvatarReply, String>>>,
        requests: Mutex<Vec<Request>>,
    }

    impl Scripted {
        fn answering(replies: Vec<Result<AvatarReply, String>>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                requests: Mutex::default(),
            }
        }

        fn requests(&self) -> Vec<Request> {
            self.requests.lock().expect("lock").clone()
        }

        fn urls(&self) -> Vec<String> {
            self.requests()
                .into_iter()
                .map(|request| request.url)
                .collect()
        }
    }

    impl AvatarTransport for Scripted {
        fn get(&self, url: &str, timeout: Duration, limit: usize) -> Result<AvatarReply, String> {
            self.requests.lock().expect("lock").push(Request {
                url: url.to_owned(),
                timeout,
                limit,
            });
            self.replies
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or_else(|| Err("no scripted reply".to_owned()))
        }
    }

    fn reply(status: u16, body: &[u8]) -> Result<AvatarReply, String> {
        Ok(AvatarReply {
            status,
            location: None,
            body: body.to_vec(),
        })
    }

    fn redirect(location: &str) -> Result<AvatarReply, String> {
        Ok(AvatarReply {
            status: 302,
            location: Some(location.to_owned()),
            body: Vec::new(),
        })
    }

    fn png() -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(b"filler");
        bytes
    }

    fn webp() -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(b"WEBPVP8 ");
        bytes
    }

    #[test]
    fn the_avatar_is_the_64_pixel_png_of_the_owner() {
        assert_eq!(avatar_url(OWNER).as_deref(), Some(START));
    }

    #[test]
    fn only_a_github_account_name_makes_an_avatar_url() {
        let longest = "x".repeat(39);
        let long = "x".repeat(40);
        for name in ["a", OWNER, longest.as_str()] {
            assert!(avatar_url(name).is_some(), "{name:?} is an account name");
        }
        for name in [
            "",
            "-lead",
            "trail-",
            "dou--ble",
            "owner/evil",
            "owner?x=1",
            "owner#frag",
            "ow ner",
            "../secret",
            "évil",
            long.as_str(),
        ] {
            assert!(avatar_url(name).is_none(), "{name:?} is no account name");
        }
    }

    #[test]
    fn redirects_are_followed_only_to_https_on_github_or_a_githubusercontent_subdomain() {
        for location in [
            "https://avatars.githubusercontent.com/u/1?v=4",
            "https://objects.githubusercontent.com/avatar.png",
            "https://github.com/example-owner.png?size=64",
        ] {
            assert_eq!(
                redirect_target(START, location).as_deref(),
                Some(location),
                "{location} is followed"
            );
        }
        assert!(redirect_target(START, "https://AVATARS.githubusercontent.com/u/1").is_some());
        for location in [
            "http://avatars.githubusercontent.com/u/1",
            "https://evil.example.com/u/1",
            "https://githubusercontent.com/u/1",
            "https://evilgithubusercontent.com/u/1",
            "https://avatars.githubusercontent.com.evil.example/u/1",
            "https://github.com@evil.example/u/1",
            "https://avatars.githubusercontent.com:8443/u/1",
            "https://avatars.githubusercontent.com./u/1",
            "//evil.example.com/u/1",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
            "",
        ] {
            assert!(
                redirect_target(START, location).is_none(),
                "{location:?} is refused"
            );
        }
    }

    #[test]
    fn a_relative_redirect_stays_on_the_host_it_came_from() {
        assert_eq!(
            redirect_target(START, "/example-owner.png?size=64").as_deref(),
            Some("https://github.com/example-owner.png?size=64")
        );
    }

    #[test]
    fn the_avatar_is_accepted_only_as_a_png_or_webp_within_the_icon_limit() {
        let icon = fetch_owner_avatar(&Scripted::answering(vec![reply(200, &png())]), OWNER)
            .expect("a PNG avatar");
        assert_eq!(
            icon,
            ProjectIcon::avatar_from_bytes(&png(), Some("github.com/example-owner".to_owned()))
                .expect("a PNG")
        );
        assert!(
            fetch_owner_avatar(&Scripted::answering(vec![reply(200, &webp())]), OWNER).is_some()
        );

        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        assert!(fetch_owner_avatar(&Scripted::answering(vec![reply(200, &jpeg)]), OWNER).is_none());
        let html = b"<!doctype html><html></html>";
        assert!(fetch_owner_avatar(&Scripted::answering(vec![reply(200, html)]), OWNER).is_none());

        let mut at_limit = png();
        at_limit.resize(MAX_PROJECT_ICON_IMAGE_BYTES, 0);
        assert!(
            fetch_owner_avatar(&Scripted::answering(vec![reply(200, &at_limit)]), OWNER).is_some()
        );
        // The transport reads one byte past the limit, so a bigger body shows as too big: it is refused, not cut.
        let mut over_limit = png();
        over_limit.resize(MAX_PROJECT_ICON_IMAGE_BYTES + 1, 0);
        assert!(
            fetch_owner_avatar(&Scripted::answering(vec![reply(200, &over_limit)]), OWNER)
                .is_none()
        );
    }

    #[test]
    fn a_request_asks_for_the_icon_limit_and_within_the_five_second_budget() {
        let transport = Scripted::answering(vec![reply(200, &png())]);
        fetch_owner_avatar(&transport, OWNER).expect("a PNG avatar");

        let requests = transport.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, START);
        assert_eq!(requests[0].limit, MAX_PROJECT_ICON_IMAGE_BYTES);
        assert!(requests[0].timeout <= AVATAR_TIMEOUT);
        assert!(requests[0].timeout > AVATAR_TIMEOUT - Duration::from_millis(500));
    }

    #[test]
    fn the_redirects_are_followed_up_to_the_limit_and_no_further() {
        let followed = Scripted::answering(vec![
            redirect("https://github.com/a"),
            redirect("https://avatars.githubusercontent.com/b"),
            redirect("https://objects.githubusercontent.com/c"),
            reply(200, &png()),
        ]);
        assert!(fetch_owner_avatar(&followed, OWNER).is_some());
        assert_eq!(followed.urls().len(), MAX_REDIRECTS + 1);

        let too_many = Scripted::answering(vec![
            redirect("https://github.com/a"),
            redirect("https://github.com/b"),
            redirect("https://github.com/c"),
            redirect("https://github.com/d"),
            reply(200, &png()),
        ]);
        assert!(fetch_owner_avatar(&too_many, OWNER).is_none());
        assert_eq!(too_many.urls().len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn a_redirect_to_another_host_is_refused_before_it_is_requested() {
        let transport = Scripted::answering(vec![
            redirect("https://evil.example.com/x"),
            reply(200, &png()),
        ]);

        assert!(fetch_owner_avatar(&transport, OWNER).is_none());
        assert_eq!(transport.urls(), vec![START.to_owned()]);
    }

    #[test]
    fn a_redirect_without_a_location_gives_no_icon() {
        let transport = Scripted::answering(vec![Ok(AvatarReply {
            status: 302,
            location: None,
            body: Vec::new(),
        })]);

        assert!(fetch_owner_avatar(&transport, OWNER).is_none());
    }

    #[test]
    fn a_failed_request_or_a_status_other_than_200_gives_no_icon() {
        assert!(
            fetch_owner_avatar(
                &Scripted::answering(vec![Err("timed out".to_owned())]),
                OWNER
            )
            .is_none()
        );
        for status in [404, 500] {
            assert!(
                fetch_owner_avatar(&Scripted::answering(vec![reply(status, &png())]), OWNER)
                    .is_none(),
                "status {status} gives no icon"
            );
        }
    }

    #[test]
    fn an_expired_budget_makes_no_request() {
        let transport = Scripted::default();

        assert!(fetch_within(&transport, OWNER, Instant::now()).is_none());
        assert!(transport.urls().is_empty());
    }
}
