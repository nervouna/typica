use crate::config::SyncClientConfig;
use crate::error::SyncError;
use crate::types::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiIndexStatusResponse, AiReindexResponse,
    BlobRangeChunk, ByteRange, CommitBlobRequest, CommitBlobResponse, ContentRange, DownloadedBlob,
    MultipartAbortResponse, MultipartCompletePart, MultipartCompleteRequest,
    MultipartCompleteResponse, MultipartCreateRequest, MultipartCreateResponse,
    MultipartPartResponse, PresignBlobRequest, PresignBlobResponse, RemoteSearchRequest,
    RemoteSearchResponse, RemoteVaultParams, RemoteVaultSetupRequest, RemoteVaultSetupResponse,
    UploadBlobResponse, UploadBlobResult, UploadThumbnailResponse,
};
use reqwest::Method;
use reqwest::header::{AUTHORIZATION, CONTENT_RANGE, CONTENT_TYPE, ETAG, RANGE, RETRY_AFTER};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::{Arc, RwLock};
use typica_model::{
    BlobMeta, ConfigEntry, ModelError, PushMutation, SyncDeltaResponse, SyncPushRequest,
    SyncPushResponse,
};
use typica_storage::{BlobCache, GraphSnapshot, Storage};
use url::Url;

pub const DEFAULT_MULTIPART_THRESHOLD_BYTES: u64 = 20 * 1024 * 1024;
pub const DEFAULT_MULTIPART_PART_SIZE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_MULTIPART_PARTS: usize = 10_000;

enum MultipartUploadOutcome {
    ExistingBlob(BlobMeta),
    AlreadyStagedInR2,
    Completed,
}

#[derive(Clone)]
pub struct SyncHttpClient {
    http: reqwest::Client,
    base_url: Url,
    bearer_token: Arc<RwLock<Option<String>>>,
}

impl SyncHttpClient {
    pub fn new(config: SyncClientConfig) -> Result<Self, SyncError> {
        let mut normalized = config.base_url.trim().to_owned();
        if !normalized.ends_with('/') {
            normalized.push('/');
        }
        let base_url = Url::parse(&normalized)?;
        let http = reqwest::Client::builder()
            .timeout(config.request_timeout)
            .connect_timeout(config.connect_timeout)
            .build()?;
        Ok(Self {
            http,
            base_url,
            bearer_token: Arc::new(RwLock::new(config.bearer_token)),
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub fn bearer_token(&self) -> Option<String> {
        self.bearer_token.read().ok().and_then(|g| g.clone())
    }

    pub fn set_bearer_token(&self, token: Option<String>) {
        if let Ok(mut guard) = self.bearer_token.write() {
            *guard = token;
        }
    }

    pub fn ws_url(&self) -> Result<Url, SyncError> {
        let mut url = self.endpoint_url("v1/sync/ws")?;
        let next_scheme = match url.scheme() {
            "http" | "ws" => "ws",
            "https" | "wss" => "wss",
            other => {
                return Err(SyncError::InvalidResponse(format!(
                    "unsupported URL scheme for websocket: {other}"
                )));
            }
        };
        url.set_scheme(next_scheme).map_err(|_| {
            SyncError::InvalidResponse("failed to switch scheme for websocket URL".to_owned())
        })?;
        Ok(url)
    }

    pub async fn fetch_delta(
        &self,
        since_seq: u64,
        limit: usize,
        folder_id: Option<&str>,
    ) -> Result<SyncDeltaResponse, SyncError> {
        let mut url = self.endpoint_url("v1/sync/delta")?;
        let clamped_limit = limit.clamp(1, 500);
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("since_seq", &since_seq.to_string());
            pairs.append_pair("limit", &clamped_limit.to_string());
            if let Some(fid) = folder_id.map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("folder_id", fid);
            }
        }
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<SyncDeltaResponse>().await?)
    }

