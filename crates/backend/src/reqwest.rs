use std::collections::BTreeMap;
use std::str::FromStr;

#[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
use std::io::Read;

use jiff::SignedDuration;
use log::warn;
use reqwest::{
    Client, ClientBuilder,
    header::{HeaderMap, HeaderValue},
};

use rustic_core::{ErrorKind, RusticError, RusticResult};

pub(super) mod constants {
    use std::time::Duration;

    /// Default timeout for the client
    /// This is set to 10 minutes
    pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_mins(10);
}

#[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
fn read_file_contents(log_name: &str, path: &str) -> RusticResult<Vec<u8>> {
    let mut buf = Vec::new();
    let _ = std::fs::File::open(path)
        .map_err(|err| {
            RusticError::with_source(
                ErrorKind::InvalidInput,
                "Cannot open {log_name} `{path}`",
                err,
            )
            .attach_context("path", path)
            .attach_context("log_name", log_name)
        })?
        .read_to_end(&mut buf)
        .map_err(|err| {
            RusticError::with_source(
                ErrorKind::InvalidInput,
                "Cannot read {log_name} `{path}`",
                err,
            )
            .attach_context("path", path)
            .attach_context("log_name", log_name)
        })?;
    Ok(buf)
}

#[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
fn get_cacert(value: &str) -> RusticResult<reqwest::Certificate> {
    let buf = read_file_contents("cacert", value)?;
    reqwest::Certificate::from_pem(&buf).map_err(|err| {
        RusticError::with_source(
            ErrorKind::InvalidInput,
            "Cannot parse cacert `{value}`",
            err,
        )
        .attach_context("value", value)
    })
}

#[cfg(feature = "tls-rustls")]
fn get_tls_client_cert(value: &str) -> RusticResult<reqwest::Identity> {
    let buf = read_file_contents("tls-client-cert", value)?;
    reqwest::Identity::from_pem(&buf).map_err(|err| {
        RusticError::with_source(
            ErrorKind::InvalidInput,
            "Cannot parse tls-client-cert `{value}`",
            err,
        )
        .attach_context("value", value)
    })
}

/// Report a TLS option while no TLS backend is compiled in.
#[cfg(not(any(feature = "tls-rustls", feature = "tls-native")))]
fn tls_backend_missing(option: &str) -> Box<RusticError> {
    RusticError::new(
        ErrorKind::InvalidInput,
        format!(
            "Option `{option}` requires a TLS backend; enable the \
             `tls-rustls` or `tls-native` feature of `rustic_backend`"
        ),
    )
    .attach_context("option", option)
}

/// Report `http-tls-client-cert` when only `native-tls` is available: PEM
/// client identities are a rustls-only API.
#[cfg(all(not(feature = "tls-rustls"), feature = "tls-native"))]
fn tls_client_cert_needs_rustls(option: &str) -> Box<RusticError> {
    RusticError::new(
        ErrorKind::InvalidInput,
        format!(
            "Option `{option}` needs PEM client identities, which are only \
             supported by the rustls backend; enable the `tls-rustls` feature"
        ),
    )
    .attach_context("option", option)
}

/// Builds the HTTP client a backend uses from its `options`.
pub fn reqwest_client(options: &BTreeMap<String, String>) -> RusticResult<Client> {
    build_client(reqwest_client_builder(options)?)
}

/// Builds `builder`'s client.
pub(crate) fn build_client(builder: ClientBuilder) -> RusticResult<Client> {
    builder.build().map_err(|err| {
        RusticError::with_source(ErrorKind::Backend, "Failed to build HTTP client", err)
    })
}

