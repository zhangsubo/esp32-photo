//! Axum HTTP API for devices (`/api/v1/device/*`), admin (`/api/v1/admin/*`), and embedded Web UI.

use std::io::Cursor;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, OriginalUri, Path, Query, State};
use axum::handler::Handler;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use chrono_tz::Tz;
use hmac::{Hmac, Mac};
use image::imageops::FilterType;
use image::{ImageFormat, RgbImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::crypto::{
    constant_time_str_eq, parse_uncompressed_pubkey_hex, parse_verifying_key_hex, seal_envelope,
    sign_ota_manifest, verify_device_request, EnvelopePayloadType, ServerKeys,
};
use crate::db::{
    CreateDeviceInput, CreateEventInput, CropFocus, Database, DeviceRecord, DeviceTelemetry,
    PhotoRecord, UpdateDeviceInput, UpdatePhotoInput,
};
use crate::palette::encode_palette4;
use crate::qiniu::QiniuConfig;
use crate::render::{RenderInput, Renderer};
use crate::schedule::compute_next_sleep_seconds;
use crate::weather::{build_weather_view, refresh_all_device_weather, resolve_city_coordinates};

pub const ENVELOPE_MEDIA_TYPE: &str = "application/vnd.espphoto.envelope-v1";
pub const DEFAULT_PLATFORM_NAME: &str = "ESP32 Photo 管理平台";
const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
const MIN_FIRMWARE_BYTES: usize = 16 * 1024;
const MAX_OTA_SLOT_BYTES: usize = 3 * 1024 * 1024;
const MAX_FIRMWARE_UPLOAD_BYTES: usize = 4 * 1024 * 1024;
const ALLOWED_CLOCK_SKEW_SECS: i64 = 300;
const NONCE_TTL_SECS: i64 = 600;
const DEFAULT_LOCAL_LINK_TTL_SECS: u64 = 600;

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Database>,
    pub keys: Arc<ServerKeys>,
    pub renderer: Arc<Renderer>,
    pub http_client: reqwest::Client,
    pub qiniu: Option<Arc<QiniuConfig>>,
    pub platform_name: String,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
    fn unauthorized(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, msg)
    }
    fn forbidden(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, msg)
    }
    fn not_found(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, msg)
    }
    fn internal(err: impl std::fmt::Display) -> Self {
        error!("internal server error: {err}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "服务端内部错误")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({ "detail": self.message });
        (self.status, Json(body)).into_response()
    }
}

pub fn build_router(state: AppState) -> Router {
    let admin_routes = Router::new()
        .route("/server-key", get(admin_server_key))
        .route("/storage", get(admin_storage_info))
        .route("/devices", get(admin_list_devices).post(admin_create_device))
        .route(
            "/devices/{id}",
            get(admin_get_device)
                .patch(admin_update_device)
                .delete(admin_delete_device),
        )
        .route("/devices/{id}/preview.png", get(admin_device_preview))
        .route("/devices/{id}/telemetry", get(admin_device_telemetry))
        .route("/devices/{id}/push-photo", post(admin_push_photo))
        .route("/albums", get(admin_list_albums).post(admin_create_album))
        .route("/albums/{id}", delete(admin_delete_album))
        .route("/albums/{id}/signed-links", get(admin_album_signed_links))
        .route(
            "/photos",
            get(admin_list_photos).post(
                admin_upload_photo.layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
            ),
        )
        .route("/photos/{id}/signed-url", get(admin_photo_signed_url))
        .route("/photos/{id}/thumbnail", get(admin_photo_thumbnail))
        .route(
            "/photos/{id}",
            delete(admin_delete_photo).patch(admin_update_photo),
        )
        .route("/tasks", get(admin_list_tasks).post(admin_add_task))
        .route("/tasks/{id}", delete(admin_delete_task))
        .route("/events", get(admin_list_events).post(admin_add_event))
        .route("/events/{id}", delete(admin_delete_event))
        .route("/weather/refresh", post(admin_refresh_weather))
        .route(
            "/firmwares",
            get(admin_list_firmwares).post(
                admin_upload_firmware.layer(DefaultBodyLimit::max(MAX_FIRMWARE_UPLOAD_BYTES)),
            ),
        )
        .route("/firmwares/{id}", delete(admin_delete_firmware))
        .route("/firmwares/{id}/rollout", post(admin_rollout_firmware))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_admin_auth));

    let device_routes = Router::new()
        .route("/sync", post(device_sync))
        .route("/config", get(device_config))
        .route("/report", post(device_report))
        .route("/album", get(device_album))
        .route("/ota", get(device_download_ota));

    Router::new()
        .route("/", get(ui_index))
        .route("/static/app.css", get(ui_css))
        .route("/static/app.js", get(ui_js))
        .route("/healthz", get(healthz))
        .route("/api/v1/photos/{id}/download", get(public_signed_photo_download))
        .nest("/api/v1/admin", admin_routes)
        .nest("/api/v1/device", device_routes)
        .layer(middleware::from_fn_with_state(state.clone(), security_headers))
        .with_state(state)
}

async fn security_headers(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let mut resp = next.run(req).await;
    let img_src = match &state.qiniu {
        Some(q) => format!("'self' blob: data: {}", q.domain_origin()),
        None => "'self' blob: data:".to_string(),
    };
    let csp = format!(
        "default-src 'self'; img-src {img_src}; script-src 'self'; style-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'"
    );
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(val) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, val);
    }
    if !h.contains_key("x-server-time") {
        if let Ok(val) = HeaderValue::from_str(&Utc::now().timestamp().to_string()) {
            h.insert("X-Server-Time", val);
        }
    }
    resp
}

async fn require_admin_auth(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: axum::extract::Request,
    next: Next,
) -> Result<Response, ApiError> {
    let supplied = headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_str_eq(supplied, state.db.admin_token()) {
        return Err(ApiError::unauthorized("管理员凭证无效"));
    }
    Ok(next.run(req).await)
}

