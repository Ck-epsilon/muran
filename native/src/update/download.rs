//! Background flow: fetch the signed manifest hint, stream a newer native
//! installer to a private staging directory, verify it and only then report
//! `Ready`. The worker thread blocks for the whole job. The installer download
//! awaits reqwest's async client there because the blocking client has no
//! read/inactivity timeout; the manifest check stays on the blocking client.

use super::manifest::{parse_manifest, UpdateCandidate};
use super::verify::verify_file;
use super::{
    url_allowed, EventSink, FailureStage, PreparedUpdate, UpdateConfig, UpdateEvent, UpdateFailure,
    CHECK_TIMEOUT, CONNECT_TIMEOUT, MAX_MANIFEST_BYTES, MAX_REDIRECTS, STAGED_INSTALLER_NAME,
    STAGED_PART_NAME, STAGING_PREFIX,
};
use reqwest::header::ACCEPT;
use reqwest::redirect::Policy;
use reqwest::{StatusCode, Url};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

enum FlowError {
    Cancelled,
    Failed(UpdateFailure),
}

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::SeqCst)
}

/// A pending request/read can end because the peer failed or because the
/// controller cancelled while that wait was in progress. Preserve the silent
/// cancellation contract in the latter case.
fn flow_error(cancel: &AtomicBool, failure: UpdateFailure) -> FlowError {
    if is_cancelled(cancel) {
        FlowError::Cancelled
    } else {
        FlowError::Failed(failure)
    }
}

fn redirect_policy(allow_loopback_http: bool) -> Policy {
    Policy::custom(move |attempt| {
        // `previous()` includes the initial URL, so a length past the limit
        // means this would be the sixth redirect (five hops are allowed).
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error("too many update redirects");
        }
        if !url_allowed(attempt.url(), allow_loopback_http) {
            return attempt.error("update redirect is not an allowed URL");
        }
        attempt.follow()
    })
}

fn build_check_client(config: &UpdateConfig) -> Result<reqwest::blocking::Client, FlowError> {
    reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(redirect_policy(config.allow_loopback_http))
        .user_agent(format!("muran-native/{}", config.current_version))
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(|_| FlowError::Failed(UpdateFailure::Network))
}

fn build_download_client(config: &UpdateConfig) -> Result<reqwest::Client, FlowError> {
    // The read timeout covers each body read since the last successful read.
    // The total timeout additionally bounds headers plus a slow, never-ending
    // trickle. Both failures surface through `Response::chunk()`/`send()` as
    // ordinary errors, which turn into one terminal `Failed` event below.
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(redirect_policy(config.allow_loopback_http))
        .user_agent(format!("muran-native/{}", config.current_version))
        .read_timeout(config.download_read_timeout)
        .timeout(config.download_total_timeout)
        .build()
        .map_err(|_| FlowError::Failed(UpdateFailure::Network))
}

/// Checks the feed and, if it advertises a newer stable version, streams the
/// installer in the same job thread. Cancellation is silent; every failure is
/// one terminal `Failed` event, and `Ready` is only emitted after verification.
pub(crate) fn run_check(config: &UpdateConfig, job: u64, cancel: &AtomicBool, sink: &EventSink) {
    if is_cancelled(cancel) {
        return;
    }
    let candidate = match fetch_candidate(config, cancel) {
        Ok(Some(candidate)) => candidate,
        Ok(None) => {
            sink.send(UpdateEvent::NoUpdate { job });
            return;
        }
        Err(FlowError::Cancelled) => return,
        Err(FlowError::Failed(failure)) => {
            sink.send(UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure,
            });
            return;
        }
    };
    let version_label = candidate.version.to_string();
    sink.send(UpdateEvent::UpdateFound {
        job,
        version: version_label.clone(),
    });
    match download_and_verify(config, job, candidate, cancel, sink) {
        Ok(prepared) => {
            if !is_cancelled(cancel) {
                sink.send(UpdateEvent::Ready { job, prepared });
            }
        }
        Err(FlowError::Cancelled) => {}
        Err(FlowError::Failed(failure)) => {
            sink.send(UpdateEvent::Failed {
                job,
                stage: FailureStage::Download,
                version: Some(version_label),
                failure,
            });
        }
    }
}

