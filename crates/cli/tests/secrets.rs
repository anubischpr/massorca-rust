//! Secrets never reach a log line or an error's text (decisions 0041, 0047): the pairing offer and its secret, a wrong
//! secret, and the key files. Logged through the service's own logging setup, so it is its own test binary.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use massorca_cli::logging::init_service_logging_with;
use massorca_client::{Client, ConnectOptions, Hosts};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::devices::{
    self, NetworkStatus, PairingCreateParams, PairingCreated, Secret,
};
use massorca_protocol::pairing::Offer;
use massorca_server::{ListenSpec, NetworkConfig, Service, ServiceConfig};
use tokio::time::{sleep, timeout};
use tracing_subscriber::EnvFilter;

fn profile(home: &Path, name: &str) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some(name.to_owned()), |_| None)
        .expect("the profile resolves")
}

fn peer() -> PeerInfo {
    PeerInfo {
        name: "massorca-test-device".to_owned(),
        version: "0.0.0-test".to_owned(),
    }
}

/// The text between the PEM armour lines of every `.key` file under `dir`.
fn key_bodies(dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("readable").flatten() {
        let path = entry.path();
        if path.is_dir() {
            key_bodies(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "key") {
            let pem = std::fs::read_to_string(&path).expect("a PEM key");
            found.extend(
                pem.lines()
                    .filter(|line| !line.starts_with("-----") && line.len() >= 16)
                    .map(str::to_owned),
            );
        }
    }
}

/// Everything the service wrote to its log files.
fn logged_text(logs_dir: &Path) -> String {
    let mut text = String::new();
    for entry in std::fs::read_dir(logs_dir)
        .expect("the logs directory")
        .flatten()
    {
        let bytes = std::fs::read(entry.path()).expect("a readable log file");
        text.push_str(&String::from_utf8_lossy(&bytes));
    }
    text
}

/// A value as a log dump may print it: its text, and its bytes in hex, lower or upper case, joined or spaced.
fn encodings(value: &str) -> Vec<String> {
    let lower: Vec<String> = value.bytes().map(|byte| format!("{byte:02x}")).collect();
    let upper: Vec<String> = value.bytes().map(|byte| format!("{byte:02X}")).collect();
    vec![
        value.to_owned(),
        lower.concat(),
        upper.concat(),
        lower.join(" "),
        upper.join(" "),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_never_reach_logs_or_error_text() {
    let server_home = tempfile::tempdir().expect("a temporary home");
    let server_profile = profile(server_home.path(), "server");
    // The service's logging at the most verbose level it allows, behind the frame-dump guard.
    let logging = init_service_logging_with(&server_profile, false, EnvFilter::new("trace"))
        .expect("the service logs");
    let network = NetworkConfig {
        listen: vec![ListenSpec::Address(SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            0,
        )))],
    };
    let config = ServiceConfig {
        profile: profile(server_home.path(), "server"),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    };
    let running = Service::start_with_network(config, network)
        .await
        .expect("the service starts");
    let owner = Client::connect(
        &profile(server_home.path(), "server"),
        ConnectOptions::new(peer()),
    )
    .await
    .expect("the owner connects");
    for _ in 0..100 {
        let status: NetworkStatus = owner.call(devices::NETWORK_STATUS, &()).await.unwrap();
        if status.listeners.iter().all(|l| l.state == "listening") {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }

    let mut errors = Vec::new();
    let created: PairingCreated = owner
        .call(
            devices::PAIRING_CREATE,
            &PairingCreateParams {
                ttl_secs: None,
                admin: false,
            },
        )
        .await
        .expect("an offer");
    let offer_text = created.offer.expose().to_owned();
    let offer = Offer::decode(&offer_text).expect("the offer decodes");
    let secret = offer.secret.expose().to_owned();
    errors.push(format!("{created:?} {offer:?}"));

    // A wrong secret, refused.
    let client_home = tempfile::tempdir().expect("a temporary home");
    let hosts = Hosts::of(&profile(client_home.path(), "client"));
    let wrong_secret = "a-wrong-secret-that-must-not-be-echoed-0123456789";
    let mut wrong = offer.clone();
    wrong.secret = Secret::new(wrong_secret);
    let refused = Client::pair(&hosts, &wrong, "vps", "laptop", &peer())
        .await
        .expect_err("refused");
    errors.push(format!("{refused} {refused:?}"));
    // A damaged offer string, refused by the decoder.
    let damaged = format!("{offer_text}x");
    if let Err(error) = Offer::decode(&damaged) {
        errors.push(format!("{error} {error:?}"));
    }

    // The right secret pairs; the device reconnects with its key.
    let (paired, record) = Client::pair(&hosts, &offer, "vps", "laptop", &peer())
        .await
        .expect("pairs");
    errors.push(format!("{record:?}"));
    drop(paired);
    let again = Client::connect_host(&hosts, "vps", &peer())
        .await
        .expect("reconnects");
    drop(again);
    // A replay of the spent offer, refused.
    let other_home = tempfile::tempdir().expect("a temporary home");
    let replay = Client::pair(
        &Hosts::of(&profile(other_home.path(), "client")),
        &offer,
        "vps",
        "laptop",
        &peer(),
    )
    .await
    .expect_err("refused");
    errors.push(format!("{replay} {replay:?}"));

    drop(owner);
    running.shutdown_handle().shutdown();
    timeout(Duration::from_secs(10), running.wait())
        .await
        .expect("the service stops in time")
        .expect("the service stops cleanly");
    // Dropping the guard flushes the queued lines into the file read below.
    drop(logging);

    let mut keys = Vec::new();
    key_bodies(server_home.path(), &mut keys);
    key_bodies(client_home.path(), &mut keys);
    assert!(
        keys.len() >= 2,
        "both the server and the device key were read"
    );

    let logs = logged_text(&server_profile.logs_dir());
    assert!(
        logs.contains("a device paired"),
        "the capture sees the service's logs"
    );
    let errors = errors.join("\n");
    let secrets = [offer_text.as_str(), secret.as_str(), wrong_secret]
        .into_iter()
        .chain(keys.iter().map(String::as_str));
    for value in secrets {
        for form in encodings(value) {
            assert!(!logs.contains(form.as_str()), "a secret reached a log line");
        }
        assert!(!errors.contains(value), "a secret reached an error's text");
    }
}