fn authenticate_device(
    state: &AppState,
    method: &Method,
    uri: &OriginalUri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<DeviceRecord, ApiError> {
    let device_id = headers
        .get("x-device-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::unauthorized("缺少 X-Device-Id"))?;

    let ts_str = headers
        .get("x-timestamp")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("缺少 X-Timestamp"))?;
    let ts: i64 = ts_str
        .trim()
        .parse()
        .map_err(|_| ApiError::unauthorized("X-Timestamp 格式无效"))?;

    let now_ts = Utc::now().timestamp();
    let skew_secs = now_ts - ts;
    if skew_secs.abs() > ALLOWED_CLOCK_SKEW_SECS {
        warn!(
            device = %device_id,
            device_ts = ts,
            server_ts = now_ts,
            skew_secs,
            "device request rejected: timestamp skew exceeded"
        );
        return Err(ApiError::unauthorized("设备时间戳偏差过大"));
    }

    let nonce = headers
        .get("x-nonce")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .ok_or_else(|| ApiError::unauthorized("缺少 X-Nonce"))?;
    if !(16..=64).contains(&nonce.len()) || !nonce.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ApiError::unauthorized("X-Nonce 格式无效"));
    }

    let sig_b64 = headers
        .get("x-device-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("缺少 X-Device-Signature"))?;

    let dev = state
        .db
        .get_device(device_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthorized("设备未注册"))?;
    if !dev.enabled {
        return Err(ApiError::forbidden("设备已被吊销禁用"));
    }

    let vk = parse_verifying_key_hex(&dev.sign_pubkey_hex)
        .map_err(|e| ApiError::internal(format!("stored device pubkey corrupted: {e}")))?;
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or_else(|| uri.path());

    verify_device_request(
        &vk,
        method.as_str(),
        path_and_query,
        device_id,
        ts,
        nonce,
        body,
        sig_b64,
    )
    .map_err(|_| ApiError::unauthorized("设备签名校验失败"))?;

    let fresh = state
        .db
        .consume_nonce(device_id, nonce, now_ts, NONCE_TTL_SECS)
        .map_err(ApiError::internal)?;
    if !fresh {
        return Err(ApiError::unauthorized("重放请求拦截：Nonce 已使用"));
    }

    Ok(dev)
}

async fn healthz() -> impl IntoResponse {
    let ts = Utc::now().timestamp();
    let mut headers = HeaderMap::new();
    headers.insert("X-Server-Time", HeaderValue::from_str(&ts.to_string()).unwrap());
    (headers, Json(serde_json::json!({ "status": "ok", "server_time": ts })))
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

async fn ui_index(State(state): State<AppState>) -> impl IntoResponse {
    let rendered = include_str!("../static/index.html")
        .replace("{{PLATFORM_NAME}}", &escape_html(&state.platform_name));
    Html(rendered)
}

async fn ui_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("../static/app.css"))
}

async fn ui_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../static/app.js"),
    )
}

#[derive(Debug, Deserialize)]
pub struct DeviceSyncPayload {
    pub displayed_sha256: Option<String>,
    pub last_sync_id: Option<String>,
    pub last_sync_status: Option<String>,
    pub wake_reason: Option<String>,
    pub battery_mv: Option<u16>,
    pub battery_pct: Option<u8>,
    pub charging: Option<bool>,
    pub rssi: Option<i16>,
    pub indoor_temp_c: Option<f32>,
    pub indoor_hum_pct: Option<f32>,
    pub fw_version: Option<String>,
    pub local_config_revision: Option<u64>,
}