fn fetch_candidate(
    config: &UpdateConfig,
    cancel: &AtomicBool,
) -> Result<Option<UpdateCandidate>, FlowError> {
    let endpoint =
        Url::parse(&config.endpoint).map_err(|_| FlowError::Failed(UpdateFailure::Manifest))?;
    if !url_allowed(&endpoint, config.allow_loopback_http) {
        return Err(FlowError::Failed(UpdateFailure::Manifest));
    }
    let client = build_check_client(config)?;
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    let response = client
        .get(endpoint)
        .header(ACCEPT, "application/json")
        .send()
        .map_err(|error| {
            if error.is_redirect() {
                FlowError::Failed(UpdateFailure::Manifest)
            } else {
                flow_error(cancel, UpdateFailure::Network)
            }
        })?;
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    if !url_allowed(response.url(), config.allow_loopback_http) {
        return Err(FlowError::Failed(UpdateFailure::Manifest));
    }
    let status = response.status();
    if status == StatusCode::NO_CONTENT {
        return Ok(None);
    }
    if status != StatusCode::OK {
        return Err(FlowError::Failed(UpdateFailure::Manifest));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_MANIFEST_BYTES as u64)
    {
        return Err(FlowError::Failed(UpdateFailure::Manifest));
    }
    let mut limited = response.take(MAX_MANIFEST_BYTES as u64 + 1);
    let mut body = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if is_cancelled(cancel) {
            return Err(FlowError::Cancelled);
        }
        let read = limited
            .read(&mut buffer)
            .map_err(|_| flow_error(cancel, UpdateFailure::Network))?;
        if read == 0 {
            break;
        }
        if body.len() + read > MAX_MANIFEST_BYTES {
            return Err(FlowError::Failed(UpdateFailure::Manifest));
        }
        body.extend_from_slice(&buffer[..read]);
    }
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    let manifest = parse_manifest(&body).map_err(|_| FlowError::Failed(UpdateFailure::Manifest))?;
    manifest
        .candidate_for(&config.current_version, config.allow_loopback_http)
        .map_err(|_| FlowError::Failed(UpdateFailure::Manifest))
}

fn progress_percent(received: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    Some(((received.min(total) as u128 * 100) / total as u128).min(100) as u8)
}

fn download_and_verify(
    config: &UpdateConfig,
    job: u64,
    candidate: UpdateCandidate,
    cancel: &AtomicBool,
    sink: &EventSink,
) -> Result<PreparedUpdate, FlowError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| FlowError::Failed(UpdateFailure::Network))?;
    runtime.block_on(download_and_verify_inner(
        config, job, candidate, cancel, sink,
    ))
}

