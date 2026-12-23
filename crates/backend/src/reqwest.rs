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

/// All certificates of a PEM file (restic `--cacert` reads a bundle too). An empty file is
/// refused: it would leave no trusted root at all.
#[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
fn get_cacert(value: &str) -> RusticResult<Vec<reqwest::Certificate>> {
    let buf = read_file_contents("cacert", value)?;
    let certs = reqwest::Certificate::from_pem_bundle(&buf).map_err(|err| {
        RusticError::with_source(
            ErrorKind::InvalidInput,
            "Cannot parse cacert `{value}`",
            err,
        )
        .attach_context("value", value)
    })?;
    if certs.is_empty() {
        return Err(RusticError::new(
            ErrorKind::InvalidInput,
            "No certificate in cacert `{value}`",
        )
        .attach_context("value", value));
    }
    Ok(certs)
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

fn validate_ca_options(options: &BTreeMap<String, String>) -> RusticResult<()> {
    if options.contains_key("http-cacert-only")
        && (options.contains_key("http-cacert")
            || options
                .get("http-insecure-tls")
                .is_some_and(|value| value == "true"))
    {
        return Err(RusticError::new(
            ErrorKind::InvalidInput,
            "http-cacert-only cannot be combined with http-cacert or http-insecure-tls=true.",
        ));
    }
    Ok(())
}

#[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
fn apply_ca_bundle(
    builder: ClientBuilder,
    option: &str,
    value: &str,
) -> RusticResult<ClientBuilder> {
    let certs = get_cacert(value)?;
    Ok(if option == "http-cacert-only" {
        builder.tls_certs_only(certs)
    } else {
        builder.tls_certs_merge(certs)
    })
}

pub fn reqwest_client(options: &BTreeMap<String, String>) -> RusticResult<Client> {
    validate_ca_options(options)?;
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
        } else if matches!(option.as_str(), "http-cacert" | "http-cacert-only") {
            #[cfg(any(feature = "tls-rustls", feature = "tls-native"))]
            {
                client_builder = apply_ca_bundle(client_builder, option, value)?;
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

    let client = client_builder.timeout(timeout).build().map_err(|err| {
        RusticError::with_source(ErrorKind::Backend, "Failed to build HTTP client", err)
    })?;

    Ok(client)
}

#[cfg(all(test, feature = "rest", feature = "tls-rustls"))]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, Issuer, KeyPair};
    use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer};
    use std::{io::Write, net::TcpListener, sync::Arc, time::Duration};

    #[cfg(target_os = "linux")]
    const CHILD: &str = "RUSTIC_TEST_TLS_ROOTS_CHILD";

    fn ca(name: &str) -> (CertificateParams, KeyPair, Certificate) {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        let key = KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        (params, key, cert)
    }

    fn server(
        params: CertificateParams,
        issuer_key: &KeyPair,
        requests: usize,
    ) -> (String, std::thread::JoinHandle<Vec<std::io::Result<()>>>) {
        let issuer = Issuer::new(params, issuer_key);
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["127.0.0.1".into()])
            .unwrap()
            .signed_by(&key, &issuer)
            .unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let config = Arc::new(config);
        let thread = std::thread::spawn(move || {
            (0..requests)
                .map(|_| {
                    let deadline = std::time::Instant::now() + Duration::from_secs(8);
                    let tcp = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(err)
                                if err.kind() == std::io::ErrorKind::WouldBlock
                                    && std::time::Instant::now() < deadline =>
                            {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            Err(err) => return Err(err),
                        }
                    };
                    tcp.set_nonblocking(false)?;
                    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
                    tcp.set_write_timeout(Some(Duration::from_secs(5)))?;
                    let mut tls =
                        StreamOwned::new(ServerConnection::new(Arc::clone(&config)).unwrap(), tcp);
                    let mut reader = std::io::BufReader::new(&mut tls);
                    loop {
                        let mut line = Vec::new();
                        if std::io::BufRead::read_until(&mut reader, b'\n', &mut line)? == 0
                            || line == b"\r\n"
                        {
                            break;
                        }
                    }
                    tls.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                    )?;
                    tls.conn.send_close_notify();
                    tls.flush()
                })
                .collect()
        });
        (url, thread)
    }

    #[test]
    fn exclusive_cacert_rejects_conflicting_options() {
        for (option, value) in [("http-cacert", "other.pem"), ("http-insecure-tls", "true")] {
            let err = reqwest_client(&BTreeMap::from([
                ("http-cacert-only".into(), "ca.pem".into()),
                (option.into(), value.into()),
            ]))
            .unwrap_err();
            assert!(err.to_string().contains("cannot be combined"), "{err}");
        }
    }
    #[test]
    fn cacert_bundle_handshake_uses_second_root() {
        let (_, _, first) = ca("unused CA");
        let (second_params, second_key, second) = ca("configured CA");
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("bundle.pem");
        std::fs::write(&bundle, first.pem() + &second.pem()).unwrap();
        let empty = temp.path().join("empty.pem");
        std::fs::write(&empty, "").unwrap();
        assert!(get_cacert(empty.to_str().unwrap()).is_err());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let client = reqwest_client(&BTreeMap::from([
                ("timeout".into(), "5s".into()),
                ("http-cacert-only".into(), bundle.to_str().unwrap().into()),
            ]))
            .unwrap();
            let (url, listener) = server(second_params, &second_key, 1);
            let response = client.get(url).send().await;
            let server = listener.join().unwrap();
            let response =
                response.unwrap_or_else(|err| panic!("TLS client: {err:?}; server: {server:?}"));
            assert_eq!(response.bytes().await.unwrap().as_ref(), b"OK");
            assert!(server[0].is_ok(), "{server:?}");
        });
    }

    // On Linux the platform verifier supports SSL_CERT_FILE. Use a child process so the
    // test changes neither the host trust store nor the environment of other tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn cacert_only_excludes_platform_root() {
        if std::env::var_os(CHILD).is_some() {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let additive = reqwest_client(&BTreeMap::from([
                    ("timeout".into(), "5s".into()),
                    (
                        "http-cacert".into(),
                        std::env::var("RUSTIC_TEST_EXTRA_CA").unwrap(),
                    ),
                ]))
                .unwrap();
                let exclusive = reqwest_client(&BTreeMap::from([
                    ("timeout".into(), "5s".into()),
                    (
                        "http-cacert-only".into(),
                        std::env::var("RUSTIC_TEST_EXTRA_CA").unwrap(),
                    ),
                ]))
                .unwrap();
                let endpoint = std::env::var("RUSTIC_TEST_TLS_URL").unwrap();
                let response = additive.get(&endpoint).send().await.unwrap();
                assert_eq!(response.bytes().await.unwrap().as_ref(), b"OK");
                assert!(
                    exclusive
                        .get(&endpoint)
                        .send()
                        .await
                        .unwrap_err()
                        .is_connect()
                );
            });
            return;
        }
        let (platform, key, cert) = ca("platform CA");
        let (_, _, extra) = ca("exclusive CA");
        let temp = tempfile::tempdir().unwrap();
        let roots = temp.path().join("platform.pem");
        let ca_file = temp.path().join("extra.pem");
        std::fs::write(&roots, cert.pem()).unwrap();
        std::fs::write(&ca_file, extra.pem()).unwrap();

        // Both client requests must reach the same endpoint. The server reports whether
        // each TLS handshake succeeded, so a connection refusal cannot satisfy the test.
        let (endpoint, listener) = server(platform, &key, 2);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "reqwest::tests::cacert_only_excludes_platform_root",
            ])
            .env(CHILD, "1")
            .env("SSL_CERT_FILE", &roots)
            .env_remove("SSL_CERT_DIR")
            .env("RUSTIC_TEST_EXTRA_CA", &ca_file)
            .env("RUSTIC_TEST_TLS_URL", endpoint)
            .env("NO_PROXY", "127.0.0.1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let outcomes = listener.join().unwrap();
        assert!(outcomes[0].is_ok(), "{:?}", outcomes[0]);
        assert_eq!(
            outcomes[1].as_ref().unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}
