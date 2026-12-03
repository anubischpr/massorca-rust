//! The access token inside a kind's credential file (decision 0176), and Codex's account id (amendment A1): the only
//! parts of the file that leave this crate. The token's expiry is read here too (decision 0056, amendment of 2026-11-30),
//! and leaves only as a time.
//!
//! The file is parsed in place: each value comes back borrowed from the zeroed read buffer, so no copy of the file, its
//! refresh token or any other field is made. Only each value is then copied, once, into a zeroed string. A value that
//! is not a plain JSON string (one with escapes would need a copy to unescape) is refused, and every parse error is
//! dropped: an error message may quote what it read.

use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};

/// Where each kind's credential file keeps its access token: two nested object keys.
const TOKEN_PATHS: &[(&str, [&str; 2])] = &[
    // Claude Code's `.credentials.json`: `{ "claudeAiOauth": { "accessToken": ..., "refreshToken": ... } }`.
    ("claude", ["claudeAiOauth", "accessToken"]),
    // Codex's `auth.json`: `{ "tokens": { "access_token": ..., "refresh_token": ... } }`.
    ("codex", ["tokens", "access_token"]),
];

/// Where a kind's credential file keeps the account id lent with its token (decision 0176, amendment A1).
const ACCOUNT_ID_PATHS: &[(&str, [&str; 2])] = &[
    // Codex's `auth.json`: `{ "tokens": { "account_id": ... } }`, sent as the `ChatGPT-Account-Id` header.
    ("codex", ["tokens", "account_id"]),
];

/// Where a kind's credential file keeps when its access token expires, in epoch milliseconds.
const EXPIRY_PATHS: &[(&str, [&str; 2])] = &[
    // Claude Code's `.credentials.json`: `{ "claudeAiOauth": { "expiresAt": 1767225600000 } }`.
    ("claude", ["claudeAiOauth", "expiresAt"]),
];

/// Where a kind's credential file keeps the subscription type the vendor reports for the account, the plan the usage
/// popover shows. Read in the same lend as the token; it is not a secret.
const PLAN_PATHS: &[(&str, [&str; 2])] = &[
    // Claude Code's `.credentials.json`: `{ "claudeAiOauth": { "subscriptionType": "max" } }`.
    ("claude", ["claudeAiOauth", "subscriptionType"]),
];

/// The longest plan lent, in characters, as codex's plan is capped: a longer one is not lent.
const MAX_PLAN_CHARS: usize = 64;

/// The kinds whose access token is a JWT that carries its own expiry, `exp` in epoch seconds. Codex's `auth.json` keeps
/// no expiry beside its token, only `last_refresh`, which says when it was refreshed, not when it ends.
const JWT_EXPIRY_KINDS: &[&str] = &["codex"];

/// The path of `kind`'s access token in its credential file; `None` when this crate knows none.
pub(crate) fn token_path(kind: &str) -> Option<[&'static str; 2]> {
    path_of(TOKEN_PATHS, kind)
}

/// The path of `kind`'s account id in its credential file; `None` for every kind but `codex`.
pub(crate) fn account_id_path(kind: &str) -> Option<[&'static str; 2]> {
    path_of(ACCOUNT_ID_PATHS, kind)
}

