//! The client of the MassOrca service: connects to a profile's endpoint, starts the service when allowed, and makes typed
//! calls and subscriptions over one connection (ADR 0002, 0003).

mod automation_calls;
mod calendar_calls;
mod client;
#[cfg(feature = "local")]
mod connect;
mod device_calls;
mod device_name;
mod error;
mod extension_calls;
mod file_calls;
mod forward_calls;
#[cfg(feature = "local")]
mod forward_restore;
mod git_calls;
mod handshake;
mod host_link;
mod host_storage;
mod hosted_review_calls;
mod hosted_service_calls;
#[cfg(feature = "local")]
mod hosts;
mod identity_mismatch;
mod marketplace_audit_calls;
#[cfg(feature = "local")]
mod options;
mod orchestration_calls;
mod pump;
mod reconnect;
mod remote;
#[cfg(feature = "local")]
mod saved_forward;
mod secret_calls;
mod skill_calls;
#[cfg(feature = "local")]
mod spawn;
#[cfg(feature = "local")]
mod ssh_dial;
mod subscription;
mod team_calls;
mod terminal_attach;
mod transport;
mod typed_calls;
#[cfg(all(windows, feature = "local"))]
mod windows_handle_inheritance;

pub use client::Client;
pub use device_name::default_device_name;
pub use error::ClientError;
#[cfg(feature = "local")]
pub use error::profile_refusal;
pub use forward_calls::{ForwardEnd, ForwardHandle};
#[cfg(feature = "local")]
pub use forward_restore::{ForwardReport, ForwardState, restore_saved_forwards};
pub use handshake::Welcome;
pub use host_link::{HostDial, LiveHost, LiveState, LiveWatch};
pub use host_storage::{HostRecord, HostRemoved, HostStorage, SshRoute, validate_host_name};
#[cfg(feature = "local")]
pub use hosts::{DeviceRevocation, Hosts, SshInstall};
pub use identity_mismatch::{IDENTITY_MISMATCH_CODE, IdentityMismatch, TrustedFrom};
pub use massorca_net::{SpliceEnd, SpliceReport};
#[cfg(feature = "local")]
pub use options::{Autostart, ConnectOptions};
pub use reconnect::{
    AttachStep, Backoff, Connect, Link, RECONNECT_MAX, RECONNECT_RESET_AFTER, RECONNECT_START,
    Reopen, Resilient, ResilientAttach, ResilientSubscription, is_transient, jittered,
};
#[cfg(feature = "local")]
pub use remote::RouteDialOptions;
#[cfg(feature = "local")]
pub use saved_forward::{RefusedForward, SavedForward, SavedForwardError, SavedForwards};
pub use subscription::{StreamItem, Subscription};
pub use terminal_attach::{AttachUpdate, TerminalAttachment};
pub use transport::{FrameIo, FrameQueues};