fn local_photo_signing_key(admin_token: &str) -> [u8; 32] {
    let digest = Sha256::digest(format!("local-photo-sign:{admin_token}").as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
}

fn sign_local_photo_token(
    admin_token: &str,
    photo_id: &str,
    thumb: bool,
    expires: i64,
) -> String {
    let key = local_photo_signing_key(admin_token);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&key).expect("HMAC accepts 32-byte key");
    let kind = if thumb { "thumb" } else { "orig" };
    mac.update(format!("{photo_id}:{kind}:{expires}").as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn verify_local_photo_token(
    admin_token: &str,
    photo_id: &str,
    thumb: bool,
    expires: i64,
    token: &str,
) -> bool {
    let expected = sign_local_photo_token(admin_token, photo_id, thumb, expires);
    token.as_bytes().ct_eq(expected.as_bytes()).unwrap_u8() == 1
}

#[derive(Debug, Clone, Serialize)]
struct SignedPhotoLinks {
    signed_url: String,
    signed_thumb_url: String,
    expires_at: i64,
}

#[derive(Debug, Clone, Serialize)]
struct PhotoApiView {
    #[serde(flatten)]
    photo: PhotoRecord,
    signed_url: String,
    signed_thumb_url: String,
    signed_url_expires_at: i64,
}

fn sign_photo_links(
    state: &AppState,
    photo: &PhotoRecord,
    ttl_override: Option<u64>,
) -> SignedPhotoLinks {
    let ttl = ttl_override
        .unwrap_or_else(|| {
            state
                .qiniu
                .as_ref()
                .map(|q| q.link_ttl_secs)
                .unwrap_or(DEFAULT_LOCAL_LINK_TTL_SECS)
        })
        .clamp(60, 86400);

    if photo.storage_provider == "qiniu" && !photo.storage_key.is_empty() {
        if let Some(ref qiniu) = state.qiniu {
            let (signed_url, expires_at) =
                qiniu.sign_private_download_url(&photo.storage_key, None, Some(ttl));
            let (signed_thumb_url, _) = qiniu.sign_private_download_url(
                &photo.storage_key,
                Some("imageView2/2/w/320/h/240"),
                Some(ttl),
            );
            return SignedPhotoLinks {
                signed_url,
                signed_thumb_url,
                expires_at,
            };
        }
    }

    let expires_at = Utc::now().timestamp() + ttl as i64;
    let tok_orig = sign_local_photo_token(state.db.admin_token(), &photo.id, false, expires_at);
    let tok_thumb = sign_local_photo_token(state.db.admin_token(), &photo.id, true, expires_at);
    SignedPhotoLinks {
        signed_url: format!(
            "/api/v1/photos/{}/download?e={expires_at}&token={tok_orig}",
            photo.id
        ),
        signed_thumb_url: format!(
            "/api/v1/photos/{}/download?thumb=1&e={expires_at}&token={tok_thumb}",
            photo.id
        ),
        expires_at,
    }
}

fn to_photo_api_view(state: &AppState, photo: PhotoRecord) -> PhotoApiView {
    let links = sign_photo_links(state, &photo, None);
    PhotoApiView {
        photo,
        signed_url: links.signed_url,
        signed_thumb_url: links.signed_thumb_url,
        signed_url_expires_at: links.expires_at,
    }
}

async fn resolve_photo_local_cache(
    state: &AppState,
    dev: &DeviceRecord,
    now_utc: chrono::DateTime<Utc>,
) -> Result<Option<(PathBuf, CropFocus)>, ApiError> {
    let tz: Tz = dev
        .timezone
        .parse()
        .map_err(|_| ApiError::bad_request("无效设备时区"))?;
    let local_today = now_utc.with_timezone(&tz).date_naive();
    let Some(photo) = state
        .db
        .resolve_photo_for_device(dev, local_today)
        .map_err(ApiError::internal)?
    else {
        return Ok(None);
    };

    if photo.storage_provider == "qiniu" && !photo.storage_key.is_empty() {
        let cache_path = state.db.qiniu_cache_file_path(&photo);
        if cache_path.is_file() {
            return Ok(Some((cache_path, photo.crop_meta)));
        }
        let Some(ref qiniu) = state.qiniu else {
            warn!(photo_id = %photo.id, "qiniu photo requested but QiniuConfig is not configured");
            return Ok(None);
        };
        let (signed_url, _) = qiniu.sign_private_download_url(&photo.storage_key, None, None);
        match state.http_client.get(&signed_url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(bytes) if !bytes.is_empty() => {
                    let tmp_path = cache_path.with_extension("tmp");
                    if let Err(err) = tokio::fs::write(&tmp_path, &bytes).await {
                        warn!(photo_id = %photo.id, "failed to write qiniu cache tmp: {err}");
                        return Ok(None);
                    }
                    if let Err(err) = tokio::fs::rename(&tmp_path, &cache_path).await {
                        let _ = tokio::fs::remove_file(&tmp_path).await;
                        warn!(photo_id = %photo.id, "failed to rename qiniu cache: {err}");
                        return Ok(None);
                    }
                    return Ok(Some((cache_path, photo.crop_meta)));
                }
                Ok(_) => warn!(photo_id = %photo.id, "empty body downloading qiniu photo"),
                Err(err) => warn!(photo_id = %photo.id, "failed to read qiniu photo body: {err}"),
            },
            Ok(resp) => {
                warn!(photo_id = %photo.id, status = %resp.status(), "qiniu download failed");
            }
            Err(err) => {
                warn!(photo_id = %photo.id, "qiniu download request error: {err}");
            }
        }
        return Ok(None);
    }

    Ok(Some((state.db.photo_file_path(&photo), photo.crop_meta)))
}

fn render_device_rgb_with_photo(
    state: &AppState,
    dev: &DeviceRecord,
    now_utc: chrono::DateTime<Utc>,
    photo_path: Option<&FsPath>,
    photo_crop: Option<&CropFocus>,
) -> Result<RgbImage, ApiError> {
    let tz: Tz = dev
        .timezone
        .parse()
        .map_err(|_| ApiError::bad_request("无效设备时区"))?;
    let weather_rec = state
        .db
        .get_weather_for_device(dev)
        .map_err(ApiError::internal)?;
    let weather_view = build_weather_view(
        &dev.weather_city_name,
        weather_rec.as_ref(),
        dev.forecast_days as usize,
        tz,
        now_utc,
    );
    let tasks = state
        .db
        .list_tasks_for_device(Some(&dev.id))
        .map_err(ApiError::internal)?;
    let events = state
        .db
        .list_events_for_device(Some(&dev.id))
        .map_err(ApiError::internal)?;

    state
        .renderer
        .render_device_frame(&RenderInput {
            device: dev,
            now_utc,
            weather: &weather_view,
            photo_path,
            photo_crop,
            tasks: &tasks,
            events: &events,
        })
        .map_err(ApiError::internal)
}

async fn device_sync(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let mut dev = authenticate_device(&state, &method, &uri, &headers, &body)?;
    let payload: DeviceSyncPayload = if body.is_empty() {
        serde_json::from_str("{}").unwrap()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(format!("JSON 解析失败: {e}")))?
    };

    let now_utc = Utc::now();
    let telemetry = DeviceTelemetry {
        battery_mv: payload.battery_mv,
        battery_pct: payload.battery_pct,
        charging: payload.charging,
        rssi: payload.rssi,
        indoor_temp_c: payload.indoor_temp_c,
        indoor_hum_pct: payload.indoor_hum_pct,
        wake_reason: payload.wake_reason,
        fw_version: payload.fw_version,
        displayed_sha256: payload.displayed_sha256.clone(),
        last_sync_id: payload.last_sync_id,
        last_sync_status: payload.last_sync_status,
        local_config_revision: payload.local_config_revision,
        reported_at: now_utc.to_rfc3339(),
    };
    dev.telemetry = Some(telemetry.clone());

    let tz: Tz = dev
        .timezone
        .parse()
        .map_err(|_| ApiError::internal("invalid stored timezone"))?;
    let sleep_secs = compute_next_sleep_seconds(
        now_utc,
        tz,
        &dev.sleep_policy,
        telemetry.battery_pct,
        telemetry.charging,
    );

    let resolved_photo = resolve_photo_local_cache(&state, &dev, now_utc).await?;
    let state_clone = state.clone();
    let dev_clone = dev.clone();
    let (palette4, frame_sha_bytes) = tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
        let (path_opt, crop_opt) = match resolved_photo {
            Some((p, c)) => (Some(p), Some(c)),
            None => (None, None),
        };
        let rgb = render_device_rgb_with_photo(
            &state_clone,
            &dev_clone,
            now_utc,
            path_opt.as_deref(),
            crop_opt.as_ref(),
        )?;
        encode_palette4(&rgb).map_err(ApiError::internal)
    })
    .await
    .map_err(ApiError::internal)??;

    let frame_sha_hex = hex::encode(frame_sha_bytes);
    let sync_id = Uuid::new_v4().to_string();
    let unchanged = payload
        .displayed_sha256
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case(&frame_sha_hex))
        .unwrap_or(false);

    let sync_status = if unchanged { "unchanged_204" } else { "sent_200" };
    state
        .db
        .record_device_sync(&dev.id, &sync_id, &telemetry, &frame_sha_hex, sync_status, None)
        .map_err(ApiError::internal)?;

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        "X-Sleep-Seconds",
        HeaderValue::from_str(&sleep_secs.to_string()).unwrap(),
    );
    resp_headers.insert(
        "X-Server-Time",
        HeaderValue::from_str(&now_utc.timestamp().to_string()).unwrap(),
    );
    resp_headers.insert(
        "X-Device-Config-Version",
        HeaderValue::from_str(&dev.config_revision.to_string()).unwrap(),
    );
    resp_headers.insert(
        "X-Frame-SHA256",
        HeaderValue::from_str(&frame_sha_hex).unwrap(),
    );
    resp_headers.insert("X-Sync-Id", HeaderValue::from_str(&sync_id).unwrap());
    resp_headers.insert(
        "X-Rotation",
        HeaderValue::from_str(&dev.rotation.to_string()).unwrap(),
    );

    if let Some(ref target_ver) = dev.target_fw_version {
        if telemetry.fw_version.as_deref() != Some(target_ver.as_str()) {
            if let Some(fw) = state
                .db
                .get_firmware_by_version(target_ver)
                .map_err(ApiError::internal)?
            {
                resp_headers.insert(
                    "X-OTA-Version",
                    HeaderValue::from_str(&fw.version).unwrap(),
                );
                resp_headers.insert(
                    "X-OTA-Size",
                    HeaderValue::from_str(&fw.size_bytes.to_string()).unwrap(),
                );
                resp_headers.insert(
                    "X-OTA-SHA256",
                    HeaderValue::from_str(&fw.sha256_hex).unwrap(),
                );
                resp_headers.insert(
                    "X-OTA-Signature",
                    HeaderValue::from_str(&fw.signature_hex).unwrap(),
                );
            }
        }
    }

    if unchanged {
        info!(device = %dev.id, sleep_secs, "device sync 204 unchanged");
        return Ok((StatusCode::NO_CONTENT, resp_headers).into_response());
    }

    let seq = state
        .db
        .bump_frame_sequence(&dev.id)
        .map_err(ApiError::internal)?;
    let kx_pk = parse_uncompressed_pubkey_hex(&dev.kx_pubkey_hex).map_err(ApiError::internal)?;
    let envelope = seal_envelope(
        state.keys.signing_key(),
        &dev.id,
        &kx_pk,
        EnvelopePayloadType::Palette4Frame,
        now_utc.timestamp() as u64,
        seq,
        &palette4,
    )
    .map_err(ApiError::internal)?;

    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(ENVELOPE_MEDIA_TYPE),
    );
    info!(device = %dev.id, bytes = envelope.len(), seq, sleep_secs, "device sync 200 envelope");
    Ok((StatusCode::OK, resp_headers, envelope).into_response())
}