fn path_of(table: &[(&str, [&'static str; 2])], kind: &str) -> Option<[&'static str; 2]> {
    table
        .iter()
        .find(|(id, _)| *id == kind)
        .map(|(_, path)| *path)
}

/// An optional value that is present but unusable. It holds nothing read.
#[derive(Debug)]
pub(crate) struct Unusable;

/// The optional plain string at `path` in the JSON object `text`, borrowed from `text`: `Ok(None)` when its key is
/// missing or its value is null; [`Unusable`] when the text is not one JSON object, a key on the path is repeated, or
/// the value is anything but a plain non-empty string (one with escapes included).
pub(crate) fn find_optional<'t>(text: &'t str, path: &[&str]) -> Result<Option<&'t str>, Unusable> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let found = Path(path, Token)
        .deserialize(&mut deserializer)
        .map_err(|_| Unusable)?;
    deserializer.end().map_err(|_| Unusable)?;
    match found {
        Some("") => Err(Unusable),
        found => Ok(found),
    }
}

/// The non-empty plain string at `path` in the JSON object `text`, borrowed from `text`; `None` when the text is not
/// one JSON object, a key on the path is missing or repeated, or the value is not a plain non-empty string.
pub(crate) fn find_token<'t>(text: &'t str, path: &[&str]) -> Option<&'t str> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let found = Path(path, Token).deserialize(&mut deserializer).ok()??;
    deserializer.end().ok()?;
    (!found.is_empty()).then_some(found)
}

/// The plan the vendor reports for the account, as the vendor writes it, from `text` (the credential file of `kind`):
/// `None` when the kind keeps none, the key is missing, null, empty, not a plain string, or over [`MAX_PLAN_CHARS`]
/// characters. A plan is optional, so none of these fails the lend.
pub(crate) fn plan_of<'t>(kind: &str, text: &'t str) -> Option<&'t str> {
    let path = path_of(PLAN_PATHS, kind)?;
    find_token(text, &path).filter(|plan| plan.chars().count() <= MAX_PLAN_CHARS)
}

/// When the access token of `kind` expires, in epoch milliseconds: from `text`, the credential file, for a kind that
/// keeps it there, or from the token itself for a kind whose token is a JWT ([`jwt_expiry_ms`]). `None` when the kind
/// keeps none, or it is missing or odd: the token is then sent, and the vendor's answer decides.
pub(crate) fn expiry_ms(kind: &str, text: &str, token: &str) -> Option<i64> {
    if JWT_EXPIRY_KINDS.contains(&kind) {
        return jwt_expiry_ms(token);
    }
    let path = path_of(EXPIRY_PATHS, kind)?;
    find_number(text, &path).and_then(epoch_ms)
}

/// The number at `path` in the JSON object `text`; `None` when it is missing, null or not a number, or the text is not
/// one JSON object with each key on the path once.
fn find_number(text: &str, path: &[&str]) -> Option<f64> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let found = Path(path, Number).deserialize(&mut deserializer).ok()??;
    deserializer.end().ok()?;
    Some(found)
}

/// The `exp` claim of a JWT, in epoch milliseconds, read without verifying the token: it only says when to stop sending
/// it. The decoded claims are zeroed when dropped, and nothing else of them is kept.
fn jwt_expiry_ms(token: &str) -> Option<i64> {
    let mut parts = token.split('.');
    let (_header, payload, _signature) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let claims = zeroize::Zeroizing::new(base64url_decode(payload)?);
    let text = std::str::from_utf8(&claims).ok()?;
    find_number(text, &["exp"]).and_then(|seconds| epoch_ms(seconds * 1000.0))
}

/// A whole number of epoch milliseconds, for a finite non-negative time an `i64` holds exactly.
#[allow(clippy::cast_possible_truncation)]
fn epoch_ms(value: f64) -> Option<i64> {
    (value.is_finite() && (0.0..9e15).contains(&value)).then(|| value.round() as i64)
}

/// Unpadded base64url, as a JWT uses it; `None` for any other character or a length no encoding gives.
fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let mut bits: u32 = 0;
    let mut count = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push(u8::try_from(bits >> count).ok()?);
            bits &= (1 << count) - 1;
        }
    }
    // A leftover of 6 bits is a length no encoding gives; 0, 2 or 4 bits end a whole or an unpadded tail.
    (count < 6).then_some(bytes)
}

