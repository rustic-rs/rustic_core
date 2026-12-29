use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use backon::{BlockingRetryable, ExponentialBuilder};
use bytes::Bytes;
use futures_util::stream;
use log::{trace, warn};
use reqwest::{
    Body, Client, Response, StatusCode, Url,
    header::{CONTENT_LENGTH, HeaderMap, HeaderValue, LOCATION},
    redirect::Policy,
};
use serde::Deserialize;
use tokio::runtime::Runtime;

use rustic_core::{
    BytesList, ErrorKind, FileType, Id, ReadBackend, RusticError, RusticResult, WriteBackend,
};

use crate::reqwest::{build_client, reqwest_client, reqwest_client_builder};

/// joining URL failed on: `{0}`
#[derive(thiserror::Error, Clone, Copy, Debug, displaydoc::Display)]
pub struct JoiningUrlFailedError(url::ParseError);

pub(super) mod constants {
    /// Default number of retries
    pub(super) const DEFAULT_RETRY: usize = 5;
}

/// Whether a server would answer `status` again, so a retry cannot change it: the
/// statuses restic's REST backend calls permanent (`IsPermanentError`).
fn is_permanent(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::RANGE_NOT_SATISFIABLE
            | StatusCode::INSUFFICIENT_STORAGE
    )
}

/// Why a request failed: reqwest's error, which holds a client or server error's status,
/// or a final answer that is neither a success nor an error status.
#[derive(Debug)]
enum RequestError {
    /// The request failed, or was answered with a client or server error.
    Http(reqwest::Error),
    /// The server answered with a status that is no success, such as a redirect the client
    /// did not follow: a `307` or `308` to a request whose streamed body cannot be sent
    /// again, or one without a `Location`. The request did nothing.
    Unsuccessful {
        /// The status the server answered.
        status: StatusCode,
        /// The answer's `Location`, if it has one.
        location: Option<String>,
        /// The url the request was sent to, its password hidden.
        url: String,
    },
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(err) => err.fmt(f),
            Self::Unsuccessful { status, url, .. } => {
                write!(f, "answer {status} for url ({url}) is no success")
            }
        }
    }
}

impl From<reqwest::Error> for RequestError {
    fn from(err: reqwest::Error) -> Self {
        Self::Http(err)
    }
}

/// The response, if its status is a success.
///
/// # Errors
///
/// * A client or server error, as [`Response::error_for_status`] returns it.
/// * Any other status that is no success, such as a redirect that was not followed, as
///   [`RequestError::Unsuccessful`]: reqwest returns a `3xx` as an answer, which would
///   otherwise read as a success.
fn successful(response: Response) -> Result<Response, RequestError> {
    let response = response.error_for_status()?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let mut url = response.url().clone();
    if url.password().is_some() {
        _ = url.set_password(Some("***"));
    }
    Err(RequestError::Unsuccessful {
        status,
        location: response
            .headers()
            .get(LOCATION)
            .map(|location| String::from_utf8_lossy(location.as_bytes()).into_owned()),
        url: url.to_string(),
    })
}

fn construct_backoff_error(err: RequestError) -> Box<RusticError> {
    match err {
        RequestError::Http(err) => RusticError::with_source(
            ErrorKind::Backend,
            "Backoff failed, please check the logs for more information.",
            err,
        ),
        RequestError::Unsuccessful {
            status,
            location,
            url,
        } => RusticError::new(
            ErrorKind::Backend,
            "The server answered `{status}` to the request for `{url}`, which is no success, so the request did nothing. Its location is `{location}`; if the server redirects, use the URL it redirects to.",
        )
        .attach_context("status", status.to_string())
        .attach_context("url", url)
        .attach_context("location", location.unwrap_or_else(|| "none".to_string())),
    }
}

/// A backend implementation that uses REST to access the backend.
#[derive(Clone, Debug)]
pub struct RestBackend {
    /// The url of the backend.
    url: Url,
    /// The client to use for reads.
    client: Client,
    /// The client to use for writes, removals and the creation, which follows no redirect: a
    /// `301`, `302` or `303` is followed with a `GET`, whose answer, such as a sign-in page's,
    /// would read as the write's success though nothing was stored.
    write_client: Client,
    /// The ``BackoffBuilder`` we use
    backoff: ExponentialBuilder,
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
    })
}

