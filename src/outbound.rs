// SPDX-License-Identifier: MPL-2.0
//! Outbound reads use operator policy only. Never propagate a signed URL,
//! arbitrary response text or a reqwest error (which can contain either).
use crate::editorial::store::invalid;
use laravel::{Error, Result};
use reqwest::{Client, StatusCode, dns, header};
use std::{
    env,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use url::{Host, Origin, Url};

#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    Metadata,
    File,
}

/// Expose only the operating mode, never hostnames, URLs or credentials.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Disabled,
    Public,
    Trusted,
    Invalid,
}

struct Policy {
    origins: Destinations,
    max_bytes: u64,
    timeout: Duration,
}

enum Destinations {
    Disabled,
    Public,
    Trusted(Vec<Origin>),
}

fn configuration_error() -> Error {
    laravel::abort_with(500, "outbound_configuration_error")
}

fn setting(key: &str) -> Result<Option<String>> {
    match env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(configuration_error()),
    }
}

fn positive(value: Option<String>, default: u64) -> Result<u64> {
    match value {
        None => Ok(default),
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(configuration_error),
    }
}

impl Purpose {
    fn policy(self) -> Result<Policy> {
        // Mirror Laravel's LimitBody, LimitUploads and Timeout defaults unless
        // the operator configured the corresponding inbound or outbound budget.
        let (prefix, inbound, default_mib) = match self {
            Self::Metadata => ("ACHRIX_CIMD", "ACHRIX_REQUEST_BODY_BYTES", 2),
            Self::File => ("ACHRIX_FILE", "ACHRIX_UPLOAD_BODY_BYTES", 16),
        };
        let origins = Destinations::parse(
            setting(&format!("{prefix}_HTTPS"))?
                .as_deref()
                .unwrap_or("off"),
        )?;
        let bytes = setting(&format!("{prefix}_MAX_BYTES"))?.or(setting(inbound)?);
        Ok(Policy {
            origins,
            max_bytes: positive(bytes, default_mib * 1024 * 1024)?,
            timeout: Duration::from_secs(positive(
                setting(&format!("{prefix}_TIMEOUT_SECONDS"))?,
                30,
            )?),
        })
    }

    pub(crate) fn mode(self) -> Mode {
        match self.policy().map(|p| p.origins) {
            Ok(Destinations::Disabled) => Mode::Disabled,
            Ok(Destinations::Trusted(_)) => Mode::Trusted,
            Ok(Destinations::Public) => Mode::Public,
            Err(_) => Mode::Invalid,
        }
    }

    pub(crate) fn enabled(self) -> bool {
        matches!(self.mode(), Mode::Trusted | Mode::Public)
    }
}

fn https(input: &str) -> Result<Url> {
    let bad = || invalid("outbound_invalid_url");
    let (scheme, tail) = input.split_once("://").ok_or_else(bad)?;
    let authority = tail.split(['/', '?', '#']).next().unwrap_or_default();
    // URL parsers may silently repair malformed authorities or strip userinfo.
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || input.contains('\\')
        || input.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(bad());
    }
    let url = Url::parse(input).map_err(|_| bad())?;
    if url.scheme() != "https"
        || !url.has_host()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return Err(bad());
    }
    Ok(url)
}

fn denied() -> Error {
    invalid("outbound_destination_denied")
}

impl Destinations {
    fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "" | "off" => Ok(Self::Disabled),
            "public" => Ok(Self::Public),
            list => list
                .split(',')
                .map(|item| {
                    let item = item.trim();
                    let url = https(item).map_err(|_| configuration_error())?;
                    let (_, tail) = item.split_once("://").ok_or_else(configuration_error)?;
                    if tail
                        .strip_suffix('/')
                        .unwrap_or(tail)
                        .contains(['/', '?', '#', '*'])
                    {
                        return Err(configuration_error());
                    }
                    Ok(url.origin())
                })
                .collect::<Result<Vec<_>>>()
                .map(Self::Trusted),
        }
    }

    fn admit(&self, input: &str) -> Result<Url> {
        if matches!(self, Self::Disabled) {
            return Err(invalid("outbound_disabled"));
        }
        let url = https(input)?;
        if let Self::Trusted(origins) = self {
            if !origins.contains(&url.origin()) {
                return Err(denied());
            }
        } else if let Some(ip) = literal(&url)
            && !public(ip)
        {
            return Err(denied());
        }
        Ok(url)
    }
}