/// Walks one key of the path, or reads its value with the leaf visitor when none is left.
struct Path<'p, V>(&'p [&'p str], V);

impl<'de, V: Visitor<'de> + Copy> DeserializeSeed<'de> for Path<'_, V>
where
    V::Value: Default,
{
    type Value = V::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        match self.0.split_first() {
            None => deserializer.deserialize_any(self.1),
            Some((name, rest)) => deserializer.deserialize_any(Object {
                name,
                rest,
                leaf: self.1,
            }),
        }
    }
}

/// The error for a string where none is wanted. It is fixed, so it never quotes the string.
fn string_refused<E: de::Error>() -> E {
    E::custom("a string is not accepted here")
}

/// The token itself: a string borrowed from the input.
#[derive(Clone, Copy)]
struct Token;

impl<'de> Visitor<'de> for Token {
    type Value = Option<&'de str>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain string")
    }

    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Self::Value, E> {
        Ok(Some(value))
    }

    // A null is no value, as a missing key is.
    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    // A string with escapes arrives unescaped in a scratch buffer: refused, so it is never copied.
    fn visit_str<E: de::Error>(self, _value: &str) -> Result<Self::Value, E> {
        Err(string_refused())
    }

    fn visit_string<E: de::Error>(self, _value: String) -> Result<Self::Value, E> {
        Err(string_refused())
    }
}

/// A number, integer or not, as `f64`. A string is refused, as [`Token`] refuses what it does not take.
#[derive(Clone, Copy)]
struct Number;

impl<'de> Visitor<'de> for Number {
    type Value = Option<f64>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number")
    }

    #[allow(clippy::cast_precision_loss)]
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(Some(value as f64))
    }

    #[allow(clippy::cast_precision_loss)]
    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Some(value as f64))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        Ok(Some(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_borrowed_str<E: de::Error>(self, _value: &'de str) -> Result<Self::Value, E> {
        Err(string_refused())
    }

    fn visit_str<E: de::Error>(self, _value: &str) -> Result<Self::Value, E> {
        Err(string_refused())
    }

    fn visit_string<E: de::Error>(self, _value: String) -> Result<Self::Value, E> {
        Err(string_refused())
    }
}

/// An object on the path: the value of `name`, walked with `rest`; every other value is skipped unread.
struct Object<'p, V> {
    name: &'p str,
    rest: &'p [&'p str],
    leaf: V,
}

