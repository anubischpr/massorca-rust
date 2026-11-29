//! The HTTP transport of the GitHub owner's avatar (decision 0182): `ureq` over rustls, one GET per call, with redirects
//! returned rather than followed (the policy in `owner_avatar` follows them) and no cookie or credential kept or sent.

use std::io::Read;
use std::time::Duration;

use ureq::Agent;

use crate::owner_avatar::{AvatarReply, AvatarTransport};

/// Performs the avatar requests with `ureq`.
#[derive(Debug)]
pub(crate) struct UreqAvatarTransport;

impl AvatarTransport for UreqAvatarTransport {
    fn get(&self, url: &str, timeout: Duration, limit: usize) -> Result<AvatarReply, String> {
        let config = Agent::config_builder()
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build();
        let agent = Agent::new_with_config(config);
        let mut response = agent.get(url).call().map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|error| error.to_string())?;
        Ok(AvatarReply {
            status,
            location,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use super::UreqAvatarTransport;
    use crate::owner_avatar::AvatarTransport;

    /// Serves one request on a loopback port with `response`, and returns the URL of the port's `/avatar`.
    fn serve_once(response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let address = listener.local_addr().expect("the port's address");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(&response);
            }
        });
        format!("http://{address}/avatar")
    }

    #[test]
    fn a_redirect_is_returned_as_it_is_and_never_followed() {
        let url = serve_once(
            b"HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
        );

        let reply = UreqAvatarTransport
            .get(&url, Duration::from_secs(5), 1024)
            .expect("the redirect answers");

        assert_eq!(reply.status, 302);
        assert_eq!(
            reply.location.as_deref(),
            Some("https://evil.example.com/x")
        );
        assert!(reply.body.is_empty());
    }

    #[test]
    fn the_body_is_read_up_to_the_limit_plus_one_byte() {
        let mut response =
            b"HTTP/1.1 200 OK\r\nContent-Length: 2000\r\nConnection: close\r\n\r\n".to_vec();
        response.extend(vec![7_u8; 2000]);
        let url = serve_once(response);

        let reply = UreqAvatarTransport
            .get(&url, Duration::from_secs(5), 1024)
            .expect("the body answers");

        assert_eq!(reply.status, 200);
        assert_eq!(reply.body.len(), 1025);
    }
}