/// Protected installer probe. Reuse the exact runtime parser, without
/// contacting a destination or copying rejected input into diagnostics.
pub fn check_connections(input: &str) -> Result<String> {
    #[derive(serde::Deserialize, serde::Serialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        cimd_https: String,
        file_https: String,
    }
    fn canonical(value: &str) -> Result<String> {
        Ok(match Destinations::parse(value)? {
            Destinations::Disabled => "off".into(),
            Destinations::Public => "public".into(),
            Destinations::Trusted(items) => items
                .iter()
                .map(Origin::ascii_serialization)
                .collect::<Vec<_>>()
                .join(","),
        })
    }
    let request: Settings = serde_json::from_str(input).map_err(|_| configuration_error())?;
    Ok(serde_json::to_string(&Settings {
        cimd_https: canonical(&request.cimd_https)?,
        file_https: canonical(&request.file_https)?,
    })?)
}

fn literal(url: &Url) -> Option<IpAddr> {
    match url.host()? {
        Host::Ipv4(ip) => Some(ip.into()),
        Host::Ipv6(ip) => Some(ip.into()),
        Host::Domain(_) => None,
    }
}

// Exclude IANA special-purpose space, transition mechanisms (including
// mapped IPv4, NAT64, Teredo and 6to4) and Azure's virtual host endpoint.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    ip.octets(),
                    [0 | 224.., ..]
                        | [100, 64..=127, ..]
                        | [168, 63, 129, 16]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(ip) => {
            matches!(ip.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

fn public_answers(addrs: Vec<SocketAddr>) -> Result<Vec<SocketAddr>> {
    if addrs.is_empty() {
        return Err(invalid("outbound_dns_failed"));
    }
    if !addrs.iter().all(|addr| public(addr.ip())) {
        return Err(denied());
    }
    Ok(addrs)
}

async fn addresses(url: &Url) -> Result<Vec<SocketAddr>> {
    let port = url.port_or_known_default().ok_or_else(denied)?;
    if let Some(ip) = literal(url) {
        // Only a trusted, exact IP origin can bypass the public IP check.
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let host = url.domain().ok_or_else(denied)?;
    let answers = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| invalid("outbound_dns_failed"))?;
    public_answers(answers.collect())
}

// No fallback to system DNS if a connector requests an unexpected name.
struct Pinned {
    name: String,
    peers: Vec<SocketAddr>,
}

impl dns::Resolve for Pinned {
    fn resolve(&self, name: dns::Name) -> dns::Resolving {
        let peers = self
            .name
            .eq_ignore_ascii_case(name.as_str())
            .then(|| self.peers.clone());
        Box::pin(async move {
            let peers = peers.ok_or("unexpected outbound host")?;
            Ok(Box::new(peers.into_iter()) as dns::Addrs)
        })
    }
}

pub(crate) async fn fetch(purpose: Purpose, input: &str) -> Result<NamedTempFile> {
    let policy = purpose.policy()?;
    let url = policy.origins.admit(input)?;
    tokio::time::timeout(policy.timeout, download(purpose, url, policy.max_bytes))
        .await
        .map_err(|_| invalid("outbound_timeout"))?
}

async fn download(purpose: Purpose, url: Url, max_bytes: u64) -> Result<NamedTempFile> {
    let peers = addresses(&url).await?;
    // Laravel installs its rustls provider during application creation.
    // Keep the original authority for TLS and HTTP. No ambient credentials,
    // cross-request pools, alternative routes or automatic retries.
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .dns_resolver(Pinned {
            name: url.host_str().ok_or_else(denied)?.to_owned(),
            peers: peers.clone(),
        })
        .build()
        .map_err(|_| configuration_error())?;
    let response = client
        .get(url)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| invalid("outbound_fetch_failed"))?;
    if !response
        .remote_addr()
        .is_some_and(|peer| peers.contains(&peer))
    {
        return Err(denied());
    }
    receive(purpose, response, max_bytes).await
}

fn json_type(value: &str) -> bool {
    let media = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    media.strip_prefix("application/").is_some_and(|subtype| {
        subtype == "json"
            || subtype
                .strip_suffix("+json")
                .is_some_and(|prefix| !prefix.is_empty() && !prefix.contains(['/', ' ', ',']))
    })
}

async fn receive(
    purpose: Purpose,
    mut response: reqwest::Response,
    mut remaining: u64,
) -> Result<NamedTempFile> {
    if response.status().is_redirection() {
        return Err(invalid("outbound_redirect_denied"));
    }
    if response.status() != StatusCode::OK {
        return Err(invalid("outbound_fetch_failed"));
    }
    let headers = response.headers();
    let mut types = headers.get_all(header::CONTENT_TYPE).iter();
    if headers.contains_key(header::CONTENT_RANGE)
        || headers
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
        || (matches!(purpose, Purpose::Metadata)
            && (!types
                .next()
                .and_then(|v| v.to_str().ok())
                .is_some_and(json_type)
                || types.next().is_some()))
    {
        return Err(invalid("outbound_invalid_response"));
    }
    if response.content_length().is_some_and(|len| len > remaining) {
        return Err(invalid("outbound_too_large"));
    }
    let io_error = |_| laravel::abort_with(500, "outbound_storage_error");
    let file = NamedTempFile::new().map_err(io_error)?;
    let mut stream = tokio::fs::File::from_std(file.reopen().map_err(io_error)?);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| invalid("outbound_fetch_failed"))?
    {
        remaining = remaining
            .checked_sub(chunk.len() as u64)
            .ok_or_else(|| invalid("outbound_too_large"))?;
        stream.write_all(&chunk).await.map_err(io_error)?;
    }
    stream.flush().await.map_err(io_error)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dns::Resolve;
    use laravel::axum::http::Response;

    #[test]
    fn installer_checks_both_policies_without_echoing_invalid_input() {
        let input = r#"{"cimd_https":" https://Example.ORG:443/, https://[::1]:8443 ","file_https":"public"}"#;
        let normalized = check_connections(input).unwrap();
        assert_eq!(
            normalized,
            r#"{"cimd_https":"https://example.org,https://[::1]:8443","file_https":"public"}"#
        );
        assert_eq!(check_connections(&normalized).unwrap(), normalized);
        for bad in [
            r#"{"cimd_https":"off","file_https":"https://example.org/secret"}"#,
            r#"{"cimd_https":"https://secret@host","file_https":"off"}"#,
            r#"{"secret":true}"#,
        ] {
            assert!(
                !check_connections(bad)
                    .unwrap_err()
                    .to_string()
                    .contains("secret")
            );
        }
    }

    #[test]
    fn policies_reject_malformed_settings_and_scope_by_exact_origin() {
        assert_eq!(
            Destinations::parse("off")
                .unwrap()
                .admit("https://host")
                .unwrap_err()
                .to_string(),
            "outbound_disabled"
        );
        for config in [
            "http://example.org",
            "https://a/..",
            "https://*.example.org",
            "https://a,public",
            "https://a?x",
            "https://a,",
            "https://secret@a",
        ] {
            assert!(Destinations::parse(config).is_err());
        }
        for input in ["0", "-3", "999999999999999999999999", "oops"] {
            assert!(positive(Some(input.into()), 8).is_err());
        }
        let allowed =
            Destinations::parse("https://example.org:443, https://127.0.0.2:8443/").unwrap();
        assert!(allowed.admit("https://EXAMPLE.org/client?id=2").is_ok());
        assert!(allowed.admit("https://127.0.0.2:8443/path").is_ok());
        for input in [
            "https://example.org:8443/",
            "https://example.org.evil/",
            "https://127.0.0.1:8443/",
            "https://127.0.0.2/",
        ] {
            assert_eq!(
                allowed.admit(input).unwrap_err().to_string(),
                "outbound_destination_denied"
            );
        }
    }

    #[test]
    fn invalid_inputs_do_not_echo_secrets() {
        let policy = Destinations::parse("public").unwrap();
        for input in [
            "http://example.org",
            "https://example.org:0",
            "https://@example.org",
            "https://a:b@example.org",
            "https://example.org/#foo",
            "https:///host",
            "https://example.org\\@",
            "https://example.\norg/",
        ] {
            let error = policy.admit(&format!("{input}?sig=secret")).unwrap_err();
            assert_eq!(error.status().as_u16(), 422);
            assert_eq!(error.to_string(), "outbound_invalid_url");
        }
    }

    #[test]
    fn public_policy_rejects_special_addresses_and_mixed_dns() {
        for address in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.1",
            "2130706433",
            "0x7f000001",
            "168.63.129.16",
            "169.254.169.254",
            "172.17.0.1",
            "192.168.0.1",
            "192.0.2.8",
            "198.18.0.1",
            "224.1.1.1",
            "255.255.255.255",
            "[::]",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "[64:ff9b::7f00:1]",
            "[2002:7f00:1::]",
            "[2001:db8::1]",
            "[3fff::1]",
            "[fc00::1]",
            "[fe80::1]",
            "[ff02::1]",
        ] {
            assert!(
                Destinations::Public
                    .admit(&format!("https://{address}/"))
                    .is_err(),
                "{address}"
            );
        }
        let v4 = "1.1.1.1:443".parse().unwrap();
        let v6 = "[2606:4700:4700::1111]:443".parse().unwrap();
        let local = "[::1]:443".parse().unwrap();
        assert!(public_answers(vec![v4, v6]).is_ok());
        assert!(public_answers(vec![]).is_err());
        assert!(public_answers(vec![v4, local, v6]).is_err());
    }

    #[test]
    fn pinned_resolver_cannot_fall_back_to_system_dns() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let peer = "1.1.1.1:443".parse().unwrap();
                let pinned = Pinned {
                    name: "example.org".into(),
                    peers: vec![peer],
                };
                assert_eq!(
                    pinned
                        .resolve("example.org".parse().unwrap())
                        .await
                        .unwrap()
                        .collect::<Vec<_>>(),
                    [peer]
                );
                assert!(
                    pinned
                        .resolve("different.org".parse().unwrap())
                        .await
                        .is_err()
                );
            });
    }

    #[test]
    fn require_complete_unencoded_success_and_bounded_json() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let response = |status, media: &'static str| {
                    Response::builder()
                        .status(status)
                        .header(header::CONTENT_TYPE, media)
                        .body("{}")
                        .unwrap()
                        .into()
                };
                for (status, media, reason) in [
                    (307, "application/json", "outbound_redirect_denied"),
                    (206, "application/json", "outbound_fetch_failed"),
                    (403, "text/plain", "outbound_fetch_failed"),
                    (200, "text/html", "outbound_invalid_response"),
                ] {
                    let error = receive(Purpose::Metadata, response(status, media), 2)
                        .await
                        .unwrap_err();
                    assert_eq!(error.to_string(), reason);
                }
                let encoded = Response::builder()
                    .header(header::CONTENT_ENCODING, "gzip")
                    .body("file")
                    .unwrap();
                assert!(receive(Purpose::File, encoded.into(), 4).await.is_err());
                let error = receive(Purpose::File, response(200, "text/plain"), 1)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "outbound_too_large");
                let file = receive(
                    Purpose::Metadata,
                    response(200, "Application/client+JSON; charset=UTF-8"),
                    2,
                )
                .await
                .unwrap();
                assert_eq!(std::fs::read(file.path()).unwrap(), b"{}");
            });
    }
}