async fn device_config(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let dev = authenticate_device(&state, &method, &uri, &headers, &body)?;
    let now_utc = Utc::now();
    let cfg_json = serde_json::json!({
        "authority": "server_override",
        "device_id": dev.id,
        "config_revision": dev.config_revision,
        "timezone": dev.timezone,
        "display_mode": dev.display_mode,
        "rotation": dev.rotation,
        "weather_city": {
            "name": dev.weather_city_name,
            "lat": dev.weather_lat,
            "lon": dev.weather_lon,
            "forecast_days": dev.forecast_days,
        },
        "sleep_policy": dev.sleep_policy,
        "local_admin_policy": dev.local_policy,
    });
    let plaintext = serde_json::to_vec(&cfg_json).map_err(ApiError::internal)?;
    let kx_pk = parse_uncompressed_pubkey_hex(&dev.kx_pubkey_hex).map_err(ApiError::internal)?;
    let envelope = seal_envelope(
        state.keys.signing_key(),
        &dev.id,
        &kx_pk,
        EnvelopePayloadType::RemoteConfigJson,
        now_utc.timestamp() as u64,
        dev.config_revision,
        &plaintext,
    )
    .map_err(ApiError::internal)?;

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(ENVELOPE_MEDIA_TYPE),
    );
    resp_headers.insert(
        "X-Device-Config-Version",
        HeaderValue::from_str(&dev.config_revision.to_string()).unwrap(),
    );
    Ok((StatusCode::OK, resp_headers, envelope).into_response())
}

#[derive(Debug, Deserialize)]
struct DeviceReportInput {
    sync_id: String,
    status: String,
    detail: Option<String>,
    battery_pct: Option<u8>,
    indoor_temp_c: Option<f32>,
    indoor_hum_pct: Option<f32>,
}

