//! The blob agy keeps its sign-in in (decision 0159): which shapes are accepted, and the identity read from it. Every
//! decoded buffer is zeroed when dropped; only the auth method and the identity are copied out.

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use zeroize::Zeroizing;

use crate::access_token::{find_optional, find_token};
use crate::account_check::MAX_TEXT_CHARS;

/// The largest blob read, from any store.
pub(crate) const MAX_BLOB_BYTES: usize = 64 * 1024;

/// go-keyring's prefix for a value it stored base64 encoded.
const BASE64_PREFIX: &str = "go-keyring-base64:";
/// go-keyring's prefix for a value it stored hex encoded.
const HEX_PREFIX: &str = "go-keyring-encoded:";

/// A JWT payload is unpadded base64url; a padded one is accepted too.
const JWT_PAYLOAD: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// What a readable blob says: how agy signed in, and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignIn {
    pub(crate) auth_method: String,
    pub(crate) identity: String,
}

/// The sign-in in `blob`, or `None` when it is not one of the accepted shapes, is larger than [`MAX_BLOB_BYTES`], lacks
/// `auth_method` or `token.access_token`, or names no identity.
pub(crate) fn decode(blob: &[u8]) -> Option<SignIn> {
    if blob.len() > MAX_BLOB_BYTES {
        return None;
    }
    let text = std::str::from_utf8(blob).ok()?;
    let json = unwrap_shape(text.trim())?;
    let json = std::str::from_utf8(&json).ok()?;
    sign_in_of(json)
}

/// The JSON text inside one of the accepted shapes, as zeroed bytes.
fn unwrap_shape(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    if let Some(encoded) = text.strip_prefix(BASE64_PREFIX) {
        return base64_decode(&STANDARD, encoded);
    }
    if let Some(encoded) = text.strip_prefix(HEX_PREFIX) {
        return hex_decode(encoded);
    }
    text.starts_with('{')
        .then(|| Zeroizing::new(text.as_bytes().to_vec()))
}

/// Base64 decoded into one buffer allocated at full size, so no reallocation leaves an unzeroed copy behind.
fn base64_decode(engine: &GeneralPurpose, encoded: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(encoded.len().div_ceil(4) * 3));
    engine.decode_vec(encoded, &mut bytes).ok()?;
    Some(bytes)
}

/// Lower- or upper-case hex, two digits per byte, into one buffer allocated at full size.
fn hex_decode(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(pairs.len()));
    for [high, low] in pairs {
        let high = char::from(*high).to_digit(16)?;
        let low = char::from(*low).to_digit(16)?;
        bytes.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(bytes)
}

fn sign_in_of(json: &str) -> Option<SignIn> {
    let auth_method = find_token(json, &["auth_method"])?;
    // Only its presence is checked: the token itself is never copied.
    find_token(json, &["token", "access_token"])?;
    let identity = identity_of(json)?;
    Some(SignIn {
        auth_method: auth_method.to_owned(),
        identity,
    })
}

/// The JWT's `email`, else `id_token_email`, else the JWT's `iss` and `sub`.
fn identity_of(json: &str) -> Option<String> {
    let id_token = optional_at_either(json, "id_token");
    let claims = id_token.and_then(jwt_claims);
    let claims_text = claims
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok());
    if let Some(email) = claims_text.and_then(|text| optional(text, &["email"])) {
        return plain_email(email);
    }
    if let Some(email) = optional_at_either(json, "id_token_email") {
        return plain_email(email);
    }
    let text = claims_text?;
    let (issuer, subject) = (optional(text, &["iss"])?, optional(text, &["sub"])?);
    plain_text(&format!("{subject} ({issuer})"))
}

/// The plain string under `name` at the top level, else under `token`.
fn optional_at_either<'t>(json: &'t str, name: &str) -> Option<&'t str> {
    optional(json, &[name]).or_else(|| optional(json, &["token", name]))
}

fn optional<'t>(json: &'t str, path: &[&str]) -> Option<&'t str> {
    find_optional(json, path).ok().flatten()
}

/// The decoded payload of a three-part JWT, unverified: it only names who signed in.
fn jwt_claims(token: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut parts = token.split('.');
    let (_header, payload, _signature) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    base64_decode(&JWT_PAYLOAD, payload)
}

fn plain_email(email: &str) -> Option<String> {
    email.contains('@').then(|| plain_text(email)).flatten()
}

