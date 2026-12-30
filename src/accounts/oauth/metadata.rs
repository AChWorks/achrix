// SPDX-License-Identifier: MPL-2.0
//! Public client metadata. A manual import is a local registration, whereas
//! a CIMD URL must independently authorize this exact callback on each use.
use super::{Authorization, callback, invalid};
use crate::outbound::{Purpose, fetch};
use laravel::Result;
use serde_json::Value;
use url::Url;

const METHODS: &str = "token_endpoint_auth_methods_supported";
const METHOD: &str = "token_endpoint_auth_method";

pub(crate) fn supports_public(object: &Value) -> bool {
    if object.get(METHODS).is_some() {
        supports(object, METHODS, "none")
    } else {
        object.get(METHOD).is_none_or(|m| m == "none")
    }
}

fn identifier(id: &str) -> bool {
    let Ok(url) = Url::parse(id) else {
        return false;
    };
    // URL parsing normalizes userinfo and dot segments. Check the original
    // spelling as well, without canonicalizing the identifier for comparison.
    let Some((_, rest)) = id.split_once("://") else {
        return false;
    };
    let Some((host, path)) = rest
        .split('?')
        .next()
        .and_then(|value| value.split_once('/'))
    else {
        return false;
    };
    url.scheme() == "https"
        && url.host().is_some()
        && !host.is_empty()
        && !host.contains('@')
        && !path.is_empty()
        && url.fragment().is_none()
        && id.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
        && !path.split('/').any(|segment| {
            matches!(
                percent_encoding::percent_decode_str(segment)
                    .decode_utf8()
                    .as_deref(),
                Ok("." | "..")
            )
        })
}

// Reject duplicate top-level properties, including contradictory client IDs,
// rather than letting the JSON map silently select the last occurrence.
struct Document;
impl<'de> serde::de::Visitor<'de> for Document {
    type Value = Value;

    fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.write_str("OAuth client metadata object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut input: A,
    ) -> std::result::Result<Value, A::Error> {
        let mut object = serde_json::Map::new();
        while let Some((name, value)) = input.next_entry()? {
            if object.insert(name, value).is_some() {
                return Err(serde::de::Error::custom(
                    "duplicate client metadata property",
                ));
            }
        }
        Ok(Value::Object(object))
    }
}

fn supports(object: &Value, key: &str, required: &str) -> bool {
    object.get(key).is_none_or(|values| {
        values.as_array().is_some_and(|values| {
            values
                .iter()
                .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                && values.iter().any(|v| v == required)
        })
    })
}

// Public metadata must not advertise shared secrets or contain private keys.
// Unused remote references (including jwks_uri and presentation assets) are
// never fetched by this public-client implementation.
fn invalid_credentials(fields: &Value) -> bool {
    !supports_public(fields)
        || fields.get("client_secret").is_some()
        || fields.get("client_secret_expires_at").is_some()
        || fields.get(METHOD).is_some_and(|m| {
            m.as_str()
                .is_none_or(|s| s.is_empty() || !supports(fields, METHODS, s))
        })
        || fields[METHODS].as_array().is_some_and(|methods| {
            methods
                .iter()
                .any(|m| m.as_str().is_some_and(|s| s.starts_with("client_secret_")))
        })
        || fields.get("jwks").is_some_and(|jwks| {
            fields.get("jwks_uri").is_some()
                || jwks["keys"].as_array().is_none_or(|keys| {
                    keys.iter().any(|key| {
                        !key.is_object()
                            || ["d", "k", "p", "q", "dp", "dq", "qi", "oth"]
                                .iter()
                                .any(|k| key.get(*k).is_some())
                    })
                })
        })
}

