//! rust-s3 owns the request path, signing, and headers. Its native client
//! remains in use on standalone servers. In the app, dispatch the same signed
//! request on a typed in-process connection to the configured bucket origin.
use super::app::{self, Permit, Transport};
use rchat_netguard::{Destination, OperatorServices};
use reqwest::{Method, Request, Response};
use s3::{
    Bucket,
    command::Command,
    error::S3Error,
    request::{Request as _, ResponseDataStream, tokio_backend::ReqwestRequest},
};
use std::{io, time::Duration};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use url::Url;

async fn request(
    bucket: &Bucket,
    path: &str,
    method: Method,
    command: Command<'_>,
) -> Result<Response, S3Error> {
    let service = Url::parse(&bucket.url())?;
    let dest = Destination::from_url(&service).ok_or(S3Error::HttpFail)?;
    let permit = OperatorServices::parse(Some(&service), None, &[])
        .and_then(|services| services.configured(&dest))
        .ok_or(S3Error::HttpFail)?;
    let signed = ReqwestRequest::new(bucket, path, command).await?;
    let mut request = Request::new(method, signed.url()?);
    *request.headers_mut() = signed.headers().await?;
    *request.body_mut() = Some(signed.request_body()?.into());
    let transport = Transport::new(
        Permit::Single(permit),
        bucket.request_timeout.unwrap_or(Duration::from_secs(60)),
        Duration::from_secs(15),
        false,
    )
    .ok_or(S3Error::HttpFail)?;
    let response = transport
        .send_stream(request, bucket.request_timeout.is_some())
        .await
        .map_err(io::Error::other)?;
    if !response.status().is_success() {
        return Err(S3Error::HttpFailWithBody(
            response.status().as_u16(),
            String::new(),
        ));
    }
    Ok(response)
}

pub(crate) trait Storage {
    async fn read_object(&self, key: String) -> Result<Vec<u8>, S3Error>;
    async fn upload_object(
        &self,
        key: String,
        content: &[u8],
        content_type: &str,
    ) -> Result<(), S3Error>;
    async fn remove_object(&self, key: impl AsRef<str>) -> Result<(), S3Error>;
    async fn stream_object(&self, key: impl AsRef<str>) -> Result<ResponseDataStream, S3Error>;
    async fn stream_range(
        &self,
        key: String,
        start: u64,
        end: u64,
        writer: &mut (impl AsyncWrite + Send + Unpin),
    ) -> Result<u16, S3Error>;
}

impl Storage for Bucket {
    async fn read_object(&self, key: String) -> Result<Vec<u8>, S3Error> {
        if !app::installed() {
            return self.get_object(key).await.map(|data| data.to_vec());
        }
        let response = request(self, &key, Method::GET, Command::GetObject).await?;
        Ok(response.bytes().await.map_err(io::Error::other)?.to_vec())
    }

    async fn upload_object(
        &self,
        key: String,
        content: &[u8],
        content_type: &str,
    ) -> Result<(), S3Error> {
        if !app::installed() {
            return self
                .put_object_with_content_type(key, content, content_type)
                .await
                .map(|_| ());
        }
        let command = Command::PutObject {
            content,
            content_type,
            custom_headers: None,
            multipart: None,
        };
        request(self, &key, Method::PUT, command).await?;
        Ok(())
    }

    async fn remove_object(&self, key: impl AsRef<str>) -> Result<(), S3Error> {
        if !app::installed() {
            return self.delete_object(key).await.map(|_| ());
        }
        request(self, key.as_ref(), Method::DELETE, Command::DeleteObject).await?;
        Ok(())
    }

    async fn stream_object(&self, key: impl AsRef<str>) -> Result<ResponseDataStream, S3Error> {
        if !app::installed() {
            return self.get_object_stream(key).await;
        }
        let response = request(self, key.as_ref(), Method::GET, Command::GetObject).await?;
        let status_code = response.status().as_u16();
        let bytes = Box::pin(futures_util::stream::try_unfold(
            response,
            async |mut response| {
                let next = response.chunk().await.map_err(io::Error::other)?;
                Ok(next.map(|chunk| (chunk, response)))
            },
        ));
        Ok(ResponseDataStream { bytes, status_code })
    }

    async fn stream_range(
        &self,
        key: String,
        start: u64,
        end: u64,
        writer: &mut (impl AsyncWrite + Send + Unpin),
    ) -> Result<u16, S3Error> {
        if !app::installed() {
            return self
                .get_object_range_to_writer(key, start, Some(end), writer)
                .await;
        }
        let command = Command::GetObjectRange {
            start,
            end: Some(end),
        };
        let mut response = request(self, &key, Method::GET, command).await?;
        if response.status() != 206 {
            return Err(S3Error::HttpFail);
        }
        while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
            writer.write_all(&chunk).await?;
        }
        Ok(206)
    }
}