impl RestBackend {
    /// Call the given operation retrying non-permanent errors and giving warnings for failed operations
    ///
    /// ## Permanent/non-permanent errors
    ///
    /// - the answers restic's REST backend calls permanent are: `401 Unauthorized`,
    ///   `403 Forbidden`, `404 Not Found`, `416 Range Not Satisfiable` and
    ///   `507 Insufficient Storage`, as the server would answer them again
    /// - a final answer that is neither a success nor an error, such as a redirect that was
    ///   not followed, is considered permanent, as the server would answer it again
    /// - others are not, and are subject to retry: a request that got no answer, a server
    ///   error, and every other client error, such as a proxy's `408 Request Timeout` or
    ///   `429 Too Many Requests`, which a later attempt outlasts. A `Retry-After` is not
    ///   read, as restic does not read it; the backoff decides the wait.
    ///
    /// ## Returns
    ///
    /// The operation result
    /// or the last error (permanent or not) that occurred.
    fn retry_notify<F, T>(&self, op: F) -> Result<T, RequestError>
    where
        F: FnMut() -> Result<T, RequestError>,
    {
        op.retry(self.backoff)
            .when(|err| match err {
                RequestError::Http(err) => err.status().is_none_or(|status| !is_permanent(status)),
                RequestError::Unsuccessful { .. } => false,
            })
            .notify(|err, duration| warn!("Error {err} at {duration:?}, retrying"))
            .call()
    }

    /// Create a new [`RestBackend`] from a given url.
    ///
    /// # Arguments
    ///
    /// * `url` - The url to create the [`RestBackend`] from.
    ///
    /// # Errors
    ///
    /// * If the url could not be parsed.
    /// * If the client could not be built.
    pub fn new(url: impl AsRef<str>, options: BTreeMap<String, String>) -> RusticResult<Self> {
        let url = url.as_ref().to_string();

        let url = if url.ends_with('/') {
            url
        } else {
            // add a trailing '/' if there is none
            let mut url = url;
            url.push('/');
            url
        };

        let url = Url::parse(&url).map_err(|err| {
            RusticError::with_source(ErrorKind::InvalidInput, "URL `{url}` parsing failed", err)
                .attach_context("url", url)
        })?;

        let mut headers = HeaderMap::new();
        _ = headers.insert("User-Agent", HeaderValue::from_static("rustic"));

        let client = reqwest_client(&options)?;
        let write_client =
            build_client(reqwest_client_builder(&options)?.redirect(Policy::none()))?;

        // backon doesn't allow us to specify `None` for `max_delay`
        // see <https://github.com/Xuanwo/backon/pull/160>
        let mut backoff = ExponentialBuilder::default()
            .with_max_delay(Duration::MAX) // no maximum elapsed time; we count number of retries
            .with_max_times(constants::DEFAULT_RETRY);

        for (option, value) in options {
            if option == "retry" {
                let max_retries = match value.as_str() {
                    "false" | "off" => 0,
                    "default" => constants::DEFAULT_RETRY,
                    _ => usize::from_str(&value).map_err(|err| {
                        RusticError::with_source(
                            ErrorKind::InvalidInput,
                            "Cannot parse value `{value}`, invalid value for option `{option}`.",
                            err,
                        )
                        .attach_context("value", value)
                        .attach_context("option", "retry")
                    })?,
                };
                backoff = backoff.with_max_times(max_retries);
            }
        }

        Ok(Self {
            url,
            client,
            write_client,
            backoff,
        })
    }

    /// Returns the url for a given type and id.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Errors
    ///
    /// * If the url could not be joined/created.
    fn url(&self, tpe: FileType, id: &Id) -> Result<Url, JoiningUrlFailedError> {
        let id_path = if tpe == FileType::Config {
            "config".to_string()
        } else {
            let hex_id = id.to_hex();
            let mut path = tpe.dirname().to_string();
            path.push('/');
            path.push_str(&hex_id);
            path
        };

        self.url.join(&id_path).map_err(JoiningUrlFailedError)
    }
}

impl ReadBackend for RestBackend {
    /// Returns the location of the backend.
    fn location(&self) -> String {
        let mut location = "rest:".to_string();
        let mut url = self.url.clone();
        if url.password().is_some() {
            url.set_password(Some("***")).unwrap();
        }
        location.push_str(url.as_str());
        location
    }

