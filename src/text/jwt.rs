//! What a JWT says about its holder: the middle part of the token is plain JSON.

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::Value;

use super::time;

fn part(text: &str) -> Option<serde_json::Map<String, Value>> {
    let bytes = BASE64_URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .ok()?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(fields) => Some(fields),
        _ => None,
    }
}

/// The token in the value of a header, with or without `Bearer` before it.
fn token(value: &str) -> Option<&str> {
    let words = value.split([' ', ',', ';', '=']);
    let mut tokens = words.filter(|word| word.starts_with("eyJ") && word.matches('.').count() == 2);
    tokens.next()
}

/// Names and values of what the token in a header holds, with moments as dates. None if there
/// is no token there. `now` is in unix seconds.
pub fn claims(header_value: &str, now: i64) -> Option<Vec<(String, String)>> {
    let mut parts = token(header_value)?.split('.');
    let (head, payload) = (part(parts.next()?)?, part(parts.next()?)?);
    let shown = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let mut list = Vec::new();
    if let Some(algorithm) = head.get("alg") {
        list.push((
            tr!("алгоритм подписи", "signature algorithm").to_string(),
            shown(algorithm),
        ));
    }
    for (name, value) in &payload {
        let moment = value
            .as_i64()
            .filter(|_| ["exp", "iat", "nbf", "auth_time"].contains(&name.as_str()));
        let value = match moment {
            Some(at) if name == "exp" && at <= now => {
                trf!("{} — срок истёк", "{} — expired", time::date_time(at))
            }
            Some(at) if name == "exp" => trf!("{} — действует", "{} — valid", time::date_time(at)),
            Some(at) => time::date_time(at),
            None => shown(value),
        };
        list.push((name.clone(), value));
    }
    Some(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tokens() {
        // {"alg":"HS256","typ":"JWT"} . {"sub":"42","name":"Анна","admin":true,"exp":1700000000}
        let token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.\
                     eyJzdWIiOiI0MiIsIm5hbWUiOiLQkNC90L3QsCIsImFkbWluIjp0cnVlLCJleHAiOjE3MDAwMDAwMDB9.\
                     c2lnbmF0dXJl";
        let found = claims(&format!("Bearer {token}"), 1_800_000_000).unwrap();
        let get = |name: &str| {
            found
                .iter()
                .find(|pair| pair.0 == name)
                .map(|pair| pair.1.as_str())
        };
        assert_eq!(get("алгоритм подписи"), Some("HS256"));
        assert_eq!(
            (get("sub"), get("name"), get("admin")),
            (Some("42"), Some("Анна"), Some("true"))
        );
        assert!(get("exp").unwrap().ends_with("срок истёк"));
        let valid = claims(&format!("session={token}; x=1"), 1_600_000_000).unwrap();
        assert!(valid.iter().any(|pair| pair.1.ends_with("действует")));
        for wrong in ["Bearer abc", "Basic dXNlcjpwYXNz", "eyJ.x.y", ""] {
            assert!(claims(wrong, 0).is_none(), "{wrong}");
        }
    }
}