    pub async fn push_mutations(
        &self,
        mutations: &[PushMutation],
    ) -> Result<SyncPushResponse, SyncError> {
        let url = self.endpoint_url("v1/sync/push")?;
        let payload = SyncPushRequest {
            mutations: mutations.to_vec(),
        };
        let resp = self
            .request_builder(Method::POST, url, true)
            .json(&payload)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<SyncPushResponse>().await?)
    }

    pub async fn presign_blob(
        &self,
        request: &PresignBlobRequest,
    ) -> Result<PresignBlobResponse, SyncError> {
        validate_sha256(&request.sha256)?;
        let url = self.endpoint_url("v1/blobs/presign")?;
        let resp = self
            .request_builder(Method::POST, url, true)
            .json(request)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<PresignBlobResponse>().await?)
    }

    pub async fn upload_blob_to_url(
        &self,
        upload_url: &str,
        method: Option<&str>,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<Option<UploadBlobResponse>, SyncError> {
        let target = self.base_url.join(upload_url)?;
        let attach_auth = self.same_origin(&target);
        let http_method = match method.unwrap_or("PUT").trim().to_ascii_uppercase().as_str() {
            "PUT" => Method::PUT,
            "POST" => Method::POST,
            other => {
                return Err(SyncError::InvalidResponse(format!(
                    "unsupported blob upload HTTP method: {other}"
                )));
            }
        };
        let resp = self
            .request_builder(http_method, target, attach_auth)
            .header(CONTENT_TYPE, mime_type)
            .body(bytes.to_vec())
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        let body = ok_resp.bytes().await?;
        if body.is_empty() {
            return Ok(None);
        }
        let parsed = serde_json::from_slice::<UploadBlobResponse>(&body)?;
        Ok(Some(parsed))
    }

    pub async fn commit_blob(
        &self,
        request: &CommitBlobRequest,
    ) -> Result<CommitBlobResponse, SyncError> {
        self.commit_blob_at("/v1/blobs/commit", request).await
    }

    async fn commit_blob_at(
        &self,
        commit_path: &str,
        request: &CommitBlobRequest,
    ) -> Result<CommitBlobResponse, SyncError> {
        validate_sha256(&request.sha256)?;
        let commit_url = self.base_url.join(commit_path)?;
        let attach_auth = self.same_origin(&commit_url);
        let resp = self
            .request_builder(Method::POST, commit_url, attach_auth)
            .json(request)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<CommitBlobResponse>().await?)
    }

    pub async fn create_multipart_upload(
        &self,
        request: &MultipartCreateRequest,
    ) -> Result<MultipartCreateResponse, SyncError> {
        self.create_multipart_upload_at("/v1/blobs/multipart/create", request)
            .await
    }

    async fn create_multipart_upload_at(
        &self,
        create_path: &str,
        request: &MultipartCreateRequest,
    ) -> Result<MultipartCreateResponse, SyncError> {
        validate_sha256(&request.sha256)?;
        let url = self.base_url.join(create_path)?;
        let attach_auth = self.same_origin(&url);
        let resp = self
            .request_builder(Method::POST, url, attach_auth)
            .json(request)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<MultipartCreateResponse>().await?)
    }

    pub async fn upload_multipart_part(
        &self,
        upload_id: &str,
        part_number: u32,
        sha256: &str,
        bytes: &[u8],
    ) -> Result<MultipartPartResponse, SyncError> {
        let trimmed_id = validate_upload_id(upload_id)?;
        if !(1..=MAX_MULTIPART_PARTS as u32).contains(&part_number) {
            return Err(SyncError::InvalidResponse(format!(
                "multipart part_number out of range: {part_number}"
            )));
        }
        validate_sha256(sha256)?;
        let mut url = self.multipart_upload_url(trimmed_id, &["part", &part_number.to_string()])?;
        url.query_pairs_mut().append_pair("sha256", sha256);
        let resp = self
            .request_builder(Method::PUT, url, true)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        let part = ok_resp.json::<MultipartPartResponse>().await?;
        if part.etag.trim().is_empty() {
            return Err(SyncError::InvalidResponse(
                "multipart part response missing etag".to_owned(),
            ));
        }
        if part.part_number != part_number {
            return Err(SyncError::InvalidResponse(format!(
                "multipart part_number mismatch: expected {part_number}, got {}",
                part.part_number
            )));
        }
        Ok(part)
    }

    pub async fn complete_multipart_upload(
        &self,
        upload_id: &str,
        request: &MultipartCompleteRequest,
    ) -> Result<MultipartCompleteResponse, SyncError> {
        let trimmed_id = validate_upload_id(upload_id)?;
        validate_sha256(&request.sha256)?;
        if request.parts.is_empty() {
            return Err(SyncError::InvalidResponse(
                "multipart complete requires at least one part".to_owned(),
            ));
        }
        let url = self.multipart_upload_url(trimmed_id, &["complete"])?;
        let resp = self
            .request_builder(Method::POST, url, true)
            .json(request)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<MultipartCompleteResponse>().await?)
    }

    pub async fn abort_multipart_upload(
        &self,
        upload_id: &str,
        sha256: &str,
    ) -> Result<MultipartAbortResponse, SyncError> {
        let trimmed_id = validate_upload_id(upload_id)?;
        validate_sha256(sha256)?;
        let mut url = self.multipart_upload_url(trimmed_id, &[])?;
        url.query_pairs_mut().append_pair("sha256", sha256);
        let resp = self
            .request_builder(Method::DELETE, url, true)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        let body = ok_resp.bytes().await?;
        if body.is_empty() {
            return Ok(MultipartAbortResponse {
                aborted: true,
                upload_id: trimmed_id.to_owned(),
                sha256: sha256.to_owned(),
                r2_key: None,
            });
        }
        Ok(serde_json::from_slice::<MultipartAbortResponse>(&body)?)
    }

    pub async fn upload_blob(
        &self,
        bytes: &[u8],
        mime_type: &str,
        is_encrypted: bool,
        thumb_r2_key: Option<&str>,
    ) -> Result<UploadBlobResult, SyncError> {
        let sha256 = sha256_hex(bytes);
        let byte_size = bytes.len() as u64;
        let presign = self
            .presign_blob(&PresignBlobRequest {
                sha256: sha256.clone(),
                mime_type: mime_type.to_owned(),
                byte_size,
                is_encrypted,
            })
            .await?;

        if presign.exists
            && let Some(blob) = presign.blob
        {
            return Ok(UploadBlobResult {
                blob,
                deduplicated: true,
                uploaded: false,
            });
        }

        let mut uploaded = false;
        if !presign.exists {
            let threshold_bytes = presign
                .multipart
                .as_ref()
                .and_then(|m| m.threshold_bytes)
                .unwrap_or(DEFAULT_MULTIPART_THRESHOLD_BYTES);
            let use_multipart = presign
                .upload_method
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("MULTIPART"))
                || (presign.upload_method.is_none()
                    && (presign.multipart.is_some() || byte_size > threshold_bytes))
                || (presign.upload_url.is_none() && byte_size > threshold_bytes);

            if use_multipart {
                match self
                    .upload_blob_multipart(&presign, &sha256, mime_type, bytes)
                    .await?
                {
                    MultipartUploadOutcome::ExistingBlob(blob) => {
                        return Ok(UploadBlobResult {
                            blob,
                            deduplicated: true,
                            uploaded: false,
                        });
                    }
                    MultipartUploadOutcome::AlreadyStagedInR2 => {}
                    MultipartUploadOutcome::Completed => {
                        uploaded = true;
                    }
                }
            } else {
                let upload_url = presign.upload_url.as_deref().ok_or_else(|| {
                    SyncError::InvalidResponse("presign response missing upload_url".to_owned())
                })?;
                self.upload_blob_to_url(
                    upload_url,
                    presign.upload_method.as_deref(),
                    mime_type,
                    bytes,
                )
                .await?;
                uploaded = true;
            }
        }

        let commit_target = presign.commit_url.as_deref().unwrap_or("/v1/blobs/commit");
        let commit_req = CommitBlobRequest {
            sha256,
            mime_type: mime_type.to_owned(),
            byte_size: Some(byte_size),
            is_encrypted,
            thumb_r2_key: thumb_r2_key.map(ToOwned::to_owned),
        };
        let committed = self.commit_blob_at(commit_target, &commit_req).await?;

        Ok(UploadBlobResult {
            blob: committed.blob,
            deduplicated: committed.deduplicated,
            uploaded,
        })
    }

    async fn upload_blob_multipart(
        &self,
        presign: &PresignBlobResponse,
        sha256: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<MultipartUploadOutcome, SyncError> {
        let create_path = presign
            .multipart
            .as_ref()
            .and_then(|m| m.create_url.as_deref())
            .unwrap_or("/v1/blobs/multipart/create");
        let byte_size = bytes.len() as u64;
        let created = self
            .create_multipart_upload_at(
                create_path,
                &MultipartCreateRequest {
                    sha256: sha256.to_owned(),
                    mime_type: mime_type.to_owned(),
                    byte_size,
                },
            )
            .await?;

        if created.deduplicated || created.exists {
            if let Some(blob) = created.blob {
                return Ok(MultipartUploadOutcome::ExistingBlob(blob));
            }
            return Ok(MultipartUploadOutcome::AlreadyStagedInR2);
        }

        let upload_id = created
            .upload_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SyncError::InvalidResponse("multipart create response missing upload_id".to_owned())
            })?
            .to_owned();

        let part_size_u64 = presign
            .multipart
            .as_ref()
            .and_then(|m| m.part_size_bytes)
            .unwrap_or(DEFAULT_MULTIPART_PART_SIZE_BYTES);

        match self
            .upload_multipart_parts_and_complete(
                &upload_id,
                part_size_u64,
                sha256,
                mime_type,
                bytes,
            )
            .await
        {
            Ok(()) => Ok(MultipartUploadOutcome::Completed),
            Err(err) => {
                let _ = self.abort_multipart_upload(&upload_id, sha256).await;
                Err(err)
            }
        }
    }

    async fn upload_multipart_parts_and_complete(
        &self,
        upload_id: &str,
        part_size_u64: u64,
        sha256: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<(), SyncError> {
        if part_size_u64 == 0 {
            return Err(SyncError::InvalidResponse(
                "multipart part_size_bytes must be > 0".to_owned(),
            ));
        }
        let part_size = usize::try_from(part_size_u64).unwrap_or(usize::MAX);
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&bytes[..0]]
        } else {
            bytes.chunks(part_size).collect()
        };
        if chunks.len() > MAX_MULTIPART_PARTS {
            return Err(SyncError::InvalidResponse(format!(
                "multipart upload requires {} parts, exceeding max {}",
                chunks.len(),
                MAX_MULTIPART_PARTS
            )));
        }

        let mut parts = Vec::with_capacity(chunks.len());
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let part_number = (idx + 1) as u32;
            let uploaded_part = self
                .upload_multipart_part(upload_id, part_number, sha256, chunk)
                .await?;
            parts.push(MultipartCompletePart {
                part_number: uploaded_part.part_number,
                etag: uploaded_part.etag,
            });
        }

        let completed = self
            .complete_multipart_upload(
                upload_id,
                &MultipartCompleteRequest {
                    sha256: sha256.to_owned(),
                    parts,
                    mime_type: Some(mime_type.to_owned()),
                    byte_size: Some(bytes.len() as u64),
                },
            )
            .await?;

        if completed.sha256 != sha256 {
            return Err(SyncError::Sha256Mismatch {
                expected: sha256.to_owned(),
                actual: completed.sha256,
            });
        }
        if completed.byte_size != bytes.len() as u64 {
            return Err(SyncError::InvalidResponse(format!(
                "multipart complete byte_size mismatch: expected {}, got {}",
                bytes.len(),
                completed.byte_size
            )));
        }
        Ok(())
    }

    pub async fn upload_blob_thumbnail(
        &self,
        sha256: &str,
        bytes: &[u8],
        mime_type: &str,
    ) -> Result<UploadThumbnailResponse, SyncError> {
        validate_sha256(sha256)?;
        if bytes.is_empty() {
            return Err(SyncError::InvalidResponse(
                "thumbnail payload must not be empty".to_owned(),
            ));
        }
        let resolved_mime = {
            let trimmed = mime_type.trim();
            if trimmed.is_empty() {
                "image/webp"
            } else {
                trimmed
            }
        };
        let url = self.endpoint_url(&format!("v1/blobs/thumb/{sha256}"))?;
        let resp = self
            .request_builder(Method::PUT, url, true)
            .header(CONTENT_TYPE, resolved_mime)
            .body(bytes.to_vec())
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        let parsed = ok_resp.json::<UploadThumbnailResponse>().await?;
        if parsed.sha256 != sha256 {
            return Err(SyncError::Sha256Mismatch {
                expected: sha256.to_owned(),
                actual: parsed.sha256,
            });
        }
        if parsed.thumb_r2_key.trim().is_empty() {
            return Err(SyncError::InvalidResponse(
                "upload thumbnail response missing thumb_r2_key".to_owned(),
            ));
        }
        Ok(parsed)
    }

    pub async fn fetch_blob_thumbnail(
        &self,
        sha256: &str,
    ) -> Result<Option<DownloadedBlob>, SyncError> {
        validate_sha256(sha256)?;
        let url = self.endpoint_url(&format!("v1/blobs/{sha256}/thumb"))?;
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let ok_resp = ensure_success(resp).await?;
        let downloaded = parse_downloaded_blob(sha256, ok_resp, "image/webp").await?;
        Ok(Some(downloaded))
    }

    pub async fn download_blob(&self, sha256: &str) -> Result<DownloadedBlob, SyncError> {
        validate_sha256(sha256)?;
        let url = self.endpoint_url(&format!("v1/blobs/{sha256}"))?;
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        let ok_resp = ensure_success(resp).await?;
        let downloaded = parse_downloaded_blob(sha256, ok_resp, "application/octet-stream").await?;

        let actual = sha256_hex(&downloaded.bytes);
        if actual != sha256 {
            return Err(SyncError::Sha256Mismatch {
                expected: sha256.to_owned(),
                actual,
            });
        }

        Ok(downloaded)
    }

    pub async fn download_blob_range(
        &self,
        sha256: &str,
        range: ByteRange,
    ) -> Result<BlobRangeChunk, SyncError> {
        validate_sha256(sha256)?;
        let range_header = range.to_header_value()?;
        let url = self.endpoint_url(&format!("v1/blobs/{sha256}"))?;
        let resp = self
            .request_builder(Method::GET, url, true)
            .header(RANGE, range_header)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;

        let status = ok_resp.status().as_u16();
        let headers = ok_resp.headers().clone();
        let content_type = header_str(&headers, CONTENT_TYPE)
            .unwrap_or("application/octet-stream")
            .to_owned();
        let etag = header_str(&headers, ETAG).map(ToOwned::to_owned);
        let content_range = match header_str(&headers, CONTENT_RANGE) {
            Some(raw) => Some(ContentRange::parse(raw)?),
            None => None,
        };
        let bytes = ok_resp.bytes().await?.to_vec();
        let total_size = content_range
            .and_then(|cr| cr.total_size)
            .or_else(|| (status == 200).then_some(bytes.len() as u64));

        Ok(BlobRangeChunk {
            sha256: sha256.to_owned(),
            bytes,
            status,
            content_range,
            total_size,
            content_type,
            etag,
        })
    }

    pub async fn download_blob_chunked(
        &self,
        sha256: &str,
        chunk_size: u64,
    ) -> Result<DownloadedBlob, SyncError> {
        validate_sha256(sha256)?;
        if chunk_size == 0 {
            return Err(SyncError::InvalidRange("chunk_size must be > 0".to_owned()));
        }

        let mut assembled = Vec::new();
        let mut offset = 0u64;
        let mut content_type = "application/octet-stream".to_owned();
        let mut etag = None;
        let mut accept_ranges = false;

        loop {
            let range = ByteRange::Inclusive {
                start: offset,
                end: offset.saturating_add(chunk_size - 1),
            };
            let chunk = match self.download_blob_range(sha256, range).await {
                Ok(chunk) => chunk,
                Err(SyncError::HttpStatus { status: 416, .. }) if offset == 0 => {
                    return self.download_blob(sha256).await;
                }
                Err(SyncError::HttpStatus { status: 416, .. }) => break,
                Err(err) => return Err(err),
            };

            if offset == 0 {
                content_type = chunk.content_type.clone();
                etag = chunk.etag.clone();
            }

            if chunk.status == 200 {
                assembled = chunk.bytes;
                break;
            }

            accept_ranges = true;
            if chunk.bytes.is_empty() {
                break;
            }
            assembled.extend_from_slice(&chunk.bytes);
            offset = assembled.len() as u64;

            if let Some(total) = chunk.total_size {
                if offset >= total {
                    break;
                }
            } else if (chunk.bytes.len() as u64) < chunk_size {
                break;
            }
        }

        let actual = sha256_hex(&assembled);
        if actual != sha256 {
            return Err(SyncError::Sha256Mismatch {
                expected: sha256.to_owned(),
                actual,
            });
        }

        Ok(DownloadedBlob {
            sha256: sha256.to_owned(),
            bytes: assembled,
            content_type,
            etag,
            accept_ranges,
        })
    }

    pub async fn download_blob_cached(
        &self,
        storage: &Storage,
        cache: &BlobCache,
        sha256: &str,
        pinned: bool,
        now_ms: i64,
    ) -> Result<Vec<u8>, SyncError> {
        validate_sha256(sha256)?;
        if let Some(cached) = cache.get(storage, sha256, now_ms)? {
            return Ok(cached);
        }
        let downloaded = self.download_blob(sha256).await?;
        if (downloaded.bytes.len() as u64) <= cache.max_bytes() {
            cache.put(storage, Some(sha256), &downloaded.bytes, pinned, now_ms)?;
        }
        Ok(downloaded.bytes)
    }

    pub async fn fetch_remote_graph(
        &self,
        folder_id: Option<&str>,
    ) -> Result<GraphSnapshot, SyncError> {
        let mut url = self.endpoint_url("v1/graph")?;
        if let Some(fid) = folder_id.map(str::trim).filter(|s| !s.is_empty()) {
            url.query_pairs_mut().append_pair("folder_id", fid);
        }
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<GraphSnapshot>().await?)
    }

    pub async fn remote_search(
        &self,
        request: &RemoteSearchRequest,
    ) -> Result<RemoteSearchResponse, SyncError> {
        let trimmed_query = request.query.trim();
        if trimmed_query.is_empty() {
            return Err(SyncError::InvalidRequest(
                "search query must not be empty".to_owned(),
            ));
        }
        let normalized_folder = request
            .folder_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let payload = RemoteSearchRequest {
            query: trimmed_query.to_owned(),
            mode: request.mode,
            folder_id: normalized_folder,
            kind: request.kind,
            tags: request.tags.clone(),
            limit: request.limit.clamp(1, 100),
            offset: request.offset,
        };
        let url = self.endpoint_url("v1/search")?;
        let resp = self
            .request_builder(Method::POST, url, true)
            .json(&payload)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<RemoteSearchResponse>().await?)
    }

    pub async fn get_ai_index_status(
        &self,
        item_id: &str,
    ) -> Result<AiIndexStatusResponse, SyncError> {
        let url = self.ai_reindex_url(item_id)?;
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<AiIndexStatusResponse>().await?)
    }

    pub async fn trigger_ai_reindex(&self, item_id: &str) -> Result<AiReindexResponse, SyncError> {
        let url = self.ai_reindex_url(item_id)?;
        let resp = self.request_builder(Method::POST, url, true).send().await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<AiReindexResponse>().await?)
    }

    pub async fn get_remote_config(&self, key: &str) -> Result<Option<ConfigEntry>, SyncError> {
        let trimmed = validate_config_key(key)?;
        let url = self.config_url(trimmed)?;
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let ok_resp = ensure_config_success(resp, trimmed, None).await?;
        Ok(Some(ok_resp.json::<ConfigEntry>().await?))
    }

    pub async fn put_remote_config(
        &self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
    ) -> Result<ConfigEntry, SyncError> {
        let trimmed = validate_config_key(key)?;
        let parsed_value: serde_json::Value = serde_json::from_str(value_json).map_err(|err| {
            SyncError::InvalidRequest(format!("invalid config JSON value: {err}"))
        })?;
        self.put_remote_config_value(trimmed, &parsed_value, base_revision)
            .await
    }

    pub async fn put_remote_config_value(
        &self,
        key: &str,
        value: &serde_json::Value,
        base_revision: Option<u64>,
    ) -> Result<ConfigEntry, SyncError> {
        let trimmed = validate_config_key(key)?;
        let url = self.config_url(trimmed)?;
        let payload = PutConfigRequest {
            value,
            base_revision,
        };
        let resp = self
            .request_builder(Method::PUT, url, true)
            .json(&payload)
            .send()
            .await?;
        let ok_resp = ensure_config_success(resp, trimmed, base_revision).await?;
        Ok(ok_resp.json::<ConfigEntry>().await?)
    }

    pub async fn get_ai_global_enabled(&self) -> Result<AiGlobalPolicy, SyncError> {
        let entry = self.get_remote_config(AI_GLOBAL_ENABLED_KEY).await?;
        Ok(AiGlobalPolicy::from_config_entry(entry.as_ref()))
    }

    pub async fn set_ai_global_enabled(
        &self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicy, SyncError> {
        let entry = self
            .put_remote_config_value(
                AI_GLOBAL_ENABLED_KEY,
                &serde_json::Value::Bool(enabled),
                base_revision,
            )
            .await?;
        Ok(AiGlobalPolicy::from_config_entry(Some(&entry)))
    }

    pub async fn get_vault_params(&self) -> Result<RemoteVaultParams, SyncError> {
        let url = self.endpoint_url("v1/auth/vault/params")?;
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        let ok_resp = ensure_success(resp).await?;
        let val = ok_resp.json::<serde_json::Value>().await?;
        let configured = val
            .get("configured")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| {
                SyncError::VaultConflict(
                    "unexpected response from /v1/auth/vault/params".to_owned(),
                )
            })?;
        let vault_kdf_salt = val
            .get("vault_kdf_salt")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        let vault_key_check = val
            .get("vault_key_check")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        let updated_at = val.get("updated_at").and_then(serde_json::Value::as_i64);
        Ok(RemoteVaultParams {
            configured,
            vault_kdf_salt,
            vault_key_check,
            updated_at,
        })
    }

    pub async fn put_vault_setup(
        &self,
        request: &RemoteVaultSetupRequest,
    ) -> Result<RemoteVaultSetupResponse, SyncError> {
        let url = self.endpoint_url("v1/auth/vault/setup")?;
        let resp = self
            .request_builder(Method::PUT, url, true)
            .json(request)
            .send()
            .await?;
        let ok_resp = ensure_success(resp).await?;
        Ok(ok_resp.json::<RemoteVaultSetupResponse>().await?)
    }

    pub async fn fetch_item_revisions_json(
        &self,
        item_id: &str,
    ) -> Result<Option<serde_json::Value>, SyncError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Err(SyncError::InvalidRequest(
                "item_id must not be empty".to_owned(),
            ));
        }
        let mut url = self.endpoint_url("v1/items")?;
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                SyncError::InvalidResponse(
                    "base_url cannot be a base for item revisions URL".to_owned(),
                )
            })?;
            segments.push(trimmed);
            segments.push("revisions");
        }
        let resp = self.request_builder(Method::GET, url, true).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let ok_resp = ensure_success(resp).await?;
        Ok(Some(ok_resp.json::<serde_json::Value>().await?))
    }

    fn endpoint_url(&self, path: &str) -> Result<Url, SyncError> {
        let clean = path.trim_start_matches('/');
        Ok(self.base_url.join(clean)?)
    }

    fn multipart_upload_url(&self, upload_id: &str, suffix: &[&str]) -> Result<Url, SyncError> {
        let mut url = self.endpoint_url("v1/blobs/multipart")?;
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                SyncError::InvalidResponse("base_url cannot be a base for multipart URL".to_owned())
            })?;
            segments.push(upload_id);
            for seg in suffix {
                segments.push(seg);
            }
        }
        Ok(url)
    }

    fn ai_reindex_url(&self, item_id: &str) -> Result<Url, SyncError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Err(SyncError::InvalidRequest(
                "item_id must not be empty".to_owned(),
            ));
        }
        let mut url = self.endpoint_url("v1/ai/reindex")?;
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                SyncError::InvalidResponse(
                    "base_url cannot be a base for AI reindex URL".to_owned(),
                )
            })?;
            segments.push(trimmed);
        }
        Ok(url)
    }

    fn config_url(&self, key: &str) -> Result<Url, SyncError> {
        let mut url = self.endpoint_url("v1/config")?;
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                SyncError::InvalidResponse("base_url cannot be a base for config URL".to_owned())
            })?;
            segments.push(key);
        }
        Ok(url)
    }

    fn same_origin(&self, target: &Url) -> bool {
        self.base_url.scheme() == target.scheme()
            && self.base_url.host_str() == target.host_str()
            && self.base_url.port_or_known_default() == target.port_or_known_default()
    }

    fn request_builder(
        &self,
        method: Method,
        url: Url,
        attach_auth: bool,
    ) -> reqwest::RequestBuilder {
        let builder = self.http.request(method, url);
        if attach_auth && let Some(token) = self.bearer_token() {
            builder.header(AUTHORIZATION, format!("Bearer {token}"))
        } else {
            builder
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn validate_sha256(sha256: &str) -> Result<(), SyncError> {
    if !BlobMeta::is_valid_sha256(sha256) {
        return Err(SyncError::Model(ModelError::InvalidSha256(
            sha256.to_owned(),
        )));
    }
    Ok(())
}

fn validate_upload_id(upload_id: &str) -> Result<&str, SyncError> {
    let trimmed = upload_id.trim();
    if trimmed.is_empty() {
        return Err(SyncError::InvalidResponse(
            "multipart upload_id must not be empty".to_owned(),
        ));
    }
    Ok(trimmed)
}

fn header_str(
    headers: &reqwest::header::HeaderMap,
    name: reqwest::header::HeaderName,
) -> Option<&str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

async fn parse_downloaded_blob(
    sha256: &str,
    resp: reqwest::Response,
    default_content_type: &str,
) -> Result<DownloadedBlob, SyncError> {
    let headers = resp.headers().clone();
    let content_type = header_str(&headers, CONTENT_TYPE)
        .unwrap_or(default_content_type)
        .to_owned();
    let etag = header_str(&headers, ETAG).map(ToOwned::to_owned);
    let accept_ranges = headers
        .get(reqwest::header::ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
    let bytes = resp.bytes().await?.to_vec();
    Ok(DownloadedBlob {
        sha256: sha256.to_owned(),
        bytes,
        content_type,
        etag,
        accept_ranges,
    })
}

fn parse_retry_after_ms(headers: &reqwest::header::HeaderMap) -> Option<i64> {
    let raw = header_str(headers, RETRY_AFTER)?;
    raw.parse::<i64>()
        .ok()
        .map(|secs| secs.max(0).saturating_mul(1000))
}

pub(crate) fn validate_config_key(key: &str) -> Result<&str, SyncError> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(SyncError::InvalidRequest(
            "config key must be between 1 and 128 characters".to_owned(),
        ));
    }
    Ok(trimmed)
}

#[derive(Serialize)]
struct PutConfigRequest<'a> {
    value: &'a serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_revision: Option<u64>,
}