    /// Returns a list of all files of a given type with their size.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files to list.
    ///
    /// # Errors
    ///
    /// * If the url could not be created.
    ///
    /// # Notes
    ///
    /// The returned list is sorted by id.
    ///
    /// # Returns
    ///
    /// A vector of tuples containing the id and size of the files.
    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        // format which is delivered by the REST-service
        #[derive(Deserialize)]
        struct ListEntry {
            name: String,
            size: u32,
        }

        trace!("listing tpe: {tpe:?}");

        // TODO: Explain why we need special handling here
        let path = if tpe == FileType::Config {
            "config".to_string()
        } else {
            let mut path = tpe.dirname().to_string();
            path.push('/');
            path
        };

        let url = self.url.join(&path).map_err(|err| {
            RusticError::with_source(ErrorKind::Internal, "Joining URL `{url}` failed", err)
                .attach_context("url", self.url.as_str())
                .attach_context("tpe", tpe.to_string())
                .attach_context("tpe_dir", tpe.dirname().to_string())
        })?;

        self.retry_notify(|| {
            runtime().block_on(async {
                if tpe == FileType::Config {
                    // only a `404` says there is no config: any other failure, such as a
                    // refused credential or a proxy's rate limit, is an error, retried as
                    // every other request is
                    let response = self.client.head(url.clone()).send().await?;
                    if response.status() == StatusCode::NOT_FOUND {
                        return Ok(Vec::new());
                    }
                    _ = successful(response)?;
                    return Ok(vec![(Id::default(), 0)]);
                }

                let response = self
                    .client
                    .get(url.clone())
                    .header("Accept", "application/vnd.x.restic.rest.v2")
                    .send()
                    .await?;
                let list = successful(response)?
                    .json::<Option<Vec<ListEntry>>>() // use Option to  handle null json value
                    .await?
                    .unwrap_or_default();

                Ok(list
                    .into_iter()
                    .filter_map(|entry| {
                        let id = Id::parse_some(&entry.name, tpe)?;
                        Some((id, entry.size))
                    })
                    .collect())
            })
        })
        .map_err(construct_backoff_error)
    }

    /// Returns the content of a file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Errors
    ///
    /// * If the request failed.
    /// * If the backoff failed.
    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        trace!("reading tpe: {tpe:?}, id: {id}");

        let url = self
            .url(tpe, id)
            .map_err(|err| construct_join_url_error(err, tpe, id, &self.url))?;

        self.retry_notify(|| {
            runtime().block_on(async {
                Ok(successful(self.client.get(url.clone()).send().await?)?
                    .bytes()
                    .await?)
            })
        })
        .map_err(construct_backoff_error)
    }

    /// Returns a part of the content of a file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file is cacheable.
    /// * `offset` - The offset to read from.
    /// * `length` - The length to read.
    ///
    /// # Errors
    ///
    /// * If the backoff failed.
    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        _cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        trace!("reading tpe: {tpe:?}, id: {id}, offset: {offset}, length: {length}");
        let offset2 = offset + length - 1;
        let header_value = format!("bytes={offset}-{offset2}");
        let url = self.url(tpe, id).map_err(|err| {
            RusticError::with_source(ErrorKind::Internal, "Joining URL `{url}` failed", err)
                .attach_context("url", self.url.as_str())
                .attach_context("tpe", tpe.to_string())
                .attach_context("tpe_dir", tpe.dirname().to_string())
                .attach_context("id", id.to_string())
        })?;

        self.retry_notify(|| {
            runtime().block_on(async {
                let response = self
                    .client
                    .get(url.clone())
                    .header("Range", header_value.clone())
                    .send()
                    .await?;
                Ok(successful(response)?.bytes().await?)
            })
        })
        .map_err(construct_backoff_error)
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        // For REST backends, return the URL path that could be used for warmup
        // Though warmup is typically handled by the REST server itself
        self.url
            .join(&format!("{}/{}", tpe.dirname(), id))
            .unwrap()
            .to_string()
    }
}

fn construct_join_url_error(
    err: JoiningUrlFailedError,
    tpe: FileType,
    id: &Id,
    self_url: &Url,
) -> Box<RusticError> {
    RusticError::with_source(ErrorKind::Internal, "Joining URL `{url}` failed", err)
        .attach_context("url", self_url.as_str())
        .attach_context("tpe", tpe.to_string())
        .attach_context("tpe_dir", tpe.dirname().to_string())
        .attach_context("id", id.to_string())
}

