use crate::{Listing, ObjectMeta, ObjectStore, StorageConfig, StorageError};
use async_trait::async_trait;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart, Delete, ObjectIdentifier};
use tokio::io::{AsyncRead, AsyncReadExt};

/// Reads until `buf` holds `PART_BYTES` or the body ends; returns whether the body ended.
async fn fill(
    body: &mut (dyn AsyncRead + Send + Unpin),
    buf: &mut Vec<u8>,
) -> std::io::Result<bool> {
    buf.clear();
    while buf.len() < crate::PART_BYTES {
        if body
            .take((crate::PART_BYTES - buf.len()) as u64)
            .read_buf(buf)
            .await?
            == 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Aborts a multipart upload when dropped while armed. A `put_stream` future dropped
/// mid-upload (client disconnect, task timeout) would otherwise leave the upload open:
/// billed, and invisible to `list_objects_v2`, so no orphan sweep could find it.
struct AbortOnDrop {
    client: aws_sdk_s3::Client,
    bucket: String,
    key: String,
    upload_id: String,
    armed: bool,
}

impl AbortOnDrop {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(bucket = %self.bucket, key = %self.key, "put_stream dropped outside a runtime; multipart upload left open");
            return;
        };
        let (client, bucket, key, upload_id) = (
            self.client.clone(),
            self.bucket.clone(),
            self.key.clone(),
            self.upload_id.clone(),
        );
        handle.spawn(async move {
            if let Err(e) = client
                .abort_multipart_upload()
                .bucket(&bucket)
                .key(&key)
                .upload_id(&upload_id)
                .send()
                .await
            {
                tracing::warn!(%bucket, %key, error = %aws_sdk_s3::error::DisplayErrorContext(e), "abort of a dropped multipart upload failed");
            }
        });
    }
}