async fn download_and_verify_inner(
    config: &UpdateConfig,
    job: u64,
    candidate: UpdateCandidate,
    cancel: &AtomicBool,
    sink: &EventSink,
) -> Result<PreparedUpdate, FlowError> {
    let client = build_download_client(config)?;
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    std::fs::create_dir_all(&config.staging_root)
        .map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;
    let dir = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(&config.staging_root)
        .map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;
    let part_path = dir.path().join(STAGED_PART_NAME);
    let final_path = dir.path().join(STAGED_INSTALLER_NAME);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part_path)
        .map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;

    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    let mut response = client
        .get(candidate.url.clone())
        .header(ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|error| {
            if error.is_redirect() {
                FlowError::Failed(UpdateFailure::Manifest)
            } else {
                flow_error(cancel, UpdateFailure::Network)
            }
        })?;
    if response.status() != StatusCode::OK
        || !url_allowed(response.url(), config.allow_loopback_http)
    {
        return Err(FlowError::Failed(UpdateFailure::Manifest));
    }
    let total = response.content_length();
    if total.is_some_and(|total| total > config.max_installer_bytes) {
        return Err(FlowError::Failed(UpdateFailure::Manifest));
    }

    let mut received: u64 = 0;
    let mut last_percent: Option<u8> = None;
    let mut last_emit: Option<Instant> = None;
    loop {
        if is_cancelled(cancel) {
            return Err(FlowError::Cancelled);
        }
        // `chunk()` is bounded by the client's per-read and total timeouts.
        // A peer that stops sending can no longer hold this job forever.
        let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| flow_error(cancel, UpdateFailure::Network))?
        else {
            break;
        };
        if is_cancelled(cancel) {
            return Err(FlowError::Cancelled);
        }
        let read =
            u64::try_from(chunk.len()).map_err(|_| FlowError::Failed(UpdateFailure::Manifest))?;
        received = received
            .checked_add(read)
            .ok_or(FlowError::Failed(UpdateFailure::Manifest))?;
        if received > config.max_installer_bytes {
            return Err(FlowError::Failed(UpdateFailure::Manifest));
        }
        if total.is_some_and(|total| received > total) {
            return Err(FlowError::Failed(UpdateFailure::Manifest));
        }
        file.write_all(&chunk)
            .map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;
        let percent = progress_percent(received, total);
        let due = last_emit.is_none_or(|at| at.elapsed() >= Duration::from_millis(250));
        if last_percent != percent || due {
            sink.send(UpdateEvent::Progress {
                job,
                received,
                total,
                percent,
            });
            last_percent = percent;
            last_emit = Some(Instant::now());
        }
    }
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    if total.is_some_and(|total| received != total) {
        return Err(FlowError::Failed(UpdateFailure::Network));
    }
    sink.send(UpdateEvent::Progress {
        job,
        received,
        total,
        percent: progress_percent(received, total),
    });
    file.flush()
        .map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;
    file.sync_all()
        .map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;
    drop(file);
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    verify_file(
        &part_path,
        config.public_key_text(),
        &candidate.signature_b64,
        &candidate.version,
    )
    .map_err(|_| FlowError::Failed(UpdateFailure::Verify))?;
    if is_cancelled(cancel) {
        return Err(FlowError::Cancelled);
    }
    std::fs::rename(&part_path, &final_path).map_err(|_| FlowError::Failed(UpdateFailure::Disk))?;
    Ok(PreparedUpdate {
        dir,
        path: final_path,
        version: candidate.version,
        signature_b64: candidate.signature_b64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};

    const TEST_PUBLIC_KEY: &str = include_str!("testdata/test-public-key.txt");
    const TEST_SIGNATURE: &str = include_str!("testdata/test-signature.b64.txt");
    const TEST_INSTALLER: &[u8] = include_bytes!("testdata/test-installer.bin");
    const JOB: u64 = 7;

    type Handler = Arc<dyn Fn(&str, &mut TcpStream, &str) + Send + Sync>;

    /// Minimal loopback HTTP origin. Each connection is served on its own
    /// thread and the handler receives the path, the stream and this server's
    /// base URL so manifests can point back at the same ephemeral port.
    struct TestServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        accept: Option<JoinHandle<()>>,
        connections: Arc<AtomicUsize>,
    }

    impl TestServer {
        fn new(handler: impl Fn(&str, &mut TcpStream, &str) + Send + Sync + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let base = format!("http://{addr}");
            let stop = Arc::new(AtomicBool::new(false));
            let handler: Handler = Arc::new(handler);
            let connections = Arc::new(AtomicUsize::new(0));
            let stop_thread = stop.clone();
            let connection_count = connections.clone();
            let accept = thread::spawn(move || {
                while !stop_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _peer)) => {
                            connection_count.fetch_add(1, Ordering::SeqCst);
                            let handler = handler.clone();
                            let base = base.clone();
                            thread::spawn(move || {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                                if let Some(path) = read_request_path(&mut stream) {
                                    handler(&path, &mut stream, &base);
                                }
                            });
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                stop,
                accept: Some(accept),
                connections,
            }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{}", self.addr, path)
        }

        fn connection_count(&self) -> usize {
            self.connections.load(Ordering::SeqCst)
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(accept) = self.accept.take() {
                let _ = accept.join();
            }
        }
    }

    fn read_request_path(stream: &mut TcpStream) -> Option<String> {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && head.len() < 64 * 1024 {
            match stream.read(&mut byte) {
                Ok(1) => head.push(byte[0]),
                _ => break,
            }
        }
        let text = String::from_utf8_lossy(&head);
        let mut parts = text.lines().next()?.split_whitespace();
        if parts.next()? != "GET" {
            return None;
        }
        parts.next().map(str::to_owned)
    }

    fn respond(stream: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &[u8]) {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    /// HTTP/1.1 response whose body ends at EOF instead of a declared length.
    fn respond_without_length(
        stream: &mut TcpStream,
        status: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) {
        let mut head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    fn redirect(stream: &mut TcpStream, location: &str) {
        respond(stream, "302 Found", &[("Location", location)], &[]);
    }

    fn respond_json(stream: &mut TcpStream, body: &[u8]) {
        respond(
            stream,
            "200 OK",
            &[("Content-Type", "application/json")],
            body,
        );
    }

    fn manifest(version: &str, url: &str, signature: &str) -> Vec<u8> {
        serde_json::json!({
            "version": version,
            "pub_date": "2026-12-25T00:00:00Z",
            "notes": "Synthetic updater test fixture (not a real release).",
            "platforms": {
                "windows-x86_64-nsis": {
                    "url": url,
                    "signature": signature
                }
            }
        })
        .to_string()
        .into_bytes()
    }

    fn manifest_for(version: &str, url: &str) -> Vec<u8> {
        manifest(version, url, TEST_SIGNATURE.trim())
    }

    fn installer_feed_server() -> TestServer {
        TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => respond(
                stream,
                "200 OK",
                &[("Content-Type", "application/octet-stream")],
                TEST_INSTALLER,
            ),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        })
    }

    fn config_for(endpoint: String, root: &std::path::Path, current: &str) -> UpdateConfig {
        UpdateConfig::for_test(endpoint, TEST_PUBLIC_KEY, current, root.join("updates"))
    }

    fn run_events(config: &UpdateConfig) -> Vec<UpdateEvent> {
        let (tx, rx) = mpsc::channel();
        let sink = EventSink::new(tx, None);
        let cancel = AtomicBool::new(false);
        run_check(config, JOB, &cancel, &sink);
        rx.try_iter().collect()
    }

    fn staging_entries(path: &std::path::Path) -> Vec<std::path::PathBuf> {
        match std::fs::read_dir(path) {
            Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("cannot read staging directory: {error}"),
        }
    }

    fn assert_no_update(events: &[UpdateEvent]) {
        assert_eq!(events.len(), 1, "expected exactly NoUpdate");
        match &events[0] {
            UpdateEvent::NoUpdate { job } => assert_eq!(*job, JOB),
            _ => panic!("expected NoUpdate"),
        }
    }

    fn assert_check_failed(events: &[UpdateEvent]) -> UpdateFailure {
        assert_eq!(events.len(), 1, "a check failure is one terminal event");
        match &events[0] {
            UpdateEvent::Failed {
                job,
                stage,
                version,
                failure,
            } => {
                assert_eq!(*job, JOB);
                assert_eq!(*stage, FailureStage::Check);
                assert!(version.is_none());
                *failure
            }
            _ => panic!("expected a check failure"),
        }
    }

    fn assert_download_failed(events: &[UpdateEvent], expected_version: &str) -> UpdateFailure {
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, UpdateEvent::Ready { .. })),
            "a failed download must never emit Ready"
        );
        let failure = match events.last() {
            Some(UpdateEvent::Failed {
                job,
                stage,
                version: Some(version),
                failure,
            }) => {
                assert_eq!(*job, JOB);
                assert_eq!(*stage, FailureStage::Download);
                assert_eq!(version, expected_version);
                *failure
            }
            _ => panic!("expected a download failure as the last event"),
        };
        assert!(matches!(
            events.first(),
            Some(UpdateEvent::UpdateFound { .. })
        ));
        failure
    }

    type ProgressEvent = (u64, Option<u64>, Option<u8>);

    fn take_ready(events: Vec<UpdateEvent>) -> (String, Vec<ProgressEvent>, PreparedUpdate) {
        let mut found = None;
        let mut progress = Vec::new();
        let mut ready = None;
        for event in events {
            match event {
                UpdateEvent::UpdateFound { job, version } => {
                    assert_eq!(job, JOB);
                    assert!(found.is_none(), "exactly one UpdateFound");
                    found = Some(version);
                }
                UpdateEvent::Progress {
                    job,
                    received,
                    total,
                    percent,
                } => {
                    assert_eq!(job, JOB);
                    progress.push((received, total, percent));
                }
                UpdateEvent::Ready { job, prepared } => {
                    assert_eq!(job, JOB);
                    assert!(ready.is_none(), "exactly one Ready");
                    assert!(found.is_some(), "UpdateFound precedes Ready");
                    ready = Some(prepared);
                }
                _ => panic!("unexpected event in a successful flow"),
            }
        }
        (found.expect("UpdateFound"), progress, ready.expect("Ready"))
    }

    fn assert_all_progress_is_sane(progress: &[ProgressEvent], total: Option<u64>) {
        assert!(!progress.is_empty());
        let mut previous = 0u64;
        for &(received, reported_total, percent) in progress {
            assert_eq!(reported_total, total);
            assert!(received >= previous, "progress must not go backwards");
            previous = received;
            match (total, percent) {
                (Some(total), Some(percent)) => {
                    assert_eq!(
                        u64::from(percent),
                        (u128::from(received.min(total)) * 100 / u128::from(total)) as u64,
                        "percent must be the floored ratio of received/total"
                    );
                }
                (None, None) => {}
                other => panic!("unexpected total/percent combination {other:?}"),
            }
        }
    }

    #[test]
    fn no_content_is_up_to_date() {
        let server = TestServer::new(|path, stream, _base| match path {
            "/feed" => respond(stream, "204 No Content", &[], &[]),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_no_update(&events);
        assert_eq!(server.connection_count(), 1);
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn same_or_older_manifest_is_up_to_date_without_downloading() {
        let downloads = Arc::new(AtomicUsize::new(0));
        let downloads_handler = downloads.clone();
        let server = TestServer::new(move |path, stream, base| match path {
            "/feed-same" => respond_json(
                stream,
                &manifest_for("1.20.0", &format!("{base}/setup.exe")),
            ),
            "/feed-older" => respond_json(
                stream,
                &manifest_for("1.19.9", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => {
                downloads_handler.fetch_add(1, Ordering::SeqCst);
                respond(stream, "200 OK", &[], TEST_INSTALLER);
            }
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        for path in ["/feed-same", "/feed-older"] {
            let config = config_for(server.url(path), root.path(), "1.20.0");
            let events = run_events(&config);
            assert_no_update(&events);
            assert!(staging_entries(config.staging_root()).is_empty());
        }
        assert_eq!(downloads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn http_errors_and_non_manifest_bodies_fail_the_check() {
        let server = TestServer::new(|path, stream, _base| match path {
            "/500" => respond(stream, "500 Internal Server Error", &[], b"oops"),
            "/html" => respond(
                stream,
                "200 OK",
                &[("Content-Type", "text/html")],
                b"<html><body>not an update feed</body></html>",
            ),
            "/empty" => respond(stream, "200 OK", &[], b""),
            "/array" => respond_json(stream, b"[]"),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        for path in ["/500", "/html", "/empty", "/array"] {
            let config = config_for(server.url(path), root.path(), "1.20.0");
            let events = run_events(&config);
            assert_eq!(assert_check_failed(&events), UpdateFailure::Manifest);
            assert!(
                !config.staging_root().exists(),
                "check failures never create staging files"
            );
        }
    }

    #[test]
    fn oversized_manifests_are_rejected_by_declared_length_and_by_streaming() {
        let oversized = vec![b' '; MAX_MANIFEST_BYTES + 10];
        let server = TestServer::new(move |path, stream, _base| match path {
            "/declared" => respond(
                stream,
                "200 OK",
                &[("Content-Type", "application/json")],
                &oversized,
            ),
            "/streamed" => respond_without_length(
                stream,
                "200 OK",
                &[("Content-Type", "application/json")],
                &oversized,
            ),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        for path in ["/declared", "/streamed"] {
            let config = config_for(server.url(path), root.path(), "1.20.0");
            let events = run_events(&config);
            assert_eq!(assert_check_failed(&events), UpdateFailure::Manifest);
            assert!(staging_entries(config.staging_root()).is_empty());
        }
    }

    #[test]
    fn malformed_versions_targets_urls_and_signatures_fail_the_check_before_download() {
        let downloads = Arc::new(AtomicUsize::new(0));
        let downloads_handler = downloads.clone();
        let server = TestServer::new(move |path, stream, base| {
            if path == "/setup.exe" {
                downloads_handler.fetch_add(1, Ordering::SeqCst);
                respond(stream, "200 OK", &[], TEST_INSTALLER);
                return;
            }
            let setup = format!("{base}/setup.exe");
            let body = match path {
                "/missing-target" => serde_json::json!({
                    "version": "1.21.0",
                    "platforms": {
                        "windows-x86_64": {
                            "url": setup,
                            "signature": TEST_SIGNATURE.trim()
                        }
                    }
                })
                .to_string()
                .into_bytes(),
                "/bad-url" => manifest(
                    "1.21.0",
                    "http://example.com/setup.exe",
                    TEST_SIGNATURE.trim(),
                ),
                "/bad-signature" => manifest("1.21.0", &setup, "not-base64!!"),
                "/prerelease" => manifest("1.21.0-beta.1", &setup, TEST_SIGNATURE.trim()),
                "/vprefix" => manifest("v1.21.0", &setup, TEST_SIGNATURE.trim()),
                _ => {
                    respond(stream, "404 Not Found", &[], b"missing");
                    return;
                }
            };
            respond_json(stream, &body);
        });
        let root = tempfile::tempdir().unwrap();
        for path in [
            "/missing-target",
            "/bad-url",
            "/bad-signature",
            "/prerelease",
            "/vprefix",
        ] {
            let config = config_for(server.url(path), root.path(), "1.20.0");
            let events = run_events(&config);
            assert_eq!(assert_check_failed(&events), UpdateFailure::Manifest);
            assert!(staging_entries(config.staging_root()).is_empty());
        }
        assert_eq!(
            downloads.load(Ordering::SeqCst),
            0,
            "an invalid manifest never starts the download"
        );
    }

    #[test]
    fn disallowed_endpoints_are_rejected_before_any_connection() {
        let server = TestServer::new(|_path, stream, _base| {
            respond(stream, "204 No Content", &[], &[]);
        });
        let root = tempfile::tempdir().unwrap();
        for endpoint in [
            "http://example.com/latest-native.json",
            "http://localhost/latest-native.json",
            "file:///C:/latest-native.json",
        ] {
            let config = config_for(endpoint.to_owned(), root.path(), "1.20.0");
            let events = run_events(&config);
            assert_eq!(
                assert_check_failed(&events),
                UpdateFailure::Manifest,
                "{endpoint} must be refused as a manifest source"
            );
        }
        // A fixed, unused loopback port. `server.port + 1` can transiently
        // belong to another test's ephemeral listener when tests run in
        // parallel, which would let this connection unexpectedly succeed.
        // The URL shape is allowed, so the failure here is the connection
        // itself and is reported as a network failure.
        let config = config_for("http://127.0.0.1:1/feed".to_owned(), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_eq!(assert_check_failed(&events), UpdateFailure::Network);
        assert_eq!(server.connection_count(), 0);
    }

    #[test]
    fn a_redirect_to_a_non_https_remote_host_is_rejected() {
        let server = TestServer::new(|path, stream, _base| match path {
            "/feed" => redirect(stream, "http://192.0.2.1/latest-native.json"),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_eq!(assert_check_failed(&events), UpdateFailure::Manifest);
        assert_eq!(server.connection_count(), 1);
    }

    fn redirect_server(limit: u32) -> TestServer {
        TestServer::new(move |path, stream, base| {
            if let Some(rest) = path.strip_prefix("/r/") {
                if let Ok(hops) = rest.parse::<u32>() {
                    if hops < limit {
                        redirect(stream, &format!("{base}/r/{}", hops + 1));
                    } else {
                        respond(stream, "204 No Content", &[], &[]);
                    }
                    return;
                }
            }
            respond(stream, "404 Not Found", &[], b"missing");
        })
    }

    #[test]
    fn five_loopback_redirects_are_followed_and_a_sixth_is_refused() {
        let five = redirect_server(5);
        let root = tempfile::tempdir().unwrap();
        let config = config_for(five.url("/r/0"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_no_update(&events);

        let six = redirect_server(6);
        let root = tempfile::tempdir().unwrap();
        let config = config_for(six.url("/r/0"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_eq!(assert_check_failed(&events), UpdateFailure::Manifest);
    }

    #[test]
    fn signed_installer_is_streamed_verified_and_ready() {
        let server = installer_feed_server();
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        let (found_version, progress, prepared) = take_ready(events);
        assert_eq!(found_version, "1.21.0");
        assert_eq!(prepared.version.to_string(), "1.21.0");
        assert_eq!(prepared.signature_b64, TEST_SIGNATURE.trim());
        assert_eq!(
            prepared.path.file_name().and_then(|name| name.to_str()),
            Some(STAGED_INSTALLER_NAME)
        );
        assert_eq!(std::fs::read(&prepared.path).unwrap(), TEST_INSTALLER);
        assert_eq!(prepared.dir.path().parent(), Some(config.staging_root()));
        assert!(prepared
            .dir
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap()
            .starts_with(STAGING_PREFIX));
        assert!(!prepared.dir.path().join(STAGED_PART_NAME).exists());

        let total = Some(TEST_INSTALLER.len() as u64);
        assert_all_progress_is_sane(&progress, total);
        assert_eq!(
            progress.last().copied(),
            Some((TEST_INSTALLER.len() as u64, total, Some(100))),
            "the final progress event reports the complete file"
        );

        let dir = prepared.dir.path().to_path_buf();
        assert!(dir.is_dir());
        drop(prepared);
        assert!(!dir.exists(), "an unused prepared update cleans itself up");
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn tampered_installer_bytes_fail_download_and_clean_staging() {
        let mut tampered = TEST_INSTALLER.to_vec();
        tampered[500] ^= 0x80;
        let server = TestServer::new(move |path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => respond(stream, "200 OK", &[], &tampered),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_eq!(
            assert_download_failed(&events, "1.21.0"),
            UpdateFailure::Verify
        );
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn a_signature_for_another_version_fails_download() {
        let server = TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.22.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => respond(stream, "200 OK", &[], TEST_INSTALLER),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_eq!(
            assert_download_failed(&events, "1.22.0"),
            UpdateFailure::Verify
        );
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn a_truncated_body_fails_download_and_cleans_staging() {
        let server = TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TEST_INSTALLER.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&TEST_INSTALLER[..TEST_INSTALLER.len() / 2]);
                let _ = stream.flush();
            }
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        assert_eq!(
            assert_download_failed(&events, "1.21.0"),
            UpdateFailure::Network
        );
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn an_installer_without_content_length_is_still_verified_and_ready() {
        let server = TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => respond_without_length(
                stream,
                "200 OK",
                &[("Content-Type", "application/octet-stream")],
                TEST_INSTALLER,
            ),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let events = run_events(&config);
        let (found_version, progress, prepared) = take_ready(events);
        assert_eq!(found_version, "1.21.0");
        assert_all_progress_is_sane(&progress, None);
        assert_eq!(std::fs::read(&prepared.path).unwrap(), TEST_INSTALLER);
        assert_eq!(prepared.version.to_string(), "1.21.0");
    }

    #[test]
    fn a_declared_installer_over_the_cap_fails_before_reading_the_body() {
        let server = installer_feed_server();
        let root = tempfile::tempdir().unwrap();
        let mut config = config_for(server.url("/feed"), root.path(), "1.20.0");
        config.max_installer_bytes = TEST_INSTALLER.len() as u64 - 1;
        let events = run_events(&config);
        assert_eq!(
            assert_download_failed(&events, "1.21.0"),
            UpdateFailure::Manifest
        );
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn an_unknown_length_installer_over_the_cap_is_stopped_while_streaming() {
        let server = TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => respond_without_length(
                stream,
                "200 OK",
                &[("Content-Type", "application/octet-stream")],
                TEST_INSTALLER,
            ),
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let mut config = config_for(server.url("/feed"), root.path(), "1.20.0");
        config.max_installer_bytes = 50_000;
        let events = run_events(&config);
        assert_eq!(
            assert_download_failed(&events, "1.21.0"),
            UpdateFailure::Manifest
        );
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn cancellation_before_the_check_contacts_nothing_and_emits_nothing() {
        let server = installer_feed_server();
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let (tx, rx) = mpsc::channel();
        let sink = EventSink::new(tx, None);
        let cancel = AtomicBool::new(true);
        run_check(&config, JOB, &cancel, &sink);
        assert!(rx.try_iter().next().is_none());
        assert_eq!(server.connection_count(), 0);
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn cancellation_mid_download_is_silent_and_leaves_no_staged_files() {
        let server = TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(stream, &manifest_for("1.21.0", &format!("{base}/slow"))),
            "/slow" => {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TEST_INSTALLER.len()
                );
                if stream.write_all(head.as_bytes()).is_err() {
                    return;
                }
                let _ = stream.flush();
                for chunk in TEST_INSTALLER.chunks(4096) {
                    if stream.write_all(chunk).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(300));
                }
            }
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let config = config_for(server.url("/feed"), root.path(), "1.20.0");
        let staging = config.staging_root().to_path_buf();
        let worker_config = config.clone();
        let (tx, rx) = mpsc::channel();
        let sink = EventSink::new(tx, None);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker = thread::spawn(move || {
            run_check(&worker_config, JOB, &worker_cancel, &sink);
        });

        let mut saw_progress = false;
        while !saw_progress {
            match rx
                .recv_timeout(Duration::from_secs(5))
                .expect("download progress within 5s")
            {
                UpdateEvent::UpdateFound { .. } => {}
                UpdateEvent::Progress { .. } => saw_progress = true,
                _ => panic!("expected UpdateFound then Progress"),
            }
        }
        cancel.store(true, Ordering::SeqCst);
        worker
            .join()
            .expect("update worker exits after cancellation");
        let remaining: Vec<UpdateEvent> = rx.try_iter().collect();
        assert!(
            !remaining.iter().any(|event| matches!(
                event,
                UpdateEvent::Ready { .. } | UpdateEvent::Failed { .. }
            )),
            "cancellation is silent: no terminal event"
        );
        assert!(
            staging_entries(&staging).is_empty(),
            "the partial file and its private directory are removed"
        );
    }

    #[test]
    fn cancellation_during_a_stalled_read_is_silent_and_bounded_by_the_read_timeout() {
        let server = TestServer::new(|path, stream, base| match path {
            "/feed" => respond_json(stream, &manifest_for("1.21.0", &format!("{base}/stalled"))),
            "/stalled" => {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TEST_INSTALLER.len()
                );
                if stream.write_all(head.as_bytes()).is_err()
                    || stream.write_all(&TEST_INSTALLER[..16 * 1024]).is_err()
                    || stream.flush().is_err()
                {
                    return;
                }
                // Deliberately outlive the client read timeout without closing.
                thread::sleep(Duration::from_millis(2000));
            }
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let mut config = config_for(server.url("/feed"), root.path(), "1.20.0");
        config.download_read_timeout = Duration::from_millis(800);
        config.download_total_timeout = Duration::from_secs(5);
        let staging = config.staging_root().to_path_buf();
        let worker_config = config.clone();
        let (tx, rx) = mpsc::channel();
        let sink = EventSink::new(tx, None);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            run_check(&worker_config, JOB, &worker_cancel, &sink);
            let _ = done_tx.send(());
        });

        loop {
            match rx
                .recv_timeout(Duration::from_secs(5))
                .expect("partial download progress within 5s")
            {
                UpdateEvent::UpdateFound { .. } => {}
                UpdateEvent::Progress { received, .. } if received > 0 => break,
                _ => panic!("expected UpdateFound then the first 16 KiB of progress"),
            }
        }
        // Let the worker issue its next read and start waiting on the silent
        // socket before flipping the flag, so this covers a pending read rather
        // than only the cheap check at the top of the loop.
        thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        done_rx
            .recv_timeout(Duration::from_millis(1500))
            .expect("a cancelled stalled read must end at the read timeout, not at server close");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100) && elapsed < Duration::from_millis(1500),
            "cancellation should wait for the bounded pending read, not the 2s server stall: {elapsed:?}"
        );
        worker.join().unwrap();
        let remaining: Vec<UpdateEvent> = rx.try_iter().collect();
        assert!(
            !remaining.iter().any(|event| matches!(
                event,
                UpdateEvent::Ready { .. } | UpdateEvent::Failed { .. }
            )),
            "a cancellation that lands during a pending read is still silent"
        );
        assert!(staging_entries(&staging).is_empty());
    }

    #[test]
    fn a_download_that_stalls_after_partial_bytes_times_out_fails_and_can_be_retried() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let server_attempts = attempts.clone();
        let server = TestServer::new(move |path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => {
                if server_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
                         Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                        TEST_INSTALLER.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&TEST_INSTALLER[..16 * 1024]);
                    let _ = stream.flush();
                    // A partial body followed by an open but silent socket: the
                    // old blocking read could wait here forever.
                    thread::sleep(Duration::from_millis(1500));
                } else {
                    respond(
                        stream,
                        "200 OK",
                        &[("Content-Type", "application/octet-stream")],
                        TEST_INSTALLER,
                    );
                }
            }
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let mut config = config_for(server.url("/feed"), root.path(), "1.20.0");
        config.download_read_timeout = Duration::from_millis(150);
        config.download_total_timeout = Duration::from_secs(5);

        let started = Instant::now();
        let events = run_events(&config);
        let elapsed = started.elapsed();
        assert_download_failed(&events, "1.21.0");
        assert!(
            events.iter().any(|event| matches!(
                event,
                UpdateEvent::Progress { received, .. }
                    if *received > 0 && *received < TEST_INSTALLER.len() as u64
            )),
            "the server delivered a partial body before going silent"
        );
        assert!(
            elapsed >= Duration::from_millis(100) && elapsed < Duration::from_millis(1200),
            "the read timeout should end the stall before the server closes: {elapsed:?}"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert!(
            staging_entries(config.staging_root()).is_empty(),
            "the timed-out partial file and its staging directory are removed"
        );

        // The failure is terminal but not poisoning: a later check can fetch
        // and verify the same version from the next response.
        let events = run_events(&config);
        let (_, progress, prepared) = take_ready(events);
        assert_eq!(std::fs::read(&prepared.path).unwrap(), TEST_INSTALLER);
        assert_eq!(
            progress.last().copied(),
            Some((
                TEST_INSTALLER.len() as u64,
                Some(TEST_INSTALLER.len() as u64),
                Some(100)
            ))
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        drop(prepared);
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn a_slow_trickle_is_bounded_by_the_total_download_timeout() {
        let server = TestServer::new(move |path, stream, base| match path {
            "/feed" => respond_json(
                stream,
                &manifest_for("1.21.0", &format!("{base}/setup.exe")),
            ),
            "/setup.exe" => {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TEST_INSTALLER.len()
                );
                let _ = stream.write_all(head.as_bytes());
                // Bytes do arrive, so the read timeout keeps resetting. Only
                // the whole-request deadline can stop this kind of peer.
                for byte in TEST_INSTALLER[..128].iter() {
                    if stream.write_all(&[*byte]).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(10));
                }
            }
            _ => respond(stream, "404 Not Found", &[], b"missing"),
        });
        let root = tempfile::tempdir().unwrap();
        let mut config = config_for(server.url("/feed"), root.path(), "1.20.0");
        config.download_read_timeout = Duration::from_secs(1);
        config.download_total_timeout = Duration::from_millis(180);

        let started = Instant::now();
        let events = run_events(&config);
        let elapsed = started.elapsed();
        assert_download_failed(&events, "1.21.0");
        assert!(
            elapsed >= Duration::from_millis(120) && elapsed < Duration::from_millis(900),
            "the total deadline should end the trickle before it finishes: {elapsed:?}"
        );
        assert!(staging_entries(config.staging_root()).is_empty());
    }

    #[test]
    fn progress_percent_is_floored_and_clamped() {
        assert_eq!(progress_percent(0, Some(100)), Some(0));
        assert_eq!(progress_percent(1, Some(3)), Some(33));
        assert_eq!(progress_percent(50, Some(100)), Some(50));
        assert_eq!(progress_percent(999, Some(100)), Some(100));
        assert_eq!(progress_percent(0, Some(0)), None);
        assert_eq!(progress_percent(42, None), None);
    }

    #[test]
    fn startup_cleanup_only_removes_our_prefixed_directories() {
        let root = tempfile::tempdir().unwrap();
        let stale = root.path().join(format!("{STAGING_PREFIX}stale"));
        let empty = root.path().join(format!("{STAGING_PREFIX}empty"));
        let foreign = root.path().join("another-app");
        let prefixed_file = root.path().join(format!("{STAGING_PREFIX}file"));
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(stale.join("setup.exe"), b"old installer").unwrap();
        std::fs::write(foreign.join("keep.txt"), b"not ours").unwrap();
        std::fs::write(&prefixed_file, b"a plain file").unwrap();

        crate::update::cleanup_stale_staging(root.path());

        assert!(!stale.exists());
        assert!(!empty.exists());
        assert!(foreign.join("keep.txt").is_file());
        assert!(prefixed_file.is_file());
        crate::update::cleanup_stale_staging(&root.path().join("absent"));
    }
}