fn validate(bytes: &[u8], request: &Authorization) -> Result<bool> {
    let mut input = serde_json::Deserializer::from_slice(bytes);
    let fields =
        serde::Deserializer::deserialize_map(&mut input, Document).map_err(|_| invalid())?;
    input.end().map_err(|_| invalid())?;

    if fields["client_id"] != request.client_id
        || fields["client_name"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
        || !supports(&fields, "redirect_uris", &request.redirect_uri)
        || !fields["redirect_uris"].is_array()
        || !callback(&request.redirect_uri)
        || !supports(&fields, "grant_types", "authorization_code")
        || !supports(&fields, "response_types", "code")
        || invalid_credentials(&fields)
    {
        return Err(invalid());
    }
    // RFC 7591 defaults grant_types to authorization_code alone.
    Ok(fields["grant_types"]
        .as_array()
        .is_some_and(|types| types.iter().any(|v| v == "refresh_token")))
}

pub(super) async fn verify(request: &Authorization) -> Result<bool> {
    if !Purpose::Metadata.enabled()
        || !identifier(&request.client_id)
        || !callback(&request.redirect_uri)
    {
        return Err(super::denied());
    }
    let document = fetch(Purpose::Metadata, &request.client_id).await?;
    let bytes = laravel::task::spawn_blocking(move || std::fs::read(document.path()))
        .await?
        .map_err(|_| laravel::Error::msg("OAuth metadata unavailable"))?;
    validate(&bytes, request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> Authorization {
        Authorization {
            client_id: "https://client.example/oauth/client.json".into(),
            redirect_uri: "https://client.example/oauth/callback".into(),
            resource: "https://site.example/mcp".into(),
            scope: "content:read".into(),
            code_challenge: String::new(),
            code_challenge_method: "S256".into(),
        }
    }

    fn document() -> Value {
        let req = request();
        json!({"client_id":req.client_id,"client_name":"Example","redirect_uris":[req.redirect_uri]})
    }

    #[test]
    fn only_https_identifiers_with_a_real_document_path() {
        for uri in [
            "https://client.example:443/meta.json",
            "https://client.example/meta?version=1",
        ] {
            assert!(identifier(uri));
        }
        for uri in [
            "http://client.example/a",
            "https://client.example",
            "https://client.example/?query=/a",
            "https://user@client.example/a",
            "https://@client.example/a",
            "https://client.example/a#x",
            "https://client.example/path/./a",
            "https://client.example/path/../a",
            "https://client.example/path/%2E%2e/a",
            "https://client.example/a b",
            "https://client.example/a\t",
        ] {
            assert!(!identifier(uri), "{uri}");
        }
    }

    #[test]
    fn public_method_selection_and_renewal_require_supported_grants() {
        let req = request();
        let mut doc = document();
        assert!(!validate(doc.to_string().as_bytes(), &req).unwrap());
        doc["grant_types"] = json!(["authorization_code"]);
        assert!(!validate(doc.to_string().as_bytes(), &req).unwrap());
        doc["response_types"] = json!(["code"]);
        doc["grant_types"] = json!([
            "authorization_code",
            "refresh_token",
            "urn:ietf:params:oauth:grant-type:jwt-bearer"
        ]);
        doc["token_endpoint_auth_methods_supported"] = json!(["none", "private_key_jwt"]);
        doc["token_endpoint_auth_method"] = json!("private_key_jwt");
        doc["jwks_uri"] = json!("https://client.example/oauth/jwks.json");
        assert!(validate(doc.to_string().as_bytes(), &req).unwrap());
        doc["redirect_uris"] = json!(["https://client.example/oauth/changed"]);
        assert!(validate(doc.to_string().as_bytes(), &req).is_err());
    }

    #[test]
    fn malformed_or_conflicting_public_documents_cannot_register() {
        let req = request();
        for change in [
            json!({"client_id":"https://client.example:443/oauth/client.json"}),
            json!({"client_name":" "}),
            json!({"redirect_uris":[]}),
            json!({"redirect_uris":[req.redirect_uri,42]}),
            json!({"redirect_uris":["https://client.example/oauth/*"]}),
            json!({"token_endpoint_auth_method":"private_key_jwt"}),
            json!({"token_endpoint_auth_methods_supported":["none","client_secret_basic"]}),
            json!({"token_endpoint_auth_method":"private_key_jwt","token_endpoint_auth_methods_supported":["none"]}),
            json!({"client_secret":null}),
            json!({"client_secret_expires_at":0}),
            json!({"jwks":{"keys":[{"k":"x"}]}}),
            json!({"jwks":{"keys":[]},"jwks_uri":"https://client.example/keys"}),
            json!({"grant_types":["refresh_token"]}),
            json!({"response_types":["token"]}),
        ] {
            let mut doc = document();
            doc.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            assert!(
                validate(doc.to_string().as_bytes(), &req).is_err(),
                "{change}"
            );
        }
        let repeated = format!(r#"{{"client_id":"other",{}"#, &document().to_string()[1..]);
        assert!(validate(repeated.as_bytes(), &req).is_err());
    }
}