async fn device_report(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let dev = authenticate_device(&state, &method, &uri, &headers, &body)?;
    let input: DeviceReportInput =
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let mut tel = dev.telemetry.unwrap_or(DeviceTelemetry {
        battery_mv: None,
        battery_pct: input.battery_pct,
        charging: None,
        rssi: None,
        indoor_temp_c: input.indoor_temp_c,
        indoor_hum_pct: input.indoor_hum_pct,
        wake_reason: None,
        fw_version: None,
        displayed_sha256: None,
        last_sync_id: Some(input.sync_id.clone()),
        last_sync_status: Some(input.status.clone()),
        local_config_revision: None,
        reported_at: Utc::now().to_rfc3339(),
    });
    tel.last_sync_id = Some(input.sync_id.clone());
    tel.last_sync_status = Some(input.status.clone());
    let sha = dev.current_frame_sha256.unwrap_or_default();
    state
        .db
        .record_device_sync(
            &dev.id,
            &input.sync_id,
            &tel,
            &sha,
            &input.status,
            input.detail.as_deref(),
        )
        .map_err(ApiError::internal)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct SignedLinkTtlQuery {
    ttl: Option<u64>,
}

async fn device_album(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    Query(q): Query<SignedLinkTtlQuery>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let dev = authenticate_device(&state, &method, &uri, &headers, &body)?;
    let photos = state
        .db
        .list_photos(Some(&dev.album_id))
        .map_err(ApiError::internal)?;

    let items: Vec<serde_json::Value> = photos
        .into_iter()
        .map(|p| {
            let links = sign_photo_links(&state, &p, q.ttl);
            serde_json::json!({
                "id": p.id,
                "album_id": p.album_id,
                "name": p.name,
                "description": p.description,
                "original_ext": p.original_ext,
                "width": p.width,
                "height": p.height,
                "crop_meta": p.crop_meta,
                "storage_provider": p.storage_provider,
                "signed_url": links.signed_url,
                "signed_thumb_url": links.signed_thumb_url,
                "expires_at": links.expires_at,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({
        "device_id": dev.id,
        "album_id": dev.album_id,
        "selected_photo_id": dev.selected_photo_id,
        "photos": items,
    })))
}

#[derive(Debug, Deserialize)]
struct OtaDownloadQuery {
    version: Option<String>,
}

async fn device_download_ota(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    Query(q): Query<OtaDownloadQuery>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let dev = authenticate_device(&state, &method, &uri, &headers, &body)?;
    let requested = q
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(dev.target_fw_version.as_deref())
        .ok_or_else(|| ApiError::not_found("未指定可下载固件版本"))?;

    let fw = state
        .db
        .get_firmware_by_version(requested)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("目标固件版本不存在"))?;

    let bin_path = state.db.firmware_file_path(&fw.id);
    let bin_bytes = tokio::fs::read(&bin_path)
        .await
        .map_err(|_| ApiError::not_found("固件二进制文件缺失"))?;

    if bin_bytes.len() as u64 != fw.size_bytes {
        return Err(ApiError::internal("stored firmware size mismatch"));
    }

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(
        "X-OTA-Version",
        HeaderValue::from_str(&fw.version).unwrap(),
    );
    resp_headers.insert(
        "X-OTA-Size",
        HeaderValue::from_str(&fw.size_bytes.to_string()).unwrap(),
    );
    resp_headers.insert(
        "X-OTA-SHA256",
        HeaderValue::from_str(&fw.sha256_hex).unwrap(),
    );
    resp_headers.insert(
        "X-OTA-Signature",
        HeaderValue::from_str(&fw.signature_hex).unwrap(),
    );

    info!(
        device = %dev.id,
        version = %fw.version,
        bytes = bin_bytes.len(),
        "device OTA firmware download"
    );
    Ok((StatusCode::OK, resp_headers, bin_bytes).into_response())
}

#[derive(Debug, Deserialize)]
struct PublicDownloadQuery {
    e: i64,
    token: String,
    thumb: Option<u8>,
}

async fn public_signed_photo_download(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PublicDownloadQuery>,
) -> Result<Response, ApiError> {
    let now_ts = Utc::now().timestamp();
    if q.e < now_ts {
        return Err(ApiError::forbidden("签名链接已过期"));
    }
    let is_thumb = q.thumb.unwrap_or(0) != 0;
    if !verify_local_photo_token(state.db.admin_token(), &id, is_thumb, q.e, q.token.trim()) {
        return Err(ApiError::forbidden("签名链接无效"));
    }

    let photo = state
        .db
        .get_photo(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("照片不存在"))?;

    if is_thumb {
        let bytes = tokio::fs::read(state.db.thumb_file_path(&photo.id))
            .await
            .map_err(|_| ApiError::not_found("缩略图不存在"))?;
        return Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response());
    }

    if photo.storage_provider == "qiniu" && !photo.storage_key.is_empty() {
        let Some(ref qiniu) = state.qiniu else {
            return Err(ApiError::not_found("七牛云存储未配置"));
        };
        let (signed, _) = qiniu.sign_private_download_url(&photo.storage_key, None, None);
        let resp = state
            .http_client
            .get(&signed)
            .send()
            .await
            .map_err(ApiError::internal)?;
        if !resp.status().is_success() {
            return Err(ApiError::not_found("远端图片读取失败"));
        }
        let ct = mime_for_ext(&photo.original_ext);
        let bytes = resp.bytes().await.map_err(ApiError::internal)?.to_vec();
        return Ok(([(header::CONTENT_TYPE, ct)], bytes).into_response());
    }

    let bytes = tokio::fs::read(state.db.photo_file_path(&photo))
        .await
        .map_err(|_| ApiError::not_found("图片文件不存在"))?;
    let ct = mime_for_ext(&photo.original_ext);
    Ok(([(header::CONTENT_TYPE, ct)], bytes).into_response())
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

// --- Admin endpoints ---

async fn admin_storage_info(State(state): State<AppState>) -> impl IntoResponse {
    match &state.qiniu {
        Some(q) => Json(serde_json::json!({
            "provider": "qiniu",
            "qiniu_enabled": true,
            "qiniu": q.public_info(),
        })),
        None => Json(serde_json::json!({
            "provider": "local",
            "qiniu_enabled": false,
            "link_ttl_secs": DEFAULT_LOCAL_LINK_TTL_SECS,
        })),
    }
}

async fn admin_server_key(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let pem = state.keys.public_key_pem().map_err(ApiError::internal)?;
    Ok(Json(serde_json::json!({
        "public_key_hex": state.keys.public_key_hex(),
        "public_key_pem": pem,
        "c_header": state.keys.render_c_header(),
    })))
}

async fn admin_list_devices(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let list = state.db.list_devices().map_err(ApiError::internal)?;
    Ok(Json(list))
}

#[derive(Serialize)]
struct CreateDeviceResponse {
    device: DeviceRecord,
    initial_local_shared_code: Option<String>,
}

async fn admin_create_device(
    State(state): State<AppState>,
    Json(mut input): Json<CreateDeviceInput>,
) -> Result<impl IntoResponse, ApiError> {
    if input.weather_lat.is_none() || input.weather_lon.is_none() {
        let city = input
            .weather_city_name
            .as_deref()
            .unwrap_or("北京")
            .trim()
            .to_string();
        let resolved = resolve_city_coordinates(&state.db, &state.http_client, &city)
            .await
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        input.weather_city_name = Some(resolved.city_name);
        input.weather_lat = Some(resolved.lat);
        input.weather_lon = Some(resolved.lon);
    }

    let (device, initial_code) = state
        .db
        .create_device(input)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let db = state.db.clone();
    let client = state.http_client.clone();
    tokio::spawn(async move {
        refresh_all_device_weather(&db, &client).await;
    });
    Ok((
        StatusCode::CREATED,
        Json(CreateDeviceResponse {
            device,
            initial_local_shared_code: initial_code,
        }),
    ))
}

async fn admin_get_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let dev = state
        .db
        .get_device(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("设备不存在"))?;
    let logs = state
        .db
        .list_sync_logs(&id, 20)
        .map_err(ApiError::internal)?;
    Ok(Json(serde_json::json!({ "device": dev, "logs": logs })))
}

async fn admin_update_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(mut patch): Json<UpdateDeviceInput>,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(ref city) = patch.weather_city_name {
        if patch.weather_lat.is_none() || patch.weather_lon.is_none() {
            let resolved = resolve_city_coordinates(&state.db, &state.http_client, city)
                .await
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            patch.weather_city_name = Some(resolved.city_name);
            patch.weather_lat = Some(resolved.lat);
            patch.weather_lon = Some(resolved.lon);
        }
    }

    let weather_changed = patch.weather_city_name.is_some()
        || patch.weather_lat.is_some()
        || patch.weather_lon.is_some();
    let dev = state
        .db
        .update_device(&id, patch)
        .map_err(|e| ApiError::bad_request(e.to_string()))?
        .ok_or_else(|| ApiError::not_found("设备不存在"))?;
    if weather_changed {
        let db = state.db.clone();
        let client = state.http_client.clone();
        tokio::spawn(async move {
            refresh_all_device_weather(&db, &client).await;
        });
    }
    Ok(Json(dev))
}

