//! S3 object storage (SeaweedFS locally) for image bytes.

use anyhow::{Context, Result};
use aws_sdk_s3::{
    Client,
    config::{
        BehaviorVersion, Credentials, Region, RequestChecksumCalculation,
        ResponseChecksumValidation,
    },
    error::SdkError,
    primitives::{ByteStream, ByteStreamError},
};
use bytes::Bytes;
use tokio::sync::mpsc;

use crate::config::S3Config;

/// Part of an object being read.
pub type Piece = Result<Bytes, ByteStreamError>;

#[derive(Clone, Debug)]
pub struct Storage {
    client: Client,
    bucket: String,
}

impl Storage {
    pub async fn new(cfg: &S3Config) -> Result<Self> {
        let creds = Credentials::new(
            cfg.access_key.clone(),
            cfg.secret_key.clone(),
            None,
            None,
            "storykeep-static",
        );
        let sdk_config = aws_config::defaults(BehaviorVersion::latest())
            .region(Region::new(cfg.region.clone()))
            .credentials_provider(creds)
            .endpoint_url(&cfg.endpoint)
            .load()
            .await;
        let s3_config = aws_sdk_s3::config::Builder::from(&sdk_config)
            .force_path_style(true)
            // S3-compatible stores don't all support the newer default checksums.
            .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
            .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
            .build();
        Ok(Self {
            client: Client::from_conf(s3_config),
            bucket: cfg.bucket.clone(),
        })
    }

    /// Creates the bucket if it doesn't exist yet.
    pub async fn ensure_bucket(&self) -> Result<()> {
        match self.client.head_bucket().bucket(&self.bucket).send().await {
            Ok(_) => return Ok(()),
            Err(SdkError::ServiceError(e)) if e.err().is_not_found() => {}
            Err(e) => {
                // Some S3 implementations answer HEAD with a bare 404 that the SDK can't
                // classify; fall through and try to create.
                tracing::debug!(error = ?e, "head_bucket failed, trying to create bucket");
            }
        }
        match self
            .client
            .create_bucket()
            .bucket(&self.bucket)
            .send()
            .await
        {
            Ok(_) => {
                tracing::info!(bucket = %self.bucket, "created S3 bucket");
                Ok(())
            }
            Err(SdkError::ServiceError(e))
                if e.err().is_bucket_already_owned_by_you()
                    || e.err().is_bucket_already_exists() =>
            {
                Ok(())
            }
            Err(e) => Err(e).with_context(|| format!("creating bucket {}", self.bucket)),
        }
    }

    pub async fn put(&self, key: &str, content_type: &str, data: Bytes) -> Result<()> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .body(ByteStream::from(data))
            .send()
            .await
            .with_context(|| format!("putting object {key}"))?;
        Ok(())
    }

    /// The object piece by piece as it arrives (a few in memory at a time), and its size.
    pub async fn get(&self, key: &str) -> Result<(Option<u64>, mpsc::Receiver<Piece>)> {
        let out = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .with_context(|| format!("getting object {key}"))?;
        let size = out.content_length().and_then(|n| n.try_into().ok());
        let (tx, rx) = mpsc::channel(4);
        let mut body = out.body;
        let key = key.to_owned();
        tokio::spawn(async move {
            while let Some(piece) = body.next().await {
                if let Err(e) = &piece {
                    tracing::warn!(error = ?e, key, "reading object failed");
                }
                // Nobody is listening any more: the browser went away.
                if tx.send(piece).await.is_err() {
                    break;
                }
            }
        });
        Ok((size, rx))
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .with_context(|| format!("deleting object {key}"))?;
        Ok(())
    }
}
