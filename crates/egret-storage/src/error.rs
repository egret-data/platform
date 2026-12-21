#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("object not found: {0}")]
    NotFound(String),
    #[error("s3 error: {0}")]
    S3(String),
    #[error("object store bucket '{0}' does not exist")]
    BucketNotFound(String),
    #[error("signing error: {0}")]
    Signing(String),
    #[error("this object store does not implement {0}")]
    Unsupported(&'static str),
}

impl From<StorageError> for egret_core::Error {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::BucketNotFound(bucket) => egret_core::Error::DependencyUnavailable(
                format!("object store bucket '{bucket}' does not exist"),
            ),
            other => anyhow::Error::from(other).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_core::Error as CoreError;

    #[test]
    fn missing_bucket_names_the_bucket_without_leaking_endpoint_or_credentials() {
        let e = StorageError::BucketNotFound("warehouse".into());
        assert_eq!(
            e.to_string(),
            "object store bucket 'warehouse' does not exist"
        );
        let core = CoreError::from(e);
        assert!(matches!(core, CoreError::DependencyUnavailable(_)));
        assert_eq!(
            core.to_string(),
            "object store bucket 'warehouse' does not exist"
        );
        assert!(!core.to_string().contains("egretsecret"));
    }

    #[test]
    fn other_s3_errors_stay_generic_internal_errors() {
        let core = CoreError::from(StorageError::S3("service error".into()));
        assert!(matches!(core, CoreError::Internal(_)));
        assert_eq!(core.to_string(), "s3 error: service error");
    }
}