fn parse_revision_from_etag(etag: Option<&str>) -> Option<u64> {
    let raw = etag?;
    let stripped = raw.strip_prefix("W/").unwrap_or(raw).trim();
    let unquoted = stripped.trim_matches('"').trim();
    let numeric = unquoted.strip_prefix("rev-").unwrap_or(unquoted);
    numeric.parse::<u64>().ok()
}

struct HttpErrorDetails {
    status: u16,
    message: String,
    body: Option<serde_json::Value>,
    retry_after_ms: Option<i64>,
    etag: Option<String>,
}

async fn read_http_error(resp: reqwest::Response) -> HttpErrorDetails {
    let status = resp.status();
    let code = status.as_u16();
    let retry_after_ms = parse_retry_after_ms(resp.headers());
    let etag = header_str(resp.headers(), ETAG).map(ToOwned::to_owned);
    let body_bytes = resp.bytes().await.unwrap_or_default();
    let body = serde_json::from_slice::<serde_json::Value>(&body_bytes).ok();
    let message = body
        .as_ref()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("error"))
                .and_then(|s| s.as_str())
                .map(ToOwned::to_owned)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let text = String::from_utf8_lossy(&body_bytes).trim().to_owned();
            if text.is_empty() {
                status.canonical_reason().unwrap_or("HTTP error").to_owned()
            } else {
                text
            }
        });

    HttpErrorDetails {
        status: code,
        message,
        body,
        retry_after_ms,
        etag,
    }
}

