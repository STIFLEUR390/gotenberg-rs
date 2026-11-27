//! `downloadFrom`: fetch the URLs the client names, as if they had uploaded the files.
//!
//! Security: only `http`/`https`, every hop is resolved and checked before connecting, and
//! the connection is pinned to the checked address so a second DNS answer cannot swap in a
//! private IP (anti-rebinding). Private, loopback and link-local targets are refused by
//! default (`--deny-private-ips=false` restores Gotenberg's behaviour).

use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
};

use reqwest::{
    Client, Url,
    header::{HeaderMap, HeaderName, HeaderValue, LOCATION},
};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::{api::request::Job, config::Config, error::Error};

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Raw {
    Single(String),
    List(Vec<Item>),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Item {
    Url(String),
    Detailed {
        url: String,
        #[serde(default, rename = "extraHttpHeaders")]
        extra_http_headers: BTreeMap<String, String>,
    },
}

impl Item {
    fn into_parts(self) -> (String, BTreeMap<String, String>) {
        match self {
            Item::Url(url) => (url, BTreeMap::new()),
            Item::Detailed {
                url,
                extra_http_headers,
            } => (url, extra_http_headers),
        }
    }
}

/// A URL and the headers the client wants sent with it.
type Entry = (String, BTreeMap<String, String>);

fn parse(raw: &str) -> Result<Vec<Entry>, Error> {
    let value: Raw = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'downloadFrom' is invalid ({e})"
        ))
    })?;
    let items = match value {
        Raw::Single(url) => vec![Item::Url(url)],
        Raw::List(items) => items,
    };
    Ok(items.into_iter().map(Item::into_parts).collect())
}

/// Downloads every `downloadFrom` entry into the job's temp directory.
pub async fn extend(mut job: Job, config: &Config) -> Result<Job, Error> {
    let Some(raw) = job.field("downloadFrom").map(str::to_owned) else {
        return Ok(job);
    };
    for (index, (raw_url, headers)) in parse(&raw)?.into_iter().enumerate() {
        let url = Url::parse(&raw_url).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: downloadFrom[{index}].url '{raw_url}' is invalid ({e})"
            ))
        })?;
        let filename = url_filename(&url, index);
        let (path, size) = fetch(&url, &headers, &job, index, &filename, config).await?;
        job.push_download(&filename, path, size);
    }
    Ok(job)
}

fn url_filename(url: &Url, index: usize) -> String {
    let last = url
        .path_segments()
        .and_then(|mut segments| segments.rfind(|s| !s.is_empty()))
        .unwrap_or_default();
    let decoded = percent_decode(last);
    if decoded.is_empty() {
        format!("download-{index}")
    } else {
        std::path::Path::new(&decoded)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(decoded)
    }
}

async fn fetch(
    url: &Url,
    headers: &BTreeMap<String, String>,
    job: &Job,
    index: usize,
    filename: &str,
    config: &Config,
) -> Result<(std::path::PathBuf, u64), Error> {
    let mut current = url.clone();
    let mut hops = 0;
    loop {
        let (host, addr) = resolve_pinned(&current, config).await?;
        let client = client_for(&host, addr, config)?;
        let mut request = client.get(current.clone());
        if !headers.is_empty() {
            request = request.headers(header_map(headers)?);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| Error::BadRequest(format!("Failed to download '{url}': {e}")))?;

        if response.status().is_redirection() && hops < config.download_from_max_redirects {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    Error::BadRequest(format!(
                        "Failed to download '{url}': redirect without Location"
                    ))
                })?;
            current = current.join(location).map_err(|e| {
                Error::BadRequest(format!(
                    "Failed to download '{url}': invalid redirect ({e})"
                ))
            })?;
            hops += 1;
            continue;
        }

        if !response.status().is_success() {
            return Err(Error::BadRequest(format!(
                "Failed to download '{url}': HTTP {}",
                response.status().as_u16()
            )));
        }

        let path = job
            .temp
            .path()
            .join(format!("download-{index:04}-{filename}"));
        let mut file = tokio::fs::File::create(&path)
            .await
            .map_err(|e| Error::Internal(format!("cannot spool download: {e}")))?;
        let mut size = 0u64;
        loop {
            let chunk = response
                .chunk()
                .await
                .map_err(|e| Error::BadRequest(format!("Failed to download '{url}': {e}")))?;
            let Some(chunk) = chunk else { break };
            size += chunk.len() as u64;
            if size > config.api_max_file_size {
                return Err(Error::TooLarge(format!(
                    "Failed to download '{url}': file is larger than the limit of {} bytes",
                    config.api_max_file_size
                )));
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| Error::Internal(format!("cannot spool download: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| Error::Internal(format!("cannot spool download: {e}")))?;
        return Ok((path, size));
    }
}

fn header_map(headers: &BTreeMap<String, String>) -> Result<HeaderMap, Error> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let name: HeaderName = name.parse().map_err(|_| {
            Error::BadRequest(format!(
                "Invalid form data: invalid downloadFrom header name '{name}'"
            ))
        })?;
        let value: HeaderValue = value.parse().map_err(|_| {
            Error::BadRequest(format!(
                "Invalid form data: invalid downloadFrom header value for '{name}'"
            ))
        })?;
        map.insert(name, value);
    }
    Ok(map)
}