impl<'de, V: Visitor<'de> + Copy> Visitor<'de> for Object<'_, V>
where
    V::Value: Default,
{
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut found: Option<V::Value> = None;
        while let Some(key) = map.next_key::<&str>()? {
            if key == self.name {
                if found.is_some() {
                    return Err(de::Error::custom("a key is repeated"));
                }
                found = Some(map.next_value_seed(Path(self.rest, self.leaf))?);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(found.unwrap_or_default())
    }

    fn visit_borrowed_str<E: de::Error>(self, _value: &'de str) -> Result<Self::Value, E> {
        Err(string_refused())
    }

    fn visit_str<E: de::Error>(self, _value: &str) -> Result<Self::Value, E> {
        Err(string_refused())
    }

    fn visit_string<E: de::Error>(self, _value: String) -> Result<Self::Value, E> {
        Err(string_refused())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: [&str; 2] = ["claudeAiOauth", "accessToken"];

    /// A JWT whose claims are `claims`, with a fake header and signature.
    fn jwt(claims: &str) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut encoded = String::new();
        for chunk in claims.as_bytes().chunks(3) {
            let mut block = [0_u8; 3];
            block[..chunk.len()].copy_from_slice(chunk);
            let bits =
                (u32::from(block[0]) << 16) | (u32::from(block[1]) << 8) | u32::from(block[2]);
            for index in 0..=chunk.len() {
                encoded.push(char::from(
                    ALPHABET[((bits >> (18 - 6 * index)) & 63) as usize],
                ));
            }
        }
        format!("fake-header.{encoded}.fake-signature")
    }

    #[test]
    fn each_vendor_kind_has_a_token_path_and_others_have_none() {
        assert_eq!(token_path("claude"), Some(CLAUDE));
        assert_eq!(token_path("codex"), Some(["tokens", "access_token"]));
        assert_eq!(token_path("gentle-shell"), None);
    }

    #[test]
    fn claude_keeps_its_expiry_in_milliseconds_beside_the_token() {
        let text = r#"{"claudeAiOauth":{"accessToken":"fake-access","refreshToken":"fake-refresh","expiresAt":1767225600000}}"#;
        assert_eq!(
            expiry_ms("claude", text, "fake-access"),
            Some(1_767_225_600_000)
        );
        for odd in [
            r#"{"claudeAiOauth":{"accessToken":"fake-access"}}"#,
            r#"{"claudeAiOauth":{"accessToken":"fake-access","expiresAt":null}}"#,
            r#"{"claudeAiOauth":{"accessToken":"fake-access","expiresAt":"1767225600000"}}"#,
            r#"{"claudeAiOauth":{"accessToken":"fake-access","expiresAt":-5}}"#,
            r#"{"claudeAiOauth":{"expiresAt":1,"expiresAt":2}}"#,
            "not json",
        ] {
            assert_eq!(expiry_ms("claude", odd, "fake-access"), None, "{odd}");
        }
        assert_eq!(expiry_ms("gentle-shell", text, "fake-access"), None);
    }

    #[test]
    fn codex_reads_the_exp_claim_of_its_jwt_in_seconds() {
        let file = r#"{"tokens":{"access_token":"x"},"last_refresh":"2026-01-01T00:00:00Z"}"#;
        for claims in [
            r#"{"exp":1767225600,"email":"someone@example.test"}"#,
            r#"{"sub":"x","exp":1767225600}"#,
            r#"{"exp":1767225600.0}"#,
        ] {
            assert_eq!(
                expiry_ms("codex", file, &jwt(claims)),
                Some(1_767_225_600_000),
                "{claims}"
            );
        }
        for token in [
            jwt(r#"{"email":"someone@example.test"}"#),
            jwt(r#"{"exp":"1767225600"}"#),
            jwt("not json"),
            "fake-codex-access".to_owned(),
            "a.b*c.d".to_owned(),
            "a.b.c.d".to_owned(),
            "a.A.c".to_owned(),
        ] {
            assert_eq!(expiry_ms("codex", file, &token), None, "{token}");
        }
    }

    #[test]
    fn only_the_access_token_is_found_and_it_is_borrowed_from_the_file() {
        let text = r#"{"other":{"accessToken":"no"},"claudeAiOauth":{"refreshToken":"fake-refresh","accessToken":"fake-access","expiresAt":1,"scopes":["a\"b"]},"x":[1,{"y":null}]}"#;
        let token = find_token(text, &CLAUDE).unwrap();
        assert_eq!(token, "fake-access");
        let start = text.as_ptr() as usize;
        let at = token.as_ptr() as usize;
        assert!(
            at >= start && at + token.len() <= start + text.len(),
            "the token is a slice of the file, not a copy"
        );
        let codex = r#"{"OPENAI_API_KEY":null,"tokens":{"id_token":"fake-id","access_token":"fake-codex","refresh_token":"fake-refresh","account_id":"fake-account"},"last_refresh":"t"}"#;
        assert_eq!(
            find_token(codex, &["tokens", "access_token"]),
            Some("fake-codex")
        );
    }

    #[test]
    fn claude_lends_its_subscription_type_as_written_and_only_when_it_is_a_plain_string() {
        let plan = |text: &str| plan_of("claude", text).map(str::to_owned);
        let with = |value: &str| {
            format!(
                r#"{{"claudeAiOauth":{{"accessToken":"fake-access","subscriptionType":{value}}}}}"#
            )
        };
        assert_eq!(plan(&with(r#""max""#)).as_deref(), Some("max"));
        assert_eq!(plan(&with(r#""Team""#)).as_deref(), Some("Team"));
        let exactly = "p".repeat(MAX_PLAN_CHARS);
        assert_eq!(
            plan(&with(&format!("\"{exactly}\""))),
            Some(exactly.clone())
        );
        for odd in [
            "null".to_owned(),
            r#""""#.to_owned(),
            "5".to_owned(),
            r#"["max"]"#.to_owned(),
            r#""ma\u0078""#.to_owned(),
            format!("\"{}\"", "p".repeat(MAX_PLAN_CHARS + 1)),
        ] {
            assert_eq!(plan(&with(&odd)), None, "{odd}");
        }
        assert_eq!(
            plan(r#"{"claudeAiOauth":{"accessToken":"fake-access"}}"#),
            None
        );
        assert_eq!(
            plan(
                r#"{"claudeAiOauth":{"accessToken":"a","subscriptionType":"max","subscriptionType":"pro"}}"#
            ),
            None
        );
    }

    #[test]
    fn only_codex_has_an_account_id_path() {
        assert_eq!(account_id_path("codex"), Some(["tokens", "account_id"]));
        assert_eq!(account_id_path("claude"), None);
        assert_eq!(account_id_path("gentle-shell"), None);
    }

    #[test]
    fn an_optional_value_is_borrowed_absent_or_unusable() {
        const ID: [&str; 2] = ["tokens", "account_id"];
        let text = r#"{"tokens":{"access_token":"fake-access","account_id":"fake-account"}}"#;
        let id = find_optional(text, &ID).ok().flatten().unwrap();
        assert_eq!(id, "fake-account");
        let start = text.as_ptr() as usize;
        let at = id.as_ptr() as usize;
        assert!(at >= start && at + id.len() <= start + text.len());
        for absent in [
            r#"{"tokens":{"access_token":"fake-access"}}"#,
            r#"{"tokens":{"account_id":null}}"#,
            r#"{}"#,
        ] {
            assert!(matches!(find_optional(absent, &ID), Ok(None)), "{absent}");
        }
        for unusable in [
            r#"{"tokens":{"account_id":"fake\/id"}}"#,
            r#"{"tokens":{"account_id":""}}"#,
            r#"{"tokens":{"account_id":5}}"#,
            r#"{"tokens":{"account_id":"a","account_id":"b"}}"#,
            r#"{"tokens":"fake"}"#,
            r#"{"tokens":{"account_id":"fake"}} trailing"#,
            "not json",
        ] {
            assert!(find_optional(unusable, &ID).is_err(), "{unusable}");
        }
    }

    #[test]
    fn a_missing_empty_or_odd_token_is_none() {
        for text in [
            r#"{}"#,
            r#"{"claudeAiOauth":{}}"#,
            r#"{"claudeAiOauth":{"refreshToken":"fake-refresh"}}"#,
            r#"{"claudeAiOauth":{"accessToken":""}}"#,
            r#"{"claudeAiOauth":{"accessToken":null}}"#,
            r#"{"claudeAiOauth":{"accessToken":5}}"#,
            r#"{"claudeAiOauth":{"accessToken":["fake"]}}"#,
            r#"{"claudeAiOauth":{"accessToken":{"v":"fake"}}}"#,
            r#"{"claudeAiOauth":{"accessToken":"fake\\escaped"}}"#,
            r#"{"claudeAiOauth":"fake-access"}"#,
            r#"{"claudeAiOauth":{"accessToken":"a","accessToken":"b"}}"#,
            r#"{"claudeAiOauth":{"accessToken":"a"},"claudeAiOauth":{"accessToken":"b"}}"#,
            r#"{"claudeAiOauth":{"accessToken":"fake-access"}} trailing"#,
            r#"["fake-access"]"#,
            r#""fake-access""#,
            "not json",
            "",
        ] {
            assert_eq!(find_token(text, &CLAUDE), None, "{text}");
        }
    }
}