async fn ensure_success(resp: reqwest::Response) -> Result<reqwest::Response, SyncError> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let err = read_http_error(resp).await;
    if err.status == 401 {
        return Err(SyncError::Unauthorized {
            status: err.status,
            message: err.message,
        });
    }
    Err(SyncError::HttpStatus {
        status: err.status,
        message: err.message,
        body: err.body,
        retry_after_ms: err.retry_after_ms,
    })
}

async fn ensure_config_success(
    resp: reqwest::Response,
    key: &str,
    sent_base_revision: Option<u64>,
) -> Result<reqwest::Response, SyncError> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let err = read_http_error(resp).await;
    match err.status {
        401 => Err(SyncError::Unauthorized {
            status: err.status,
            message: err.message,
        }),
        403 => Err(SyncError::ScopeForbidden {
            status: err.status,
            message: err.message,
        }),
        409 => {
            let current_revision = err
                .body
                .as_ref()
                .and_then(|v| v.get("current_revision"))
                .and_then(serde_json::Value::as_u64)
                .or_else(|| parse_revision_from_etag(err.etag.as_deref()));
            let base_revision = err
                .body
                .as_ref()
                .and_then(|v| v.get("base_revision"))
                .and_then(serde_json::Value::as_u64)
                .or(sent_base_revision);
            Err(SyncError::ConfigConflict {
                key: key.to_owned(),
                base_revision,
                current_revision,
                etag: err.etag,
                message: err.message,
            })
        }
        _ => Err(SyncError::HttpStatus {
            status: err.status,
            message: err.message,
            body: err.body,
            retry_after_ms: err.retry_after_ms,
        }),
    }
}