fn client_for(host: &str, addr: SocketAddr, config: &Config) -> Result<Client, Error> {
    reqwest::Client::builder()
        .timeout(config.api_timeout)
        // Redirects are followed by hand, in `fetch`, so every hop goes through
        // `resolve_pinned` and cannot dodge the private-address filter.
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, addr)
        .build()
        .map_err(|e| Error::Internal(format!("cannot build the download client: {e}")))
}

/// Resolves the URL and refuses a non-public address before any connection happens.
async fn resolve_pinned(url: &Url, config: &Config) -> Result<(String, SocketAddr), Error> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::BadRequest(format!(
            "Invalid form data: downloadFrom URL '{url}' must use http or https"
        )));
    }
    let host = url
        .host_str()
        .ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: downloadFrom URL '{url}' has no host"
            ))
        })?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    let mut addresses = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| {
            Error::BadRequest(format!(
                "Failed to download '{url}': host does not resolve ({e})"
            ))
        })?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(Error::BadRequest(format!(
            "Failed to download '{url}': host does not resolve"
        )));
    }
    if config
        .deny_list
        .iter()
        .any(|pattern| crate::config::host_matches(pattern, &host))
    {
        return Err(Error::Forbidden(
            "the URL is blocked by the outbound filtering policy".into(),
        ));
    }
    if !config.allow_list.is_empty()
        && !config
            .allow_list
            .iter()
            .any(|pattern| crate::config::host_matches(pattern, &host))
    {
        return Err(Error::Forbidden(
            "the URL is blocked by the outbound filtering policy".into(),
        ));
    }
    if config.deny_private_ips && addresses.iter().any(|addr| !is_public(addr.ip())) {
        return Err(Error::Forbidden(
            "the URL is blocked by the outbound filtering policy".into(),
        ));
    }
    Ok((host, addresses.remove(0)))
}

/// Loopback, private, link-local, unspecified, multicast, documentation and ULA ranges.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // 100.64.0.0/10, carrier grade NAT.
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1])))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let segments = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // fe80::/10, link-local.
                || (segments[0] & 0xffc0) == 0xfe80
                // fc00::/7, unique local.
                || (segments[0] & 0xfe00) == 0xfc00)
        }
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::routes::find;

    #[test]
    fn single_url_and_list_are_both_accepted() {
        let one = parse(r#""https://example.com/a.pdf""#).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].0, "https://example.com/a.pdf");
        let list = parse(
            r#"[{"url":"https://example.com/a","extraHttpHeaders":{"X-Token":"1"}}, "https://example.com/b"]"#,
        )
        .unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].1.get("X-Token").map(String::as_str), Some("1"));
    }

    #[test]
    fn private_ranges_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "0.0.0.0",
            "100.64.0.1",
            "::1",
            "fe80::1",
            "fc00::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip} should be blocked");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip} should be allowed");
        }
    }

    #[test]
    fn filenames_come_from_the_url() {
        let url = Url::parse("https://example.com/dir/report%20final.pdf").unwrap();
        assert_eq!(url_filename(&url, 0), "report final.pdf");
        let url = Url::parse("https://example.com/").unwrap();
        assert_eq!(url_filename(&url, 3), "download-3");
    }

    #[test]
    fn the_route_table_still_lists_download_from() {
        assert!(find("/forms/pdf/merge").unwrap().accepts("downloadFrom"));
    }
}
