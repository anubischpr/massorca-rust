//! The per-user LaunchAgent that runs the service on a macOS host (REM-23, decision 0220). It is loaded only into the
//! user's own `gui/<uid>` domain: `user/<uid>` fails on recent macOS, and a system daemon would need root.

use std::fmt::Write;

use crate::bootstrap::{BootstrapError, SERVICE_LOG, remote_rest, validate_listen};

/// The launchd label of the service; its property list is `<label>.plist` in `~/Library/LaunchAgents`.
pub const LABEL: &str = "dev.massorca.service";

/// The property list as it is shown to people.
pub fn plist_path_display() -> String {
    format!("~/Library/LaunchAgents/{LABEL}.plist")
}

/// The property list as the host's shell expands it.
fn plist_file() -> String {
    format!("$HOME/Library/LaunchAgents/{LABEL}.plist")
}

/// Exits 0 only while the user is logged in at the Mac's desktop: the `gui/<uid>` domain exists only then.
pub fn desktop_session_probe() -> String {
    "launchctl print \"gui/$(id -u)\" >/dev/null 2>&1".to_owned()
}

/// Exits 0 while the service's agent is loaded in the user's domain.
pub fn loaded_probe() -> String {
    format!("launchctl print \"gui/$(id -u)/{LABEL}\" >/dev/null 2>&1")
}

/// Writes the property list from stdin.
pub fn write_plist_command() -> String {
    format!("cat > \"{}\"", plist_file())
}

pub fn bootout_command() -> String {
    format!("launchctl bootout \"gui/$(id -u)/{LABEL}\"")
}

pub fn bootstrap_command() -> String {
    format!("launchctl bootstrap \"gui/$(id -u)\" \"{}\"", plist_file())
}

pub fn remove_plist_command() -> String {
    format!("rm -f \"{}\"", plist_file())
}

/// The agent for the install directory `~/<rest>`, as the systemd unit is on Linux (decision 0045). The shell sets the
/// service home and replaces itself with `massorca service run`, so launchd supervises massorca itself; standard error
/// goes to `~/<rest>/<SERVICE_LOG>`, since launchd would otherwise discard it. `rest` and each listen address are both
/// written into the script, so they are checked here too, not only by the caller (decision 0220).
pub fn service_plist(rest: &str, listen: &[String]) -> Result<String, BootstrapError> {
    remote_rest(&format!("~/{rest}"))?;
    let mut arguments = String::new();
    for address in listen {
        validate_listen(address)?;
        let _ = write!(arguments, " --listen '{address}'");
    }
    let script = format!(
        "export MASSORCA_HOME=\"$HOME/{rest}/home\"; \
         exec \"$HOME/{rest}/bin/massorca\" service run{arguments} --log-stderr 2>>\"$HOME/{rest}/{SERVICE_LOG}\""
    );
    Ok(property_list(LABEL, &["/bin/sh", "-c", script.as_str()]))
}

/// A launchd property list that runs `program_arguments` at load and restarts it after a failed exit, five seconds
/// apart, as systemd's `Restart=on-failure` and `RestartSec=5` do. Every value is XML-escaped.
fn property_list(label: &str, program_arguments: &[&str]) -> String {
    let mut arguments = String::new();
    for argument in program_arguments {
        let _ = writeln!(arguments, "\t\t<string>{}</string>", xml_escape(argument));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         {arguments}\t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<dict>\n\
         \t\t<key>SuccessfulExit</key>\n\
         \t\t<false/>\n\
         \t</dict>\n\
         \t<key>ThrottleInterval</key>\n\
         \t<integer>5</integer>\n\
         </dict>\n\
         </plist>\n",
        label = xml_escape(label),
    )
}

fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            c => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of each `<string>` element in order, with the XML escapes undone.
    fn strings(plist: &str) -> Vec<String> {
        plist
            .split("<string>")
            .skip(1)
            .map(|rest| {
                let end = rest.find("</string>").expect("a closing tag");
                rest[..end]
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&apos;", "'")
                    .replace("&amp;", "&")
            })
            .collect()
    }

    #[test]
    fn every_value_is_xml_escaped_and_reads_back_unchanged() {
        let value = "a & b <c> \"d\" 'e'";
        let plist = property_list("dev.massorca.test", &[value]);
        assert!(
            plist.contains("<string>a &amp; b &lt;c&gt; &quot;d&quot; &apos;e&apos;</string>"),
            "{plist}"
        );
        assert_eq!(strings(&plist), ["dev.massorca.test", value]);
    }

    #[test]
    fn the_service_runs_massorca_through_sh_with_its_home_and_listen_addresses() {
        let listen = ["tailscale".to_owned(), "[fd7a::1]:7347".to_owned()];
        let plist = service_plist(".massorca", &listen).expect("valid addresses");
        assert_eq!(
            strings(&plist),
            [
                LABEL,
                "/bin/sh",
                "-c",
                "export MASSORCA_HOME=\"$HOME/.massorca/home\"; exec \"$HOME/.massorca/bin/massorca\" service run --listen 'tailscale' --listen '[fd7a::1]:7347' --log-stderr 2>>\"$HOME/.massorca/service.log\"",
            ]
        );
    }

    #[test]
    fn a_listen_address_or_directory_that_would_not_validate_is_refused_before_the_script_is_written()
     {
        for address in ["0.0.0.0:7347; rm -rf ~", "a b", "$(id)"] {
            let listen = [address.to_owned()];
            assert!(
                matches!(
                    service_plist(".massorca", &listen),
                    Err(BootstrapError::InvalidPlan(_))
                ),
                "{address}"
            );
        }
        assert!(matches!(
            service_plist("x\"; touch y", &[]),
            Err(BootstrapError::InvalidPlan(_))
        ));
    }

    #[test]
    fn the_agent_starts_at_load_and_restarts_after_a_failed_exit() {
        let plist = service_plist(".massorca", &[]).expect("no listen addresses");
        assert!(
            plist.contains("<key>RunAtLoad</key>\n\t<true/>\n"),
            "{plist}"
        );
        assert!(
            plist.contains(
                "<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n"
            ),
            "{plist}"
        );
        assert!(
            plist.contains("<key>ThrottleInterval</key>\n\t<integer>5</integer>\n"),
            "{plist}"
        );
    }
}
