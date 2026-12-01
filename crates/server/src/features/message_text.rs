//! Checks and encodings shared by the message features: a subject and a body as a bot's prompt holds them (decision
//! 0129), and the stored wire name of a unit enum value (decision 0194).

use massorca_protocol::ErrorBody;
use massorca_protocol::methods::team_room::{MAX_MESSAGE_BODY_BYTES, MAX_MESSAGE_SUBJECT_CHARS};
use serde::Serialize;

use super::teams::{invalid, non_blank};

pub(crate) fn checked_subject(subject: &str) -> Result<String, ErrorBody> {
    let subject = non_blank(subject, "the subject")?;
    if subject.chars().count() > MAX_MESSAGE_SUBJECT_CHARS {
        return Err(invalid(format!(
            "a subject holds at most {MAX_MESSAGE_SUBJECT_CHARS} characters"
        )));
    }
    if subject.chars().any(char::is_control) {
        return Err(invalid("a subject is one line without control characters"));
    }
    Ok(subject)
}

/// A body fits one agent prompt and holds no control character a terminal could act on (decision 0058).
pub(crate) fn checked_body(body: &str) -> Result<String, ErrorBody> {
    let body = non_blank(body, "the body")?;
    if body.len() > MAX_MESSAGE_BODY_BYTES {
        return Err(invalid(format!(
            "a body holds at most {MAX_MESSAGE_BODY_BYTES} bytes"
        )));
    }
    if body
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
    {
        return Err(invalid(
            "a body holds no control characters other than tab and line breaks",
        ));
    }
    Ok(body)
}

/// The protocol's name of a unit enum value, as the store keeps it.
pub(crate) fn wire_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        _ => String::new(),
    }
}
