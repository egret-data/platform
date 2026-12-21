//! A real AWS SDK client against a local stub that answers S3 XML errors.
//! Proves a missing bucket is mapped to `StorageError::BucketNotFound`, while
//! another S3 error stays the generic `StorageError::S3`.
use egret_storage::{ObjectStore, S3Store, StorageConfig, StorageError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn stub_s3(
    status: &'static str,
    body: &'static str,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (format!("http://{addr}"), task)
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

#[tokio::test]
async fn put_into_a_missing_bucket_is_bucket_not_found() {
    let (endpoint, task) = stub_s3(
        "404 Not Found",
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist</Message><Resource>warehouse</Resource></Error>",
    )
    .await;
    let store = S3Store::new(&cfg(endpoint, "warehouse")).await.unwrap();
    let e = store
        .put("s3://warehouse/test.txt", b"hello".to_vec())
        .await
        .unwrap_err();
    task.abort();
    match e {
        StorageError::BucketNotFound(bucket) => assert_eq!(bucket, "warehouse"),
        other => panic!("expected BucketNotFound, got {other:?}"),
    }
    assert_eq!(
        StorageError::BucketNotFound("warehouse".into()).to_string(),
        "object store bucket 'warehouse' does not exist"
    );
}

#[tokio::test]
async fn another_s3_error_is_not_mistaken_for_a_missing_bucket() {
    let (endpoint, task) = stub_s3(
        "403 Forbidden",
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>",
    )
    .await;
    let store = S3Store::new(&cfg(endpoint, "warehouse")).await.unwrap();
    let e = store
        .put("s3://warehouse/test.txt", b"hello".to_vec())
        .await
        .unwrap_err();
    task.abort();
    match e {
        StorageError::S3(msg) => assert!(msg.contains("service error"), "{msg}"),
        other => panic!("expected generic S3 error, got {other:?}"),
    }
}