async fn admin_delete_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let deleted = state.db.delete_device(&id).map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::not_found("设备不存在"));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn admin_device_preview(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let dev = state
        .db
        .get_device(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("设备不存在"))?;
    let now_utc = Utc::now();
    let resolved_photo = resolve_photo_local_cache(&state, &dev, now_utc).await?;
    let state_clone = state.clone();
    let png_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let (path_opt, crop_opt) = match resolved_photo {
            Some((p, c)) => (Some(p), Some(c)),
            None => (None, None),
        };
        let rgb = render_device_rgb_with_photo(
            &state_clone,
            &dev,
            now_utc,
            path_opt.as_deref(),
            crop_opt.as_ref(),
        )?;
        let mut out = Cursor::new(Vec::new());
        rgb.write_to(&mut out, ImageFormat::Png)
            .map_err(ApiError::internal)?;
        Ok(out.into_inner())
    })
    .await
    .map_err(ApiError::internal)??;

    Ok(([(header::CONTENT_TYPE, "image/png")], png_bytes).into_response())
}

#[derive(Deserialize)]
struct PushPhotoInput {
    photo_id: Option<String>,
    display_mode: Option<String>,
}

async fn admin_push_photo(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<PushPhotoInput>,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(ref pid) = input.photo_id {
        if state
            .db
            .get_photo(pid)
            .map_err(ApiError::internal)?
            .is_none()
        {
            return Err(ApiError::not_found("目标照片不存在"));
        }
    }
    let patch = UpdateDeviceInput {
        selected_photo_id: Some(input.photo_id),
        display_mode: input.display_mode,
        ..Default::default()
    };
    let dev = state
        .db
        .update_device(&id, patch)
        .map_err(|e| ApiError::bad_request(e.to_string()))?
        .ok_or_else(|| ApiError::not_found("设备不存在"))?;
    Ok(Json(dev))
}

#[derive(Deserialize)]
struct AlbumQuery {
    album_id: Option<String>,
}

async fn admin_list_photos(
    State(state): State<AppState>,
    Query(q): Query<AlbumQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let photos = state
        .db
        .list_photos(q.album_id.as_deref())
        .map_err(ApiError::internal)?;
    let views: Vec<PhotoApiView> = photos
        .into_iter()
        .map(|p| to_photo_api_view(&state, p))
        .collect();
    Ok(Json(views))
}

