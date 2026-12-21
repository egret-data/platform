//! A real AWS SDK client against a local stub that answers S3 XML errors.
//! Proves a missing bucket is mapped to `StorageError::BucketNotFound` in every
//! S3Store operation, while another S3 error stays the generic `StorageError::S3`
//! and a missing object in an existing bucket is still `NotFound` / `None`.
use egret_storage::{ObjectStore, S3Store, StorageConfig, StorageError, PART_BYTES};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;

const NO_SUCH_BUCKET: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist</Message></Error>";

struct Stub {
    endpoint: String,
    task: tokio::task::JoinHandle<()>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts a one-request-per-connection HTTP stub. The handler receives the
/// request method and path (with query) and answers `(status code, XML body)`.
async fn stub_s3<F>(handler: F) -> Stub
where
    F: Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let handler = handler.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let header_end = loop {
                    let n = match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let first = head.lines().next().unwrap_or_default();
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                seen.lock().unwrap().push(format!("{method} {path}"));
                // Drain a declared request body so the client does not see a reset.
                let content_length = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut have = buf.len() - header_end;
                while have < content_length {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => have += n,
                    }
                }
                let (code, body) = handler(method, path);
                let reason = match code {
                    200 => "OK",
                    403 => "Forbidden",
                    404 => "Not Found",
                    _ => "Error",
                };
                let resp = if method == "HEAD" {
                    format!(
                        "HTTP/1.1 {code} {reason}\r\ncontent-type: application/xml\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    )
                } else {
                    format!(
                        "HTTP/1.1 {code} {reason}\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Stub {
        endpoint: format!("http://{addr}"),
        task,
        requests,
    }
}

fn cfg(endpoint: String, bucket: &str) -> StorageConfig {
    StorageConfig {
        endpoint: Some(endpoint),
        region: "us-east-1".into(),
        bucket: bucket.into(),
        access_key: "egret".into(),
        secret_key: "egretsecret".into(),
        path_style: true,
    }
}

fn expected_bucket(e: StorageError, want: &str) {
    match e {
        StorageError::BucketNotFound(bucket) => assert_eq!(bucket, want),
        other => panic!("expected BucketNotFound({want}), got {other:?}"),
    }
}

#[tokio::test]
async fn put_into_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store
        .put("s3://warehouse/test.txt", b"hello".to_vec())
        .await
        .unwrap_err();
    expected_bucket(e, "warehouse");
    assert_eq!(
        StorageError::BucketNotFound("warehouse".into()).to_string(),
        "object store bucket 'warehouse' does not exist"
    );
}

#[tokio::test]
async fn another_s3_error_is_not_mistaken_for_a_missing_bucket() {
    let stub = stub_s3(|_, _| {
        (
            403,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>".to_string(),
        )
    })
    .await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store
        .put("s3://warehouse/test.txt", b"hello".to_vec())
        .await
        .unwrap_err();
    match e {
        StorageError::S3(msg) => assert!(msg.contains("service error"), "{msg}"),
        other => panic!("expected generic S3 error, got {other:?}"),
    }
}

#[tokio::test]
async fn get_from_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store.get("s3://warehouse/test.txt").await.unwrap_err();
    expected_bucket(e, "warehouse");
}

#[tokio::test]
async fn delete_in_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store.delete("s3://warehouse/test.txt").await.unwrap_err();
    expected_bucket(e, "warehouse");
}

#[tokio::test]
async fn list_in_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store.list("prefix/", None).await.unwrap_err();
    expected_bucket(e, "warehouse");
}

#[tokio::test]
async fn list_first_in_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store.list_first("prefix/", 10).await.unwrap_err();
    expected_bucket(e, "warehouse");
}

#[tokio::test]
async fn delete_prefix_in_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store
        .delete_prefix("s3://warehouse/dir/")
        .await
        .unwrap_err();
    expected_bucket(e, "warehouse");
}

#[tokio::test]
async fn put_stream_small_body_into_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let mut body: &[u8] = b"hello";
    let e = store
        .put_stream("s3://warehouse/test.txt", &mut body, None)
        .await
        .unwrap_err();
    expected_bucket(e, "warehouse");
}

/// A body of exactly one part: `fill` reports "not ended", so `put_stream`
/// starts a multipart upload, and that first request is the one refused.
struct ExactPart {
    left: usize,
}