/// CopyObject's `x-amz-copy-source`, `bucket/key`, percent-encoded: every
/// byte but the unreserved characters and `/` (W9b Task 8 fix round 1; a key
/// holding a space, `%`, `+`, `?` or a non-ASCII character was sent raw).
fn copy_source(bucket: &str, key: &str) -> String {
    let mut out = String::with_capacity(bucket.len() + key.len() + 1);
    for b in bucket
        .bytes()
        .chain(std::iter::once(b'/'))
        .chain(key.bytes())
    {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A HEAD that succeeds must say how long the object is; guessing 0 would read as empty.
fn head_size(uri: &str, content_length: Option<i64>) -> Result<u64, StorageError> {
    content_length
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| StorageError::S3(format!("{uri}: HEAD returned no valid Content-Length")))
}

fn is_no_such_bucket<E, R>(e: &aws_sdk_s3::error::SdkError<E, R>) -> bool
where
    E: aws_sdk_s3::error::ProvideErrorMetadata,
{
    aws_sdk_s3::error::ProvideErrorMetadata::code(e) == Some("NoSuchBucket")
}

/// A `HeadBucket` refusal that means the bucket is gone: a 404 without a body
/// is reported by the SDK as `NotFound`, and an XML body as `NoSuchBucket`.
fn is_missing_bucket_probe<E, R>(e: &aws_sdk_s3::error::SdkError<E, R>) -> bool
where
    E: aws_sdk_s3::error::ProvideErrorMetadata,
{
    matches!(
        aws_sdk_s3::error::ProvideErrorMetadata::code(e),
        Some("NotFound") | Some("NoSuchBucket")
    )
}

#[derive(Clone)]
pub struct S3Store {
    client: aws_sdk_s3::Client,
    /// The bucket this store is scoped to (from `StorageConfig::bucket`).
    bucket: String,
}

impl S3Store {
    pub async fn new(cfg: &StorageConfig) -> Result<Self, StorageError> {
        let creds = aws_credential_types::Credentials::new(
            cfg.access_key.clone(),
            cfg.secret_key.clone(),
            None,
            None,
            "egret-storage",
        );
        let mut loader = aws_config::defaults(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new(cfg.region.clone()))
            .credentials_provider(creds);
        if let Some(ep) = &cfg.endpoint {
            loader = loader.endpoint_url(ep.clone());
        }
        let shared = loader.load().await;
        let mut b = aws_sdk_s3::config::Builder::from(&shared);
        if cfg.path_style {
            b = b.force_path_style(true);
        }
        Ok(Self {
            client: aws_sdk_s3::Client::from_conf(b.build()),
            bucket: cfg.bucket.clone(),
        })
    }

    /// Whether a `HeadBucket` says the bucket is missing.
    async fn bucket_missing(&self, bucket: &str) -> bool {
        match self.client.head_bucket().bucket(bucket).send().await {
            Ok(_) => false,
            Err(e) => is_missing_bucket_probe(&e),
        }
    }

    /// Split `s3://bucket/key` → (bucket, key).
    fn split(uri: &str) -> Result<(String, String), StorageError> {
        let rest = uri
            .strip_prefix("s3://")
            .ok_or_else(|| StorageError::S3(format!("not an s3 uri: {uri}")))?;
        let (bucket, key) = rest
            .split_once('/')
            .ok_or_else(|| StorageError::S3(format!("missing key: {uri}")))?;
        Ok((bucket.to_string(), key.to_string()))
    }

    /// Uploads `first` and the rest of `body` as parts of one multipart upload.
    /// The caller aborts the upload when this errors.
    async fn upload_parts(
        &self,
        uri: &str,
        bucket: &str,
        key: &str,
        upload_id: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
        buf: &mut Vec<u8>,
    ) -> Result<u64, StorageError> {
        let err = |e: &dyn std::fmt::Display| StorageError::S3(format!("{uri}: {e}"));
        let mut ended = false;
        let mut parts = Vec::new();
        let mut total = 0u64;
        loop {
            if !buf.is_empty() {
                let number = parts.len() as i32 + 1;
                total += buf.len() as u64;
                let out = self
                    .client
                    .upload_part()
                    .bucket(bucket)
                    .key(key)
                    .upload_id(upload_id)
                    .part_number(number)
                    .body(aws_sdk_s3::primitives::ByteStream::from(std::mem::replace(
                        buf,
                        Vec::with_capacity(crate::PART_BYTES),
                    )))
                    .send()
                    .await
                    .map_err(|e| {
                        if is_no_such_bucket(&e) {
                            StorageError::BucketNotFound(bucket.to_string())
                        } else {
                            err(&aws_sdk_s3::error::DisplayErrorContext(e))
                        }
                    })?;
                parts.push(
                    CompletedPart::builder()
                        .part_number(number)
                        .set_e_tag(out.e_tag().map(str::to_string))
                        .build(),
                );
            }
            if ended {
                break;
            }
            ended = fill(body, buf).await.map_err(|e| err(&e))?;
        }
        self.client
            .complete_multipart_upload()
            .bucket(bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(
                CompletedMultipartUpload::builder()
                    .set_parts(Some(parts))
                    .build(),
            )
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(bucket.to_string())
                } else {
                    err(&aws_sdk_s3::error::DisplayErrorContext(e))
                }
            })?;
        Ok(total)
    }
}