/// An identity as accounts keep one: trimmed, not empty, at most [`MAX_TEXT_CHARS`] characters, no control character.
fn plain_text(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()
        && text.chars().count() <= MAX_TEXT_CHARS
        && !text.chars().any(char::is_control))
    .then(|| text.to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::engine::general_purpose;

    /// A JWT with `claims` as its payload; header and signature are placeholders.
    pub(crate) fn jwt(claims: &serde_json::Value) -> String {
        let payload = general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("e30.{payload}.c2ln")
    }

    /// A blob of agy's JSON with `extra` merged in at the top level.
    pub(crate) fn blob_json(extra: &serde_json::Value) -> String {
        let mut value = serde_json::json!({
            "auth_method": "oauth",
            "token": { "access_token": "placeholder-access", "refresh_token": "placeholder-refresh" }
        });
        if let (Some(target), Some(source)) = (value.as_object_mut(), extra.as_object()) {
            for (key, item) in source {
                target.insert(key.clone(), item.clone());
            }
        }
        value.to_string()
    }

    fn email_blob() -> String {
        blob_json(&serde_json::json!({
            "id_token": jwt(&serde_json::json!({ "email": "person@example.com", "iss": "issuer", "sub": "1" }))
        }))
    }

    fn signed(identity: &str) -> Option<SignIn> {
        Some(SignIn {
            auth_method: "oauth".to_owned(),
            identity: identity.to_owned(),
        })
    }

    #[test]
    fn raw_json_base64_and_hex_shapes_are_accepted() {
        let json = email_blob();
        let hex: String = json.bytes().map(|byte| format!("{byte:02x}")).collect();
        for blob in [
            json.clone(),
            format!("{json}\n"),
            format!("{BASE64_PREFIX}{}", STANDARD.encode(&json)),
            format!("{HEX_PREFIX}{hex}"),
            format!("{HEX_PREFIX}{}", hex.to_uppercase()),
        ] {
            assert_eq!(decode(blob.as_bytes()), signed("person@example.com"));
        }
    }

    #[test]
    fn any_other_shape_is_unreadable() {
        let json = email_blob();
        for blob in [
            String::new(),
            "not json".to_owned(),
            format!("prefix:{json}"),
            format!("{BASE64_PREFIX}!!!"),
            format!("{HEX_PREFIX}abc"),
            format!("{HEX_PREFIX}zz"),
            format!("go-keyring-other:{json}"),
            "[1, 2]".to_owned(),
        ] {
            assert_eq!(decode(blob.as_bytes()), None, "{blob}");
        }
        assert_eq!(decode(&[0xff, 0xfe, b'{']), None, "not UTF-8");
    }

    #[test]
    fn a_blob_over_the_cap_is_unreadable() {
        let padding = "x".repeat(MAX_BLOB_BYTES);
        let blob = blob_json(
            &serde_json::json!({ "id_token_email": "person@example.com", "pad": padding }),
        );
        assert!(blob.len() > MAX_BLOB_BYTES);
        assert_eq!(decode(blob.as_bytes()), None);
    }

    #[test]
    fn a_missing_access_token_or_auth_method_is_unreadable() {
        let no_token = serde_json::json!({
            "auth_method": "oauth",
            "token": {},
            "id_token_email": "person@example.com"
        });
        let no_method = serde_json::json!({
            "token": { "access_token": "placeholder-access" },
            "id_token_email": "person@example.com"
        });
        for blob in [no_token, no_method] {
            assert_eq!(decode(blob.to_string().as_bytes()), None, "{blob}");
        }
    }

    #[test]
    fn the_jwt_email_is_preferred_then_id_token_email_then_issuer_and_subject() {
        let with_both = blob_json(&serde_json::json!({
            "id_token": jwt(&serde_json::json!({ "email": "jwt@example.com", "iss": "issuer", "sub": "1" })),
            "id_token_email": "plain@example.com"
        }));
        assert_eq!(decode(with_both.as_bytes()), signed("jwt@example.com"));

        let plain = blob_json(&serde_json::json!({ "id_token_email": "plain@example.com" }));
        assert_eq!(decode(plain.as_bytes()), signed("plain@example.com"));

        let subject = blob_json(&serde_json::json!({
            "id_token": jwt(&serde_json::json!({ "iss": "https://issuer.example", "sub": "1234" }))
        }));
        assert_eq!(
            decode(subject.as_bytes()),
            signed("1234 (https://issuer.example)")
        );
    }

    #[test]
    fn an_id_token_under_token_is_read_too() {
        let blob = serde_json::json!({
            "auth_method": "oauth",
            "token": {
                "access_token": "placeholder-access",
                "id_token": jwt(&serde_json::json!({ "email": "nested@example.com" }))
            }
        });
        assert_eq!(
            decode(blob.to_string().as_bytes()),
            signed("nested@example.com")
        );
    }

    #[test]
    fn no_identity_is_unreadable() {
        let none = blob_json(&serde_json::json!({}));
        let broken_jwt = blob_json(&serde_json::json!({ "id_token": "not-a-jwt" }));
        let no_subject = blob_json(
            &serde_json::json!({ "id_token": jwt(&serde_json::json!({ "iss": "issuer" })) }),
        );
        let not_email = blob_json(&serde_json::json!({ "id_token_email": "nobody" }));
        for blob in [none, broken_jwt, no_subject, not_email] {
            assert_eq!(decode(blob.as_bytes()), None, "{blob}");
        }
    }
}