impl WriteBackend for RestBackend {
    /// Creates a new file.
    ///
    /// # Errors
    ///
    /// * If the backoff failed.
    fn create(&self) -> RusticResult<()> {
        let url = self.url.join("?create=true").map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Joining URL `{url}` with `{join_input}` failed",
                err,
            )
            .attach_context("url", self.url.as_str())
            .attach_context("join_input", "?create=true")
        })?;

        self.retry_notify(|| {
            runtime().block_on(async {
                _ = successful(self.write_client.post(url.clone()).send().await?)?;
                Ok(())
            })
        })
        .map_err(construct_backoff_error)
    }

    /// Writes bytes to the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file is cacheable.
    /// * `buf` - The bytes to write.
    ///
    /// # Errors
    ///
    /// * If the backoff failed.
    fn write_bytes(
        &self,
        tpe: FileType,
        id: &Id,
        _cacheable: bool,
        content: BytesList,
    ) -> RusticResult<()> {
        trace!("writing tpe: {tpe:?}, id: {id}");
        let url = self
            .url(tpe, id)
            .map_err(|err| construct_join_url_error(err, tpe, id, &self.url))?;
        // the body is streamed, so give its length explicitly; a server can then refuse
        // a write it has no room for before reading the body
        let length = content.size();

        self.retry_notify(|| {
            let stream = stream::iter(
                content
                    .clone()
                    .into_vec()
                    .into_iter()
                    .map(|b| -> RusticResult<_> { Ok(b) }),
            );
            let body = Body::wrap_stream(stream);
            runtime().block_on(async {
                let response = self
                    .write_client
                    .post(url.clone())
                    .header(CONTENT_LENGTH, length)
                    .body(body)
                    .send()
                    .await?;
                _ = successful(response)?;
                Ok(())
            })
        })
        .map_err(construct_backoff_error)
    }

    /// Removes the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file is cacheable.
    ///
    /// # Errors
    ///
    /// * If the backoff failed.
    fn remove(&self, tpe: FileType, id: &Id, _cacheable: bool) -> RusticResult<()> {
        trace!("removing tpe: {tpe:?}, id: {id}");
        let url = self
            .url(tpe, id)
            .map_err(|err| construct_join_url_error(err, tpe, id, &self.url))?;

        self.retry_notify(|| {
            runtime().block_on(async {
                _ = successful(self.write_client.delete(url.clone()).send().await?)?;
                Ok(())
            })
        })
        .map_err(construct_backoff_error)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use super::*;

    #[test]
    fn write_sends_its_length_and_does_not_retry_a_full_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (requests, received) = mpsc::channel();
        // read each request whole, record its headers and answer as a full rest-server does
        let _server = thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    _ = reader.read_line(&mut line).unwrap();
                    let line = line.trim_end().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    headers.push(line);
                }
                let length = headers
                    .iter()
                    .find_map(|h| h.strip_prefix("content-length: "))
                    .map_or(0, |len| len.parse().unwrap());
                _ = std::io::copy(&mut reader.by_ref().take(length), &mut std::io::sink()).unwrap();
                requests.send(headers).unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 507 Insufficient Storage\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .unwrap();
            }
        });

        let options = BTreeMap::from([("retry".to_string(), "1".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();
        let mut content = BytesList::from(vec![1u8; 1000]);
        content.add(Bytes::from(vec![2u8; 24]));

        let result = backend.write_bytes(FileType::Pack, &Id::default(), false, content);

        assert!(result.is_err());
        let headers: Vec<_> = received.try_iter().collect();
        assert_eq!(headers.len(), 1, "a full server must not be retried");
        assert!(headers[0].contains(&"content-length: 1024".to_string()));
        assert!(
            !headers[0]
                .iter()
                .any(|h| h.starts_with("transfer-encoding"))
        );
    }

    /// Serves every connection with the answer `answer` gives a request's method, and sends
    /// each request's line, as `METHOD /path`, to the returned channel.
    fn serve(answer: fn(&str) -> &'static str) -> (std::net::SocketAddr, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (requests, received) = mpsc::channel();
        let _server = thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                _ = reader.read_line(&mut request_line).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    _ = reader.read_line(&mut line).unwrap();
                    let line = line.trim_end().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("content-length: ") {
                        length = value.parse().unwrap();
                    }
                }
                _ = std::io::copy(&mut reader.by_ref().take(length), &mut std::io::sink()).unwrap();
                let mut parts = request_line.split_whitespace();
                let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
                requests.send(format!("{method} {path}")).unwrap();
                let response = format!(
                    "HTTP/1.1 {}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    answer(method)
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        (addr, received)
    }

    #[test]
    fn write_answered_by_a_redirect_fails_and_is_not_retried() {
        // a proxy that redirects writes elsewhere, as one redirecting http to https does
        let (addr, received) = serve(|method| match method {
            "GET" | "HEAD" => "200 OK",
            _ => "308 Permanent Redirect\r\nlocation: https://elsewhere.invalid/repo/",
        });
        let options = BTreeMap::from([("retry".to_string(), "1".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();

        let result = backend.write_bytes(
            FileType::Pack,
            &Id::default(),
            false,
            BytesList::from(vec![1u8; 1024]),
        );

        let err = result.expect_err("a write the server redirected stored nothing");
        let message = err.to_string();
        assert!(message.contains("308"), "{message}");
        assert!(
            message.contains("https://elsewhere.invalid/repo/"),
            "{message}"
        );
        let requests: Vec<_> = received.try_iter().collect();
        assert_eq!(requests.len(), 1, "a redirect is not retried: {requests:?}");
        assert!(requests[0].starts_with("POST /data/"), "{requests:?}");
    }

    #[test]
    fn writes_follow_no_redirect_a_get_would_answer() {
        // a sign-in page before the server: a `GET` of it succeeds, and nothing is stored
        for status in ["301", "302", "303"] {
            let (addr, received) = serve(match status {
                "301" => |method| match method {
                    "GET" => "200 OK",
                    _ => "301 Moved Permanently\r\nlocation: /login",
                },
                "302" => |method| match method {
                    "GET" => "200 OK",
                    _ => "302 Found\r\nlocation: /login",
                },
                _ => |method| match method {
                    "GET" => "200 OK",
                    _ => "303 See Other\r\nlocation: /login",
                },
            });
            let options = BTreeMap::from([("retry".to_string(), "1".to_string())]);
            let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();
            let id = Id::default();

            let results = [
                backend.write_bytes(FileType::Pack, &id, false, vec![1u8; 1024].into()),
                backend.remove(FileType::Pack, &id, false),
                backend.create(),
            ];

            for result in results {
                let message = result.expect_err("the request did nothing").to_string();
                assert!(message.contains(status), "{message}");
                assert!(message.contains("/login"), "{message}");
            }
            let requests: Vec<_> = received.try_iter().collect();
            assert_eq!(requests.len(), 3, "no redirect is followed: {requests:?}");
        }
    }

    #[test]
    fn read_answered_by_a_redirect_without_location_fails() {
        // a redirect without a `Location` cannot be followed, so it is the final answer
        let (addr, _received) = serve(|_| "308 Permanent Redirect");
        let options = BTreeMap::from([("retry".to_string(), "off".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();

        assert!(backend.read_full(FileType::Index, &Id::default()).is_err());
        assert!(
            backend
                .read_partial(FileType::Pack, &Id::default(), false, 0, 10)
                .is_err()
        );
        assert!(backend.list_with_size(FileType::Snapshot).is_err());
        assert!(backend.list_with_size(FileType::Config).is_err());
        assert!(backend.create().is_err());
        assert!(
            backend
                .remove(FileType::Pack, &Id::default(), false)
                .is_err()
        );
    }

    #[test]
    fn read_timeout_ends_a_request_the_server_never_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // accept connections and hold them open without ever answering
        let _server = thread::spawn(move || {
            for stream in listener.incoming() {
                std::mem::forget(stream);
            }
        });

        let options = BTreeMap::from([
            ("http-read-timeout".to_string(), "200ms".to_string()),
            ("retry".to_string(), "off".to_string()),
        ]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();

        let start = Instant::now();
        let result = backend.list_with_size(FileType::Snapshot);

        assert!(result.is_err());
        // without `read-timeout`, this waits for the 10 minute `timeout`
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn connect_timeout_ends_a_request_to_a_host_that_never_answers() {
        // TEST-NET-1 (RFC 5737) is routed nowhere, so a connect to it is never answered
        let options = BTreeMap::from([
            ("http-connect-timeout".to_string(), "200ms".to_string()),
            ("retry".to_string(), "off".to_string()),
        ]);
        let backend = RestBackend::new("http://192.0.2.1:8000/", options).unwrap();

        let start = Instant::now();
        let result = backend.list_with_size(FileType::Snapshot);

        assert!(result.is_err());
        // without `connect-timeout`, this waits for the system's connect timeout
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// Serves the `answers` in turn, one per connection, the last one again once they
    /// run out, and sends each request's line, as `METHOD /path`, to the returned channel.
    fn serve_in_turn(answers: Vec<&'static str>) -> (std::net::SocketAddr, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (requests, received) = mpsc::channel();
        let _server = thread::spawn(move || {
            for (served, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                _ = reader.read_line(&mut request_line).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    _ = reader.read_line(&mut line).unwrap();
                    let line = line.trim_end().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("content-length: ") {
                        length = value.parse().unwrap();
                    }
                }
                _ = std::io::copy(&mut reader.by_ref().take(length), &mut std::io::sink()).unwrap();
                let mut parts = request_line.split_whitespace();
                let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
                requests.send(format!("{method} {path}")).unwrap();
                let answer = answers[served.min(answers.len() - 1)];
                let response =
                    format!("HTTP/1.1 {answer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        (addr, received)
    }

    /// A write a server answers once with `refusal`, then accepts.
    fn write_refused_once(refusal: &'static str) -> (RusticResult<()>, Vec<String>) {
        let (addr, received) = serve_in_turn(vec![refusal, "200 OK"]);
        let options = BTreeMap::from([("retry".to_string(), "2".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();
        let result = backend.write_bytes(
            FileType::Pack,
            &Id::default(),
            false,
            BytesList::from(vec![1u8; 1024]),
        );
        (result, received.try_iter().collect())
    }

    // A proxy's rate limit, without and with `Retry-After`, and its request timeout are
    // answers a later attempt outlasts, as restic retries them.
    #[test]
    fn write_answered_429_once_is_retried() {
        let (result, requests) = write_refused_once("429 Too Many Requests");
        assert!(result.is_ok(), "{result:?}, requests {requests:?}");
        assert_eq!(requests.len(), 2, "{requests:?}");
    }

    #[test]
    fn write_answered_429_with_retry_after_once_is_retried() {
        let (result, requests) = write_refused_once("429 Too Many Requests\r\nretry-after: 1");
        assert!(result.is_ok(), "{result:?}, requests {requests:?}");
        assert_eq!(requests.len(), 2, "{requests:?}");
    }

    #[test]
    fn write_answered_408_once_is_retried() {
        let (result, requests) = write_refused_once("408 Request Timeout");
        assert!(result.is_ok(), "{result:?}, requests {requests:?}");
        assert_eq!(requests.len(), 2, "{requests:?}");
    }

    // A rate limit on the config check is no missing config.
    #[test]
    fn config_check_answered_429_once_finds_the_config() {
        let (addr, received) = serve_in_turn(vec!["429 Too Many Requests", "200 OK"]);
        let options = BTreeMap::from([("retry".to_string(), "2".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();
        let listed = backend.list_with_size(FileType::Config);
        let requests: Vec<_> = received.try_iter().collect();
        assert!(
            matches!(&listed, Ok(config) if config.len() == 1),
            "{listed:?}, requests {requests:?}"
        );
    }

    // Only a `404` says there is no config; a refused credential is no missing config, and
    // is not retried.
    #[test]
    fn config_check_reads_only_404_as_no_config() {
        let (addr, received) = serve_in_turn(vec!["404 Not Found"]);
        let options = BTreeMap::from([("retry".to_string(), "2".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();
        assert_eq!(
            backend.list_with_size(FileType::Config).unwrap(),
            Vec::new()
        );
        assert_eq!(received.try_iter().count(), 1, "a 404 is not retried");

        let (addr, received) = serve_in_turn(vec!["403 Forbidden"]);
        let options = BTreeMap::from([("retry".to_string(), "2".to_string())]);
        let backend = RestBackend::new(format!("http://{addr}/"), options).unwrap();
        let listed = backend.list_with_size(FileType::Config);
        assert!(listed.is_err(), "{listed:?}");
        assert_eq!(received.try_iter().count(), 1, "a 403 is not retried");
    }

    #[test]
    fn permanent_answers_are_restics() {
        for status in [401, 403, 404, 416, 507] {
            assert!(
                is_permanent(StatusCode::from_u16(status).unwrap()),
                "{status}"
            );
        }
        for status in [400, 408, 409, 429, 500, 502, 503, 504] {
            assert!(
                !is_permanent(StatusCode::from_u16(status).unwrap()),
                "{status}"
            );
        }
    }
}
