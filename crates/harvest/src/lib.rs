//! Harvest's API v2: the resource types Horae reads, the paging HTTP client and
//! the OAuth token calls. No database and no Horae state, so every part that
//! speaks Harvest shares one contract, tested without PostgreSQL.

pub mod http;
pub mod oauth;
pub mod v2;

/// A Harvest failure callers act on differently from a plain error. The client
/// raises it inside `anyhow::Error`; callers find it with `downcast`.
///
/// The app maps it to `ApiImportError` in `From<anyhow::Error>`, and its job
/// runner only recognises that type. A new caller that hands a client error to
/// the job runner must convert it first, or a 401 is retried as transient.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// HTTP 401 from the data API, or a refused token refresh: the grant is gone.
    #[error("Harvest no longer accepts this connection")]
    Unauthorized,
    /// HTTP 403 from the data API.
    #[error("Harvest refused access (HTTP 403)")]
    Forbidden,
    /// Harvest timed out or answered with a server error; worth retrying.
    #[error("{0}")]
    Unavailable(String),
}

/// Called with every URL a client is about to request. A test build only
/// ever talks to loopback servers (`http::test_server`); any other host, and
/// Harvest's own above all, is a broken test and panics.
fn outbound(url: &str) {
    #[cfg(any(test, feature = "test-support"))]
    assert!(
        loopback(url),
        "a test tried to reach {url} outside this machine; point it at http::test_server"
    );
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = url;
}

#[cfg(any(test, feature = "test-support"))]
fn loopback(url: &str) -> bool {
    match url::Url::parse(url)
        .ok()
        .and_then(|url| url.host().map(|host| host.to_owned()))
    {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_build_requests_only_loopback_hosts() {
        for url in [
            "https://api.harvestapp.com/v2/users",
            "https://id.getharvest.com/api/v2/oauth2/token",
            "https://example.com/",
            "http://10.0.0.1/",
            "not a url",
        ] {
            let refused = std::panic::catch_unwind(|| super::outbound(url));
            assert!(refused.is_err(), "{url}");
        }
        for url in [
            "http://127.0.0.1:4000/v2/users",
            "http://127.0.0.9:9/",
            "http://[::1]:8080/",
            "http://localhost:1/",
        ] {
            super::outbound(url);
        }
    }
}