impl AsyncRead for ExactPart {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let n = self.left.min(buf.remaining());
        let dst = buf.initialize_unfilled_to(n);
        dst.fill(b'x');
        buf.advance(n);
        self.left -= n;
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn put_stream_multipart_into_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let mut body = ExactPart { left: PART_BYTES };
    let e = store
        .put_stream(
            "s3://warehouse/part.bin",
            &mut body,
            Some(PART_BYTES as u64),
        )
        .await
        .unwrap_err();
    expected_bucket(e, "warehouse");
    assert!(
        stub.requests()
            .iter()
            .any(|r| r.starts_with("POST ") && r.contains("uploads")),
        "the multipart create request must have reached the stub: {:?}",
        stub.requests()
    );
}

#[tokio::test]
async fn get_stream_from_a_missing_bucket_is_bucket_not_found() {
    let stub = stub_s3(|_, _| (404, NO_SUCH_BUCKET.to_string())).await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store
        .get_stream("s3://warehouse/test.txt")
        .await
        .err()
        .unwrap();
    expected_bucket(e, "warehouse");
}

#[tokio::test]
async fn head_in_a_missing_bucket_is_bucket_not_found() {
    // A HEAD response carries no error body, so the SDK sees only "NotFound"
    // on both the object and the bucket; the bucket probe tells them apart.
    let stub = stub_s3(|method, path| {
        assert_eq!(method, "HEAD", "unexpected request {method} {path}");
        (404, String::new())
    })
    .await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store.head("s3://warehouse/test.txt").await.unwrap_err();
    expected_bucket(e, "warehouse");
    assert!(
        stub.requests().contains(&"HEAD /warehouse/".to_string()),
        "head must probe the bucket: {:?}",
        stub.requests()
    );
}

#[tokio::test]
async fn head_of_a_missing_object_in_an_existing_bucket_is_none() {
    let stub = stub_s3(|method, path| match (method, path) {
        ("HEAD", "/warehouse/") => (200, String::new()),
        ("HEAD", "/warehouse/test.txt") => (404, String::new()),
        _ => (404, String::new()),
    })
    .await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    assert_eq!(store.head("s3://warehouse/test.txt").await.unwrap(), None);
}

#[tokio::test]
async fn copy_with_a_missing_source_bucket_names_the_source_bucket() {
    let stub = stub_s3(|method, path| match (method, path) {
        ("PUT", p) if p.starts_with("/dst-b/b.txt") => (404, NO_SUCH_BUCKET.to_string()),
        ("HEAD", "/src-b/") => (404, String::new()),
        ("HEAD", "/dst-b/") => (200, String::new()),
        _ => (404, NO_SUCH_BUCKET.to_string()),
    })
    .await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store
        .copy("s3://src-b/a.txt", "s3://dst-b/b.txt")
        .await
        .unwrap_err();
    expected_bucket(e, "src-b");
    assert!(
        stub.requests()
            .iter()
            .any(|r| r.starts_with("PUT /dst-b/b.txt")),
        "copy must go to the destination bucket from the URI: {:?}",
        stub.requests()
    );
}

#[tokio::test]
async fn copy_with_a_missing_destination_bucket_names_the_destination_bucket() {
    let stub = stub_s3(|method, path| match (method, path) {
        ("PUT", p) if p.starts_with("/dst-b/b.txt") => (404, NO_SUCH_BUCKET.to_string()),
        ("HEAD", "/src-b/") => (200, String::new()),
        _ => (404, NO_SUCH_BUCKET.to_string()),
    })
    .await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    let e = store
        .copy("s3://src-b/a.txt", "s3://dst-b/b.txt")
        .await
        .unwrap_err();
    expected_bucket(e, "dst-b");
    assert!(
        stub.requests()
            .iter()
            .any(|r| r.starts_with("PUT /dst-b/b.txt")),
        "copy must go to the destination bucket from the URI: {:?}",
        stub.requests()
    );
}

#[tokio::test]
async fn copy_across_buckets_puts_to_the_destination_bucket() {
    const COPY_RESULT: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><CopyObjectResult><LastModified>2026-01-01T00:00:00.000Z</LastModified><ETag>\"abc\"</ETag></CopyObjectResult>";
    let stub = stub_s3(|method, path| match (method, path) {
        ("HEAD", "/src-b/") | ("HEAD", "/dst-b/") => (200, String::new()),
        ("PUT", p) if p.starts_with("/dst-b/b.txt") => (200, COPY_RESULT.to_string()),
        _ => (404, NO_SUCH_BUCKET.to_string()),
    })
    .await;
    let store = S3Store::new(&cfg(stub.endpoint.clone(), "warehouse"))
        .await
        .unwrap();
    store
        .copy("s3://src-b/a.txt", "s3://dst-b/b.txt")
        .await
        .unwrap();
    assert!(
        stub.requests()
            .iter()
            .any(|r| r.starts_with("PUT /dst-b/b.txt")),
        "copy must go to the destination bucket from the URI: {:?}",
        stub.requests()
    );
}