async fn admin_upload_photo(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<impl IntoResponse, ApiError> {
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut filename = String::from("photo");
    let mut custom_name = String::new();
    let mut description = String::new();
    let mut album_id = String::from("default");

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(format!("表单解析失败: {e}")))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                if let Some(fname) = field.file_name() {
                    filename = fname.to_string();
                }
                let data = field
                    .bytes()
                    .await
                    .map_err(|e| ApiError::bad_request(format!("读取上传文件失败: {e}")))?;
                if data.len() > MAX_UPLOAD_BYTES {
                    return Err(ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "图片不能超过 25 MB",
                    ));
                }
                file_bytes = Some(data.to_vec());
            }
            "name" => {
                custom_name = field.text().await.unwrap_or_default().trim().to_string();
            }
            "description" => {
                description = field.text().await.unwrap_or_default().trim().to_string();
            }
            "album_id" => {
                let v = field.text().await.unwrap_or_default().trim().to_string();
                if !v.is_empty() {
                    album_id = v;
                }
            }
            _ => {}
        }
    }

    let raw = file_bytes.ok_or_else(|| ApiError::bad_request("缺少 file 字段"))?;
    let photo_name = if custom_name.is_empty() {
        std::path::Path::new(&filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("家庭照片")
            .to_string()
    } else {
        custom_name
    };

    let raw_for_process = raw.clone();
    let (ext, w, h, thumb_bytes) =
        tokio::task::spawn_blocking(move || -> Result<(&'static str, u32, u32, Vec<u8>), ApiError> {
            let format = image::guess_format(&raw_for_process)
                .map_err(|_| ApiError::bad_request("无法识别的图片格式（支持 PNG/JPEG/WebP）"))?;
            let ext = match format {
                ImageFormat::Png => "png",
                ImageFormat::Jpeg => "jpg",
                ImageFormat::WebP => "webp",
                _ => return Err(ApiError::bad_request("仅支持 PNG、JPEG 或 WebP 格式")),
            };
            let img = image::load_from_memory(&raw_for_process)
                .map_err(|_| ApiError::bad_request("图片文件已损坏或无法解码"))?;
            let w = img.width();
            let h = img.height();
            if w == 0 || h == 0 || (w as u64) * (h as u64) > 50_000_000 {
                return Err(ApiError::bad_request("图片像素尺寸超出限制"));
            }
            let thumb = img.resize(320, 240, FilterType::Lanczos3);
            let mut thumb_cur = Cursor::new(Vec::new());
            thumb
                .to_rgb8()
                .write_to(&mut thumb_cur, ImageFormat::Jpeg)
                .map_err(ApiError::internal)?;
            Ok((ext, w, h, thumb_cur.into_inner()))
        })
        .await
        .map_err(ApiError::internal)??;

    let record = if let Some(ref qiniu) = state.qiniu {
        let photo_id = Uuid::new_v4().to_string();
        let object_key = qiniu.build_object_key(&album_id, &photo_id, ext);
        let content_type = mime_for_ext(ext);
        qiniu
            .upload_bytes(
                &state.http_client,
                &object_key,
                &format!("{photo_id}.{ext}"),
                content_type,
                &raw,
            )
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("七牛云上传失败: {e}")))?;

        state
            .db
            .insert_remote_photo(
                &photo_id,
                &album_id,
                &photo_name,
                &description,
                ext,
                w,
                h,
                "qiniu",
                &object_key,
                &thumb_bytes,
            )
            .map_err(ApiError::internal)?
    } else {
        state
            .db
            .insert_photo(
                &album_id,
                &photo_name,
                &description,
                ext,
                w,
                h,
                &raw,
                &thumb_bytes,
            )
            .map_err(ApiError::internal)?
    };

    Ok((StatusCode::CREATED, Json(to_photo_api_view(&state, record))))
}

async fn admin_photo_thumbnail(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let thumb_path = state.db.thumb_file_path(&id);
    if let Ok(bytes) = tokio::fs::read(&thumb_path).await {
        return Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes));
    }

    let photo = state
        .db
        .get_photo(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("缩略图不存在"))?;
    if photo.storage_provider == "qiniu" && !photo.storage_key.is_empty() {
        if let Some(ref qiniu) = state.qiniu {
            let (url, _) = qiniu.sign_private_download_url(
                &photo.storage_key,
                Some("imageView2/2/w/320/h/240"),
                None,
            );
            if let Ok(resp) = state.http_client.get(&url).send().await {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        if !bytes.is_empty() {
                            let _ = tokio::fs::write(&thumb_path, &bytes).await;
                            return Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes.to_vec()));
                        }
                    }
                }
            }
        }
    }

    Err(ApiError::not_found("缩略图不存在"))
}

async fn admin_photo_signed_url(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<SignedLinkTtlQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let photo = state
        .db
        .get_photo(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("照片不存在"))?;
    let links = sign_photo_links(&state, &photo, q.ttl);
    Ok(Json(serde_json::json!({
        "photo_id": photo.id,
        "album_id": photo.album_id,
        "name": photo.name,
        "storage_provider": photo.storage_provider,
        "signed_url": links.signed_url,
        "signed_thumb_url": links.signed_thumb_url,
        "expires_at": links.expires_at,
    })))
}