#[async_trait]
impl ObjectStore for S3Store {
    async fn put(&self, uri: &str, bytes: Vec<u8>) -> Result<(), StorageError> {
        let (bucket, key) = Self::split(uri)?;
        self.client
            .put_object()
            .bucket(bucket.clone())
            .key(key)
            .body(aws_sdk_s3::primitives::ByteStream::from(bytes))
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(bucket.clone())
                } else {
                    StorageError::S3(e.to_string())
                }
            })?;
        Ok(())
    }

    async fn get(&self, uri: &str) -> Result<Vec<u8>, StorageError> {
        let (bucket, key) = Self::split(uri)?;
        let out = self
            .client
            .get_object()
            .bucket(bucket.clone())
            .key(key)
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    return StorageError::BucketNotFound(bucket.clone());
                }
                if let aws_sdk_s3::error::SdkError::ServiceError(se) = &e {
                    if se.err().is_no_such_key() {
                        return StorageError::NotFound(uri.to_string());
                    }
                }
                StorageError::S3(e.to_string())
            })?;
        let data = out
            .body
            .collect()
            .await
            .map_err(|e| StorageError::S3(e.to_string()))?;
        Ok(data.to_vec())
    }

    async fn delete(&self, uri: &str) -> Result<(), StorageError> {
        let (bucket, key) = Self::split(uri)?;
        self.client
            .delete_object()
            .bucket(bucket.clone())
            .key(key)
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(bucket.clone())
                } else {
                    StorageError::S3(e.to_string())
                }
            })?;
        Ok(())
    }

    async fn copy(&self, src: &str, dst: &str) -> Result<(), StorageError> {
        let (src_bucket, src_key) = Self::split(src)?;
        let (dst_bucket, dst_key) = Self::split(dst)?;
        // `copy_source` is `bucket/key`, URL-encoded (S3's CopyObject reads it
        // percent-decoded). The bucket comes from each URI.
        let result = self
            .client
            .copy_object()
            .bucket(&dst_bucket)
            .copy_source(copy_source(&src_bucket, &src_key))
            .key(dst_key)
            .send()
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(e) => {
                if is_no_such_bucket(&e) {
                    // NoSuchBucket does not say which side of the copy is
                    // missing; the destination is the one addressed by the
                    // request, so only the source needs a probe.
                    let missing = if self.bucket_missing(&src_bucket).await {
                        src_bucket
                    } else {
                        dst_bucket
                    };
                    return Err(StorageError::BucketNotFound(missing));
                }
                // `CopyObjectError` has no modeled "no such key" variant the way
                // `GetObjectError` does (confirmed against the vendored
                // aws-sdk-s3 source: its only modeled variant is
                // `ObjectNotInActiveTierError`) -- a missing source key falls
                // into `CopyObjectError::Unhandled`, so `is_no_such_key()` does
                // not exist here to call. S3 still reports the same error CODE
                // ("NoSuchKey") on the wire regardless of whether the SDK has a
                // typed variant for it, so check that instead via
                // `ProvideErrorMetadata`, which `Unhandled` still carries.
                if let aws_sdk_s3::error::SdkError::ServiceError(se) = &e {
                    if aws_sdk_s3::error::ProvideErrorMetadata::code(se.err()) == Some("NoSuchKey")
                    {
                        return Err(StorageError::NotFound(src.to_string()));
                    }
                }
                Err(StorageError::S3(e.to_string()))
            }
        }
    }

    async fn list(&self, prefix: &str, delimiter: Option<&str>) -> Result<Listing, StorageError> {
        let mut folders: Vec<String> = Vec::new();
        let mut objects: Vec<ObjectMeta> = Vec::new();
        let mut continuation: Option<String> = None;

        loop {
            let mut req = self
                .client
                .list_objects_v2()
                .bucket(&self.bucket)
                .prefix(prefix);

            if let Some(d) = delimiter {
                req = req.delimiter(d);
            }
            if let Some(ref token) = continuation {
                req = req.continuation_token(token);
            }

            let resp = req.send().await.map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(self.bucket.clone())
                } else {
                    StorageError::S3(e.to_string())
                }
            })?;

            for cp in resp.common_prefixes() {
                if let Some(p) = cp.prefix() {
                    folders.push(p.to_string());
                }
            }

            for obj in resp.contents() {
                objects.push(ObjectMeta {
                    key: obj.key().unwrap_or_default().to_string(),
                    size: obj.size().unwrap_or(0),
                    last_modified: obj.last_modified().map(|t| t.to_string()),
                });
            }

            if resp.is_truncated().unwrap_or(false) {
                continuation = resp.next_continuation_token().map(str::to_string);
            } else {
                break;
            }
        }

        Ok(Listing { folders, objects })
    }

    async fn put_stream(
        &self,
        uri: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
        _size_hint: Option<u64>,
    ) -> Result<u64, StorageError> {
        let (bucket, key) = Self::split(uri)?;
        let err = |e: &dyn std::fmt::Display| StorageError::S3(format!("{uri}: {e}"));
        let mut buf = Vec::with_capacity(crate::PART_BYTES);
        let ended = fill(body, &mut buf).await.map_err(|e| err(&e))?;
        if ended {
            let n = buf.len() as u64;
            self.client
                .put_object()
                .bucket(bucket.clone())
                .key(key)
                .body(aws_sdk_s3::primitives::ByteStream::from(buf))
                .send()
                .await
                .map_err(|e| {
                    if is_no_such_bucket(&e) {
                        StorageError::BucketNotFound(bucket.clone())
                    } else {
                        err(&aws_sdk_s3::error::DisplayErrorContext(e))
                    }
                })?;
            return Ok(n);
        }
        let created = self
            .client
            .create_multipart_upload()
            .bucket(&bucket)
            .key(&key)
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(bucket.clone())
                } else {
                    err(&aws_sdk_s3::error::DisplayErrorContext(e))
                }
            })?;
        let upload_id = created
            .upload_id()
            .ok_or_else(|| err(&"no upload id returned"))?
            .to_string();
        let mut guard = AbortOnDrop {
            client: self.client.clone(),
            bucket: bucket.clone(),
            key: key.clone(),
            upload_id: upload_id.clone(),
            armed: true,
        };
        match self
            .upload_parts(uri, &bucket, &key, &upload_id, body, &mut buf)
            .await
        {
            Ok(n) => {
                guard.disarm();
                Ok(n)
            }
            Err(e) => {
                guard.disarm();
                if let Err(abort) = self
                    .client
                    .abort_multipart_upload()
                    .bucket(&bucket)
                    .key(&key)
                    .upload_id(&upload_id)
                    .send()
                    .await
                {
                    tracing::warn!(%uri, error = %aws_sdk_s3::error::DisplayErrorContext(abort), "abort_multipart_upload failed");
                }
                Err(e)
            }
        }
    }

    async fn get_stream(
        &self,
        uri: &str,
    ) -> Result<Box<dyn tokio::io::AsyncBufRead + Send + Unpin>, StorageError> {
        let (bucket, key) = Self::split(uri)?;
        let out = self
            .client
            .get_object()
            .bucket(bucket.clone())
            .key(key)
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    return StorageError::BucketNotFound(bucket.clone());
                }
                if let aws_sdk_s3::error::SdkError::ServiceError(se) = &e {
                    if se.err().is_no_such_key() {
                        return StorageError::NotFound(uri.to_string());
                    }
                }
                StorageError::S3(format!(
                    "{uri}: {}",
                    aws_sdk_s3::error::DisplayErrorContext(e)
                ))
            })?;
        Ok(Box::new(out.body.into_async_read()))
    }

    async fn list_first(
        &self,
        prefix: &str,
        max_keys: u16,
    ) -> Result<Vec<ObjectMeta>, StorageError> {
        let resp = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .max_keys(i32::from(max_keys))
            .send()
            .await
            .map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(self.bucket.clone())
                } else {
                    StorageError::S3(e.to_string())
                }
            })?;
        Ok(resp
            .contents()
            .iter()
            .take(usize::from(max_keys))
            .map(|obj| ObjectMeta {
                key: obj.key().unwrap_or_default().to_string(),
                size: obj.size().unwrap_or(0),
                last_modified: obj.last_modified().map(|t| t.to_string()),
            })
            .collect())
    }

    async fn head(&self, uri: &str) -> Result<Option<u64>, StorageError> {
        let (bucket, key) = Self::split(uri)?;
        match self
            .client
            .head_object()
            .bucket(bucket.clone())
            .key(key)
            .send()
            .await
        {
            Ok(out) => head_size(uri, out.content_length()).map(Some),
            Err(e) if is_no_such_bucket(&e) => Err(StorageError::BucketNotFound(bucket)),
            // A HEAD 404 carries no error body, so S3 does not say whether the
            // bucket or only the key is missing: probe the bucket to tell them apart.
            Err(aws_sdk_s3::error::SdkError::ServiceError(se)) if se.err().is_not_found() => {
                match self
                    .client
                    .head_bucket()
                    .bucket(bucket.clone())
                    .send()
                    .await
                {
                    Ok(_) => Ok(None),
                    Err(he) if is_missing_bucket_probe(&he) => {
                        Err(StorageError::BucketNotFound(bucket))
                    }
                    Err(he) => Err(StorageError::S3(format!(
                        "{uri}: {}",
                        aws_sdk_s3::error::DisplayErrorContext(he)
                    ))),
                }
            }
            Err(e) => Err(StorageError::S3(format!(
                "{uri}: {}",
                aws_sdk_s3::error::DisplayErrorContext(e)
            ))),
        }
    }

    async fn delete_prefix(&self, uri: &str) -> Result<u64, StorageError> {
        crate::check_delete_prefix(uri)?;
        let (bucket, prefix) = Self::split(uri)?;
        let err = |e: &dyn std::fmt::Display| StorageError::S3(format!("{uri}: {e}"));
        let mut deleted = 0u64;
        let mut continuation: Option<String> = None;
        loop {
            let mut req = self
                .client
                .list_objects_v2()
                .bucket(&bucket)
                .prefix(&prefix);
            if let Some(token) = &continuation {
                req = req.continuation_token(token);
            }
            let page = req.send().await.map_err(|e| {
                if is_no_such_bucket(&e) {
                    StorageError::BucketNotFound(bucket.clone())
                } else {
                    err(&aws_sdk_s3::error::DisplayErrorContext(e))
                }
            })?;
            let ids = page
                .contents()
                .iter()
                .filter_map(|o| o.key())
                .map(|k| ObjectIdentifier::builder().key(k).build())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| err(&e))?;
            for batch in ids.chunks(1000) {
                let out = self
                    .client
                    .delete_objects()
                    .bucket(&bucket)
                    .delete(
                        Delete::builder()
                            .set_objects(Some(batch.to_vec()))
                            .quiet(true)
                            .build()
                            .map_err(|e| err(&e))?,
                    )
                    .send()
                    .await
                    .map_err(|e| {
                        if is_no_such_bucket(&e) {
                            StorageError::BucketNotFound(bucket.clone())
                        } else {
                            err(&aws_sdk_s3::error::DisplayErrorContext(e))
                        }
                    })?;
                if let Some(first) = out.errors().first() {
                    return Err(err(&format!(
                        "delete of {} failed: {}",
                        first.key().unwrap_or("?"),
                        first.message().unwrap_or("no message")
                    )));
                }
                deleted += batch.len() as u64;
            }
            match page.next_continuation_token() {
                Some(t) if page.is_truncated().unwrap_or(false) => {
                    continuation = Some(t.to_string())
                }
                _ => break,
            }
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_source_is_percent_encoded_except_unreserved_characters_and_slashes() {
        assert_eq!(
            copy_source("b", "workflow/ws/_nsfiles_staging/0a-Z.~_"),
            "b/workflow/ws/_nsfiles_staging/0a-Z.~_"
        );
        assert_eq!(copy_source("b", "a b/%+?#é"), "b/a%20b/%25%2B%3F%23%C3%A9");
        // W9b Task 8 re-review m-3: `[`, `]` and `*`, which some encoders
        // leave raw; multi-byte UTF-8 (Vietnamese, CJK, an emoji); and an
        // already-encoded `%2F`, which must stay a literal `%2F` in the key
        // (`%252F`), never become a `/`.
        assert_eq!(copy_source("b", "x[1]*.txt"), "b/x%5B1%5D%2A.txt");
        assert_eq!(
            copy_source("b", "dữ liệu/日本😀"),
            "b/d%E1%BB%AF%20li%E1%BB%87u/%E6%97%A5%E6%9C%AC%F0%9F%98%80"
        );
        assert_eq!(copy_source("b", "a%2Fb/c"), "b/a%252Fb/c");
    }

    #[test]
    fn a_head_without_content_length_is_an_error_naming_the_uri() {
        assert_eq!(head_size("s3://b/k", Some(7)).unwrap(), 7);
        assert_eq!(head_size("s3://b/k", Some(0)).unwrap(), 0);
        let e = head_size("s3://b/k", None).unwrap_err().to_string();
        assert!(e.contains("s3://b/k"), "{e}");
        assert!(head_size("s3://b/k", Some(-1)).is_err());
    }
}