/// Configures the HTTP client a backend uses from its `options`.
pub(crate) fn reqwest_client_builder(
    options: &BTreeMap<String, String>,
) -> RusticResult<ClientBuilder> {
    let mut headers = HeaderMap::new();
    _ = headers.insert("User-Agent", HeaderValue::from_static("rustic"));

    // set default timeout to 10 minutes (we can have *large* packfiles)
    let mut timeout = constants::DEFAULT_TIMEOUT;

    let mut client_builder = ClientBuilder::new().default_headers(headers);

    for (option, value) in options {
        if option == "timeout" {
            timeout = SignedDuration::from_str(value).map_err(|err| {
                    RusticError::with_source(
                        ErrorKind::InvalidInput,
                        "Could not parse value `{value}` as duration. Invalid value for option `{option}`.",
                        err,
                    )
                    .attach_context("value", value)
                    .attach_context("option", "timeout")
                })?.try_into()
                // ignore conversation errors, but print out warning
                .inspect_err(|err| warn!("cannot use timeout: {err}"))
                .unwrap_or_default();
        } else if option == "http-read-timeout" {
            // unlike `timeout`, this bounds the wait between two reads: a slow transfer
            // that keeps moving is never cut off, a stalled one is
            let read_timeout: Result<std::time::Duration, _> = SignedDuration::from_str(value).map_err(|err| {
                    RusticError::with_source(
                        ErrorKind::InvalidInput,
                        "Could not parse value `{value}` as duration. Invalid value for option `{option}`.",
                        err,
                    )
                    .attach_context("value", value)
                    .attach_context("option", "read-timeout")
                })?.try_into();
            match read_timeout {
                // ignore conversion errors, but print out warning
                Err(err) => warn!("cannot use read-timeout: {err}"),
                Ok(read_timeout) => client_builder = client_builder.read_timeout(read_timeout),
            }
        } else if option == "http-connect-timeout" {
            // `timeout` must allow for large packfiles, so a host that never answers the
            // connect would otherwise wait for the system's connect timeout
            let connect_timeout: Result<std::time::Duration, _> = SignedDuration::from_str(value).map_err(|err| {
                    RusticError::with_source(
                        ErrorKind::InvalidInput,
                        "Could not parse value `{value}` as duration. Invalid value for option `{option}`.",
                        err,
                    )
                    .attach_context("value", value)
                    .attach_context("option", "connect-timeout")
                })?.try_into();
            match connect_timeout {
                // ignore conversion errors, but print out warning
                Err(err) => warn!("cannot use connect-timeout: {err}"),
                Ok(connect_timeout) => {
                    client_builder = client_builder.connect_timeout(connect_timeout);
                }
            }
        } else if option == "http-cacert" {
            #[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
            {
                client_builder = client_builder.add_root_certificate(get_cacert(value)?);
            }
            #[cfg(not(any(feature = "tls-rustls", feature = "tls-native")))]
            {
                return Err(tls_backend_missing(option));
            }
        } else if option == "http-tls-client-cert" {
            #[cfg(feature = "tls-rustls")]
            {
                client_builder = client_builder.identity(get_tls_client_cert(value)?);
            }
            #[cfg(all(not(feature = "tls-rustls"), feature = "tls-native"))]
            {
                return Err(tls_client_cert_needs_rustls(option));
            }
            #[cfg(not(any(feature = "tls-rustls", feature = "tls-native")))]
            {
                return Err(tls_backend_missing(option));
            }
        } else if option == "http-insecure-tls" {
            // explicit type: `danger_accept_invalid_certs` (which would pin
            // it to `bool`) is compiled out without a TLS backend
            match value.parse::<bool>() {
                Err(err) => warn!("cannot use value for `http-insecure-tls`: {err}"),
                Ok(insecure_tls) => {
                    #[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
                    {
                        client_builder = client_builder.danger_accept_invalid_certs(insecure_tls);
                    }
                    #[cfg(not(any(feature = "tls-rustls", feature = "tls-native")))]
                    {
                        let _ = insecure_tls;
                        return Err(tls_backend_missing(option));
                    }
                }
            }
        } else if option == "http-referer" {
            match value.parse() {
                Err(err) => warn!("cannot use value for `http-referer`: {err}"),
                Ok(referer) => {
                    client_builder = client_builder.referer(referer);
                }
            }
        }
    }

    Ok(client_builder.timeout(timeout))
}