async fn admin_album_signed_links(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<SignedLinkTtlQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let photos = state
        .db
        .list_photos(Some(&id))
        .map_err(ApiError::internal)?;
    let items: Vec<serde_json::Value> = photos
        .into_iter()
        .map(|p| {
            let links = sign_photo_links(&state, &p, q.ttl);
            serde_json::json!({
                "id": p.id,
                "name": p.name,
                "original_ext": p.original_ext,
                "width": p.width,
                "height": p.height,
                "storage_provider": p.storage_provider,
                "signed_url": links.signed_url,
                "signed_thumb_url": links.signed_thumb_url,
                "expires_at": links.expires_at,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({
        "album_id": id,
        "count": items.len(),
        "photos": items,
    })))
}

async fn admin_delete_photo(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let photo = state
        .db
        .get_photo(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("照片不存在"))?;
    let deleted = state.db.delete_photo(&id).map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::not_found("照片不存在"));
    }
    if photo.storage_provider == "qiniu" && !photo.storage_key.is_empty() {
        if let Some(ref qiniu) = state.qiniu {
            if qiniu.delete_on_remove {
                if let Err(err) = qiniu.delete_object(&state.http_client, &photo.storage_key).await {
                    warn!(photo_id = %photo.id, key = %photo.storage_key, "qiniu remote delete failed: {err}");
                }
            }
        }
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn admin_update_photo(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(patch): Json<UpdatePhotoInput>,
) -> Result<impl IntoResponse, ApiError> {
    let photo = state
        .db
        .update_photo(&id, patch)
        .map_err(|e| ApiError::bad_request(e.to_string()))?
        .ok_or_else(|| ApiError::not_found("照片不存在"))?;
    Ok(Json(to_photo_api_view(&state, photo)))
}

async fn admin_list_albums(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let albums = state.db.list_albums().map_err(ApiError::internal)?;
    Ok(Json(albums))
}

#[derive(Deserialize)]
struct CreateAlbumInput {
    id: String,
    name: String,
}

async fn admin_create_album(
    State(state): State<AppState>,
    Json(input): Json<CreateAlbumInput>,
) -> Result<impl IntoResponse, ApiError> {
    let album = state
        .db
        .create_album(&input.id, &input.name)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok((StatusCode::CREATED, Json(album)))
}

async fn admin_delete_album(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let deleted = state
        .db
        .delete_album(&id)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if !deleted {
        return Err(ApiError::not_found("相册不存在"));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn admin_device_telemetry(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _dev = state
        .db
        .get_device(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("设备不存在"))?;
    let history = state
        .db
        .list_telemetry_history(&id, 50)
        .map_err(ApiError::internal)?;
    Ok(Json(history))
}

#[derive(Deserialize)]
struct DeviceFilterQuery {
    device_id: Option<String>,
}

async fn admin_list_tasks(
    State(state): State<AppState>,
    Query(q): Query<DeviceFilterQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let tasks = state
        .db
        .list_tasks_for_device(q.device_id.as_deref())
        .map_err(ApiError::internal)?;
    Ok(Json(tasks))
}

#[derive(Deserialize)]
struct CreateTaskPayload {
    device_id: Option<String>,
    title: String,
}

async fn admin_add_task(
    State(state): State<AppState>,
    Json(input): Json<CreateTaskPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let task = state
        .db
        .add_task(input.device_id.as_deref(), &input.title)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn admin_delete_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    if !state.db.delete_task(id).map_err(ApiError::internal)? {
        return Err(ApiError::not_found("待办不存在"));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn admin_list_events(
    State(state): State<AppState>,
    Query(q): Query<DeviceFilterQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let events = state
        .db
        .list_events_for_device(q.device_id.as_deref())
        .map_err(ApiError::internal)?;
    Ok(Json(events))
}

async fn admin_add_event(
    State(state): State<AppState>,
    Json(input): Json<CreateEventInput>,
) -> Result<impl IntoResponse, ApiError> {
    let ev = state
        .db
        .add_event(input)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok((StatusCode::CREATED, Json(ev)))
}

async fn admin_delete_event(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    if !state.db.delete_event(id).map_err(ApiError::internal)? {
        return Err(ApiError::not_found("日期不存在"));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn admin_refresh_weather(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    refresh_all_device_weather(&state.db, &state.http_client).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn admin_list_firmwares(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let list = state
        .db
        .list_firmware_releases()
        .map_err(ApiError::internal)?;
    Ok(Json(list))
}

async fn admin_upload_firmware(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<impl IntoResponse, ApiError> {
    let mut bin_bytes: Option<Vec<u8>> = None;
    let mut version = String::new();
    let mut notes = String::new();
    let mut rollout_all = false;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(format!("固件表单解析失败: {e}")))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                let data = field
                    .bytes()
                    .await
                    .map_err(|e| ApiError::bad_request(format!("读取固件文件失败: {e}")))?;
                if data.len() > MAX_OTA_SLOT_BYTES {
                    return Err(ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "固件体积超出 3 MB OTA 分区上限",
                    ));
                }
                bin_bytes = Some(data.to_vec());
            }
            "version" => {
                version = field.text().await.unwrap_or_default().trim().to_string();
            }
            "notes" => {
                notes = field.text().await.unwrap_or_default().trim().to_string();
            }
            "rollout_all" => {
                let raw = field.text().await.unwrap_or_default();
                let v = raw.trim().to_ascii_lowercase();
                rollout_all = matches!(v.as_str(), "1" | "true" | "yes" | "on");
            }
            _ => {}
        }
    }

    if version.is_empty() {
        return Err(ApiError::bad_request("缺少 firmware version 字段"));
    }
    let raw = bin_bytes.ok_or_else(|| ApiError::bad_request("缺少固件 file 字段"))?;
    if raw.len() < MIN_FIRMWARE_BYTES {
        return Err(ApiError::bad_request("固件文件过小（需 >= 16 KB）"));
    }
    if raw.len() > MAX_OTA_SLOT_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "固件体积超出 3 MB OTA 分区上限",
        ));
    }
    if raw[0] != 0xE9 {
        return Err(ApiError::bad_request(
            "无效的 ESP-IDF 固件镜像（首字节须为 0xE9，请上传 build/esp32_photo_frame.bin）",
        ));
    }

    let sha256_hex = hex::encode(Sha256::digest(&raw));
    let ota_sig_hex = sign_ota_manifest(
        state.keys.signing_key(),
        &version,
        raw.len() as u64,
        &sha256_hex,
    );

    let rec = state
        .db
        .create_firmware_release(&version, &raw, &sha256_hex, &ota_sig_hex, &notes)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    let rolled_out = if rollout_all {
        state
            .db
            .set_target_firmware(None, Some(&rec.version))
            .map_err(ApiError::internal)?
    } else {
        0
    };

    info!(
        version = %rec.version,
        bytes = rec.size_bytes,
        rolled_out,
        "uploaded signed OTA firmware release"
    );
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({
            "firmware": rec,
            "rolled_out_devices": rolled_out,
        })),
    ))
}

async fn admin_delete_firmware(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let deleted = state
        .db
        .delete_firmware_release(&id)
        .map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::not_found("固件版本不存在"));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

#[derive(Deserialize, Default)]
struct RolloutFirmwareInput {
    device_id: Option<String>,
}

async fn admin_rollout_firmware(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<RolloutFirmwareInput>>,
) -> Result<impl IntoResponse, ApiError> {
    let fw = state
        .db
        .get_firmware_by_id(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("固件版本不存在"))?;
    let device_id = body.and_then(|Json(v)| v.device_id);
    let affected = state
        .db
        .set_target_firmware(device_id.as_deref(), Some(&fw.version))
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "version": fw.version,
        "affected_devices": affected,
    })))
}
