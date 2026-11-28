//! SQLite persistence layer for multi-device frame management.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::crypto::{generate_hex_token, hash_shared_code, parse_uncompressed_pubkey_hex};
use crate::schedule::SleepPolicy;
use crate::weather::coord_key;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalAdminPolicy {
    pub shared_code_hash: String,
    pub allow_local_photo: bool,
    pub lock_server_url: bool,
    pub shtc3_temp_offset_c: f32,
    pub show_indoor_sensor: bool,
    pub show_battery: bool,
}

impl Default for LocalAdminPolicy {
    fn default() -> Self {
        Self {
            shared_code_hash: hash_shared_code(&generate_hex_token(8)),
            allow_local_photo: true,
            lock_server_url: true,
            shtc3_temp_offset_c: -4.0,
            show_indoor_sensor: true,
            show_battery: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceTelemetry {
    pub battery_mv: Option<u16>,
    pub battery_pct: Option<u8>,
    pub charging: Option<bool>,
    pub rssi: Option<i16>,
    pub indoor_temp_c: Option<f32>,
    pub indoor_hum_pct: Option<f32>,
    pub wake_reason: Option<String>,
    pub fw_version: Option<String>,
    pub displayed_sha256: Option<String>,
    pub last_sync_id: Option<String>,
    pub last_sync_status: Option<String>,
    pub local_config_revision: Option<u64>,
    pub reported_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    pub sign_pubkey_hex: String,
    pub kx_pubkey_hex: String,
    pub enabled: bool,
    pub timezone: String,
    pub weather_city_name: String,
    pub weather_lat: f64,
    pub weather_lon: f64,
    pub forecast_days: u8,
    pub display_mode: String,
    pub album_id: String,
    pub selected_photo_id: Option<String>,
    pub rotation: u16,
    pub sleep_policy: SleepPolicy,
    pub local_policy: LocalAdminPolicy,
    pub config_revision: u64,
    pub frame_sequence: u64,
    pub last_seen_at: Option<String>,
    pub telemetry: Option<DeviceTelemetry>,
    pub current_frame_sha256: Option<String>,
    pub target_fw_version: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FirmwareReleaseRecord {
    pub id: String,
    pub version: String,
    pub size_bytes: u64,
    pub sha256_hex: String,
    pub signature_hex: String,
    pub notes: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlbumRecord {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CropFocus {
    pub focus_x: f32,
    pub focus_y: f32,
    pub mode: String,
}

impl Default for CropFocus {
    fn default() -> Self {
        Self {
            focus_x: 0.5,
            focus_y: 0.35,
            mode: "portrait_top".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RotationState {
    pub day: String,
    pub photo_id: Option<String>,
    pub used: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhotoRecord {
    pub id: String,
    pub album_id: String,
    pub name: String,
    pub description: String,
    pub original_ext: String,
    pub width: u32,
    pub height: u32,
    pub crop_meta: CropFocus,
    pub storage_provider: String,
    pub storage_key: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdatePhotoInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub album_id: Option<String>,
    pub crop_meta: Option<CropFocus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: i64,
    pub device_id: Option<String>,
    pub title: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub device_id: Option<String>,
    pub title: String,
    pub kind: String,
    pub calendar_type: String,
    pub year: Option<i32>,
    pub month: u32,
    pub day: u32,
    pub yearly: bool,
    pub leap_month: bool,
    pub missing_day: String,
    pub missing_month: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct WeatherTarget {
    pub city_name: String,
    pub lat: f64,
    pub lon: f64,
    pub timezone: String,
}

#[derive(Debug, Clone)]
pub struct WeatherCacheRecord {
    pub coord_key: String,
    pub city_name: String,
    pub payload_json: Option<String>,
    pub fetched_at: Option<String>,
    pub attempted_at: String,
    pub failed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncLogRecord {
    pub id: i64,
    pub sync_id: String,
    pub device_id: String,
    pub status: String,
    pub frame_sha256: Option<String>,
    pub battery_pct: Option<u8>,
    pub indoor_temp_c: Option<f32>,
    pub indoor_hum_pct: Option<f32>,
    pub detail: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateDeviceInput {
    pub id: String,
    pub name: String,
    pub sign_pubkey_hex: String,
    pub kx_pubkey_hex: String,
    pub timezone: Option<String>,
    pub weather_city_name: Option<String>,
    pub weather_lat: Option<f64>,
    pub weather_lon: Option<f64>,
    pub forecast_days: Option<u8>,
    pub display_mode: Option<String>,
    pub album_id: Option<String>,
    pub local_shared_code: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateDeviceInput {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub sign_pubkey_hex: Option<String>,
    pub kx_pubkey_hex: Option<String>,
    pub timezone: Option<String>,
    pub weather_city_name: Option<String>,
    pub weather_lat: Option<f64>,
    pub weather_lon: Option<f64>,
    pub forecast_days: Option<u8>,
    pub display_mode: Option<String>,
    pub album_id: Option<String>,
    pub selected_photo_id: Option<Option<String>>,
    pub rotation: Option<u16>,
    pub sleep_policy: Option<SleepPolicy>,
    pub local_shared_code: Option<String>,
    pub allow_local_photo: Option<bool>,
    pub lock_server_url: Option<bool>,
    pub shtc3_temp_offset_c: Option<f32>,
    pub show_indoor_sensor: Option<bool>,
    pub show_battery: Option<bool>,
    /// Empty string clears `target_fw_version`; non-empty string sets target OTA release version.
    pub target_fw_version: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateEventInput {
    pub device_id: Option<String>,
    pub title: String,
    pub kind: String,
    pub calendar_type: String,
    pub year: Option<i32>,
    pub month: u32,
    pub day: u32,
    pub yearly: bool,
    #[serde(default)]
    pub leap_month: bool,
    #[serde(default)]
    pub missing_day: String,
    #[serde(default)]
    pub missing_month: String,
}

pub struct Database {
    data_dir: PathBuf,
    photos_dir: PathBuf,
    thumbs_dir: PathBuf,
    qiniu_cache_dir: PathBuf,
    firmwares_dir: PathBuf,
    admin_token: String,
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(data_dir, fs::Permissions::from_mode(0o700));
        }

        let photos_dir = data_dir.join("photos");
        let thumbs_dir = data_dir.join("thumbs");
        let qiniu_cache_dir = data_dir.join("qiniu-cache");
        let firmwares_dir = data_dir.join("firmwares");
        fs::create_dir_all(&photos_dir)?;
        fs::create_dir_all(&thumbs_dir)?;
        fs::create_dir_all(&qiniu_cache_dir)?;
        fs::create_dir_all(&firmwares_dir)?;

        let admin_token = load_or_create_secret(&data_dir.join("admin-token.txt"), 24)?;

        let db_path = data_dir.join("calendar.sqlite3");
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;

        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS albums (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            INSERT OR IGNORE INTO albums (id, name, created_at)
            VALUES ('default', '家庭相册', datetime('now'));

            CREATE TABLE IF NOT EXISTS photos (
                id TEXT PRIMARY KEY,
                album_id TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                original_ext TEXT NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS devices (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                sign_pubkey_hex TEXT NOT NULL,
                kx_pubkey_hex TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                timezone TEXT NOT NULL DEFAULT 'Asia/Shanghai',
                weather_city_name TEXT NOT NULL DEFAULT '北京',
                weather_lat REAL NOT NULL DEFAULT 39.90,
                weather_lon REAL NOT NULL DEFAULT 116.40,
                forecast_days INTEGER NOT NULL DEFAULT 4,
                display_mode TEXT NOT NULL DEFAULT 'calendar',
                album_id TEXT NOT NULL DEFAULT 'default',
                selected_photo_id TEXT,
                rotation INTEGER NOT NULL DEFAULT 0,
                sleep_policy_json TEXT NOT NULL,
                local_policy_json TEXT NOT NULL,
                config_revision INTEGER NOT NULL DEFAULT 1,
                frame_sequence INTEGER NOT NULL DEFAULT 0,
                last_seen_at TEXT,
                telemetry_json TEXT,
                current_frame_sha256 TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                device_id TEXT,
                title TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                device_id TEXT,
                title TEXT NOT NULL,
                kind TEXT NOT NULL,
                calendar_type TEXT NOT NULL,
                year INTEGER,
                month INTEGER NOT NULL,
                day INTEGER NOT NULL,
                yearly INTEGER NOT NULL,
                leap_month INTEGER NOT NULL DEFAULT 0,
                missing_day TEXT NOT NULL DEFAULT '',
                missing_month TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS weather_cache (
                coord_key TEXT PRIMARY KEY,
                city_name TEXT NOT NULL,
                payload_json TEXT,
                fetched_at TEXT,
                attempted_at TEXT NOT NULL,
                failed INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS device_nonces (
                device_id TEXT NOT NULL,
                nonce TEXT NOT NULL,
                expires_at INTEGER NOT NULL,
                PRIMARY KEY (device_id, nonce)
            );
            CREATE INDEX IF NOT EXISTS idx_device_nonces_exp ON device_nonces(expires_at);

            CREATE TABLE IF NOT EXISTS sync_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                sync_id TEXT NOT NULL,
                device_id TEXT NOT NULL,
                status TEXT NOT NULL,
                frame_sha256 TEXT,
                battery_pct INTEGER,
                indoor_temp_c REAL,
                indoor_hum_pct REAL,
                detail TEXT,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_sync_logs_dev ON sync_logs(device_id, id DESC);

            CREATE TABLE IF NOT EXISTS city_geo_cache (
                city_name TEXT PRIMARY KEY,
                resolved_name TEXT NOT NULL,
                lat REAL NOT NULL,
                lon REAL NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS firmware_releases (
                id TEXT PRIMARY KEY,
                version TEXT NOT NULL UNIQUE,
                size_bytes INTEGER NOT NULL,
                sha256_hex TEXT NOT NULL,
                signature_hex TEXT NOT NULL,
                notes TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );
            "#,
        )?;

        ensure_column(
            &conn,
            "photos",
            "crop_meta_json",
            "TEXT NOT NULL DEFAULT '{}'",
        )?;
        ensure_column(
            &conn,
            "photos",
            "storage_provider",
            "TEXT NOT NULL DEFAULT 'local'",
        )?;
        ensure_column(
            &conn,
            "photos",
            "storage_key",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        ensure_column(
            &conn,
            "devices",
            "rotation_state_json",
            "TEXT NOT NULL DEFAULT '{}'",
        )?;
        ensure_column(&conn, "devices", "target_fw_version", "TEXT")?;

        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            photos_dir,
            thumbs_dir,
            qiniu_cache_dir,
            firmwares_dir,
            admin_token,
            conn: Mutex::new(conn),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn admin_token(&self) -> &str {
        &self.admin_token
    }

    pub fn photo_file_path(&self, photo: &PhotoRecord) -> PathBuf {
        self.photos_dir
            .join(format!("{}.{}", photo.id, photo.original_ext))
    }

    pub fn thumb_file_path(&self, photo_id: &str) -> PathBuf {
        self.thumbs_dir.join(format!("{photo_id}.jpg"))
    }

    pub fn qiniu_cache_file_path(&self, photo: &PhotoRecord) -> PathBuf {
        self.qiniu_cache_dir
            .join(format!("{}.{}", photo.id, photo.original_ext))
    }

    pub fn firmware_file_path(&self, id: &str) -> PathBuf {
        self.firmwares_dir.join(format!("{id}.bin"))
    }

    pub fn create_device(&self, input: CreateDeviceInput) -> Result<(DeviceRecord, Option<String>)> {
        let id = input.id.trim().to_string();
        if id.is_empty()
            || id.len() > 48
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(anyhow!("设备 ID 仅支持 1-48 位字母、数字、连字符与下划线"));
        }
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(anyhow!("设备名称不能为空"));
        }

        parse_uncompressed_pubkey_hex(&input.sign_pubkey_hex)
            .context("invalid sign_pubkey_hex")?;
        parse_uncompressed_pubkey_hex(&input.kx_pubkey_hex).context("invalid kx_pubkey_hex")?;

        let tz_str = input
            .timezone
            .as_deref()
            .unwrap_or("Asia/Shanghai")
            .trim()
            .to_string();
        tz_str
            .parse::<chrono_tz::Tz>()
            .map_err(|_| anyhow!("无效时区: {tz_str}"))?;

        let display_mode = input
            .display_mode
            .as_deref()
            .unwrap_or("calendar")
            .to_string();
        if display_mode != "calendar" && display_mode != "photo" {
            return Err(anyhow!("display_mode 必须为 calendar 或 photo"));
        }

        let weather_city_name = input
            .weather_city_name
            .unwrap_or_else(|| "北京".into())
            .trim()
            .to_string();
        let weather_lat = input.weather_lat.unwrap_or(39.90);
        let weather_lon = input.weather_lon.unwrap_or(116.40);
        if !(-90.0..=90.0).contains(&weather_lat) || !(-180.0..=180.0).contains(&weather_lon) {
            return Err(anyhow!("经纬度超出合法范围"));
        }
        let forecast_days = input.forecast_days.unwrap_or(4).clamp(1, 5);
        let album_id = input.album_id.unwrap_or_else(|| "default".into());

        let (plain_code_once, shared_code_hash) = match input
            .local_shared_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(code) => (None, hash_shared_code(code)),
            None => {
                let generated = generate_hex_token(4); // 8 hex chars
                let hash = hash_shared_code(&generated);
                (Some(generated), hash)
            }
        };

        let sleep_policy = SleepPolicy::default();
        let local_policy = LocalAdminPolicy {
            shared_code_hash,
            ..LocalAdminPolicy::default()
        };

        let now = Utc::now().to_rfc3339();
        let sleep_json = serde_json::to_string(&sleep_policy)?;
        let local_json = serde_json::to_string(&local_policy)?;
        let sign_hex = input.sign_pubkey_hex.trim().to_ascii_lowercase();
        let kx_hex = input.kx_pubkey_hex.trim().to_ascii_lowercase();

        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO devices (
                id, name, sign_pubkey_hex, kx_pubkey_hex, enabled,
                timezone, weather_city_name, weather_lat, weather_lon, forecast_days,
                display_mode, album_id, selected_photo_id, rotation,
                sleep_policy_json, local_policy_json, config_revision, frame_sequence,
                created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, 0, ?12, ?13, 1, 0, ?14, ?14)
            "#,
            params![
                id,
                name,
                sign_hex,
                kx_hex,
                tz_str,
                weather_city_name,
                weather_lat,
                weather_lon,
                forecast_days as i64,
                display_mode,
                album_id,
                sleep_json,
                local_json,
                now
            ],
        )?;
        drop(conn);

        let rec = self
            .get_device(&id)?
            .context("device missing immediately after insert")?;
        Ok((rec, plain_code_once))
    }

    pub fn list_devices(&self) -> Result<Vec<DeviceRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, sign_pubkey_hex, kx_pubkey_hex, enabled, timezone,
                    weather_city_name, weather_lat, weather_lon, forecast_days,
                    display_mode, album_id, selected_photo_id, rotation,
                    sleep_policy_json, local_policy_json, config_revision, frame_sequence,
                    last_seen_at, telemetry_json, current_frame_sha256, created_at, updated_at,
                    target_fw_version
             FROM devices ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_device)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_device(&self, id: &str) -> Result<Option<DeviceRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, sign_pubkey_hex, kx_pubkey_hex, enabled, timezone,
                    weather_city_name, weather_lat, weather_lon, forecast_days,
                    display_mode, album_id, selected_photo_id, rotation,
                    sleep_policy_json, local_policy_json, config_revision, frame_sequence,
                    last_seen_at, telemetry_json, current_frame_sha256, created_at, updated_at,
                    target_fw_version
             FROM devices WHERE id = ?1",
            params![id],
            row_to_device,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn update_device(&self, id: &str, patch: UpdateDeviceInput) -> Result<Option<DeviceRecord>> {
        let Some(mut dev) = self.get_device(id)? else {
            return Ok(None);
        };

        if let Some(name) = patch.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(anyhow!("设备名称不能为空"));
            }
            dev.name = trimmed.to_string();
        }
        if let Some(enabled) = patch.enabled {
            dev.enabled = enabled;
        }
        if let Some(sign_hex) = patch.sign_pubkey_hex {
            parse_uncompressed_pubkey_hex(&sign_hex).context("invalid sign_pubkey_hex")?;
            dev.sign_pubkey_hex = sign_hex.trim().to_ascii_lowercase();
        }
        if let Some(kx_hex) = patch.kx_pubkey_hex {
            parse_uncompressed_pubkey_hex(&kx_hex).context("invalid kx_pubkey_hex")?;
            dev.kx_pubkey_hex = kx_hex.trim().to_ascii_lowercase();
        }
        if let Some(tz) = patch.timezone {
            let trimmed = tz.trim();
            trimmed
                .parse::<chrono_tz::Tz>()
                .map_err(|_| anyhow!("无效时区: {trimmed}"))?;
            dev.timezone = trimmed.to_string();
        }
        if let Some(city) = patch.weather_city_name {
            let trimmed = city.trim();
            if trimmed.is_empty() {
                return Err(anyhow!("天气城市名不能为空"));
            }
            dev.weather_city_name = trimmed.to_string();
        }
        if let Some(lat) = patch.weather_lat {
            if !(-90.0..=90.0).contains(&lat) {
                return Err(anyhow!("纬度超出范围"));
            }
            dev.weather_lat = lat;
        }
        if let Some(lon) = patch.weather_lon {
            if !(-180.0..=180.0).contains(&lon) {
                return Err(anyhow!("经度超出范围"));
            }
            dev.weather_lon = lon;
        }
        if let Some(days) = patch.forecast_days {
            dev.forecast_days = days.clamp(1, 5);
        }
        if let Some(mode) = patch.display_mode {
            if mode != "calendar" && mode != "photo" {
                return Err(anyhow!("display_mode 必须为 calendar 或 photo"));
            }
            dev.display_mode = mode;
        }
        if let Some(album_id) = patch.album_id {
            dev.album_id = album_id;
        }
        if let Some(photo_opt) = patch.selected_photo_id {
            dev.selected_photo_id = photo_opt;
        }
        if let Some(rot) = patch.rotation {
            if !matches!(rot, 0 | 90 | 180 | 270) {
                return Err(anyhow!("rotation 必须为 0/90/180/270"));
            }
            dev.rotation = rot;
        }
        if let Some(sp) = patch.sleep_policy {
            dev.sleep_policy = sp;
        }
        if let Some(code) = patch
            .local_shared_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            dev.local_policy.shared_code_hash = hash_shared_code(code);
        }
        if let Some(allow) = patch.allow_local_photo {
            dev.local_policy.allow_local_photo = allow;
        }
        if let Some(lock) = patch.lock_server_url {
            dev.local_policy.lock_server_url = lock;
        }
        if let Some(offset) = patch.shtc3_temp_offset_c {
            if !offset.is_finite() || offset < -20.0 || offset > 20.0 {
                return Err(anyhow!("温度校准偏移量须在 -20 ~ +20 之间"));
            }
            dev.local_policy.shtc3_temp_offset_c = offset;
        }
        if let Some(show_indoor) = patch.show_indoor_sensor {
            dev.local_policy.show_indoor_sensor = show_indoor;
        }
        if let Some(show_bat) = patch.show_battery {
            dev.local_policy.show_battery = show_bat;
        }
        if let Some(target_raw) = patch.target_fw_version {
            let trimmed = target_raw.trim();
            if trimmed.is_empty() {
                dev.target_fw_version = None;
            } else {
                if self.get_firmware_by_version(trimmed)?.is_none() {
                    return Err(anyhow!("目标固件版本不存在: {trimmed}"));
                }
                dev.target_fw_version = Some(trimmed.to_string());
            }
        }

        dev.config_revision += 1;
        dev.updated_at = Utc::now().to_rfc3339();

        let sleep_json = serde_json::to_string(&dev.sleep_policy)?;
        let local_json = serde_json::to_string(&dev.local_policy)?;

        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            UPDATE devices SET
                name = ?2, enabled = ?3, sign_pubkey_hex = ?4, kx_pubkey_hex = ?5,
                timezone = ?6, weather_city_name = ?7, weather_lat = ?8, weather_lon = ?9,
                forecast_days = ?10, display_mode = ?11, album_id = ?12,
                selected_photo_id = ?13, rotation = ?14,
                sleep_policy_json = ?15, local_policy_json = ?16,
                config_revision = ?17, updated_at = ?18, target_fw_version = ?19
            WHERE id = ?1
            "#,
            params![
                dev.id,
                dev.name,
                if dev.enabled { 1 } else { 0 },
                dev.sign_pubkey_hex,
                dev.kx_pubkey_hex,
                dev.timezone,
                dev.weather_city_name,
                dev.weather_lat,
                dev.weather_lon,
                dev.forecast_days as i64,
                dev.display_mode,
                dev.album_id,
                dev.selected_photo_id,
                dev.rotation as i64,
                sleep_json,
                local_json,
                dev.config_revision as i64,
                dev.updated_at,
                dev.target_fw_version,
            ],
        )?;
        Ok(Some(dev))
    }

    pub fn create_firmware_release(
        &self,
        version: &str,
        bytes: &[u8],
        sha256_hex: &str,
        signature_hex: &str,
        notes: &str,
    ) -> Result<FirmwareReleaseRecord> {
        let ver = version.trim();
        if ver.is_empty()
            || ver.len() > 32
            || !ver
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        {
            return Err(anyhow!(
                "版本号仅支持 1-32 位字母、数字与 . _ + -（例如 0.3.0）"
            ));
        }
        if self.get_firmware_by_version(ver)?.is_some() {
            return Err(anyhow!("固件版本 {ver} 已存在，请使用新版本号或先删除旧包"));
        }

        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let bin_path = self.firmware_file_path(&id);
        let tmp_path = self.firmwares_dir.join(format!("{id}.bin.tmp"));
        fs::write(&tmp_path, bytes)?;
        fs::rename(&tmp_path, &bin_path)?;

        let conn = self.conn.lock().unwrap();
        let res = conn.execute(
            "INSERT INTO firmware_releases (id, version, size_bytes, sha256_hex, signature_hex, notes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                ver,
                bytes.len() as i64,
                sha256_hex.to_ascii_lowercase(),
                signature_hex.to_ascii_lowercase(),
                notes.trim(),
                now
            ],
        );
        if let Err(err) = res {
            let _ = fs::remove_file(&bin_path);
            return Err(err.into());
        }

        Ok(FirmwareReleaseRecord {
            id,
            version: ver.to_string(),
            size_bytes: bytes.len() as u64,
            sha256_hex: sha256_hex.to_ascii_lowercase(),
            signature_hex: signature_hex.to_ascii_lowercase(),
            notes: notes.trim().to_string(),
            created_at: now,
        })
    }

    pub fn list_firmware_releases(&self) -> Result<Vec<FirmwareReleaseRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, version, size_bytes, sha256_hex, signature_hex, notes, created_at
             FROM firmware_releases ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_firmware)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_firmware_by_version(&self, version: &str) -> Result<Option<FirmwareReleaseRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, version, size_bytes, sha256_hex, signature_hex, notes, created_at
             FROM firmware_releases WHERE version = ?1",
            params![version.trim()],
            row_to_firmware,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_firmware_by_id(&self, id: &str) -> Result<Option<FirmwareReleaseRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, version, size_bytes, sha256_hex, signature_hex, notes, created_at
             FROM firmware_releases WHERE id = ?1",
            params![id],
            row_to_firmware,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_firmware_release(&self, id: &str) -> Result<bool> {
        let Some(rec) = self.get_firmware_by_id(id)? else {
            return Ok(false);
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET target_fw_version = NULL WHERE target_fw_version = ?1",
            params![rec.version],
        )?;
        let rows = conn.execute("DELETE FROM firmware_releases WHERE id = ?1", params![id])?;
        drop(conn);
        let _ = fs::remove_file(self.firmware_file_path(id));
        Ok(rows > 0)
    }

    pub fn set_target_firmware(
        &self,
        device_id: Option<&str>,
        target_version: Option<&str>,
    ) -> Result<usize> {
        let normalized = target_version
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(ref ver) = normalized {
            if self.get_firmware_by_version(ver)?.is_none() {
                return Err(anyhow!("目标固件版本不存在: {ver}"));
            }
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let affected = if let Some(dev_id) = device_id {
            conn.execute(
                "UPDATE devices SET target_fw_version = ?2, updated_at = ?3 WHERE id = ?1",
                params![dev_id, normalized, now],
            )?
        } else {
            conn.execute(
                "UPDATE devices SET target_fw_version = ?1, updated_at = ?2",
                params![normalized, now],
            )?
        };
        Ok(affected)
    }

    pub fn delete_device(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute("DELETE FROM devices WHERE id = ?1", params![id])?;
        Ok(rows > 0)
    }

    /// Consume a request nonce atomically; returns `false` if replayed within window.
    pub fn consume_nonce(&self, device_id: &str, nonce: &str, now_ts: i64, ttl_secs: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM device_nonces WHERE device_id = ?1 AND expires_at < ?2",
            params![device_id, now_ts],
        )?;
        let inserted = conn.execute(
            "INSERT OR IGNORE INTO device_nonces (device_id, nonce, expires_at) VALUES (?1, ?2, ?3)",
            params![device_id, nonce, now_ts + ttl_secs],
        )?;
        Ok(inserted == 1)
    }

    pub fn bump_frame_sequence(&self, device_id: &str) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET frame_sequence = frame_sequence + 1 WHERE id = ?1",
            params![device_id],
        )?;
        let seq: i64 = conn.query_row(
            "SELECT frame_sequence FROM devices WHERE id = ?1",
            params![device_id],
            |r| r.get(0),
        )?;
        Ok(seq as u64)
    }

    pub fn record_device_sync(
        &self,
        device_id: &str,
        sync_id: &str,
        telemetry: &DeviceTelemetry,
        target_frame_sha: &str,
        status: &str,
        detail: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let tel_json = serde_json::to_string(telemetry)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET last_seen_at = ?2, telemetry_json = ?3, current_frame_sha256 = ?4, updated_at = ?2 WHERE id = ?1",
            params![device_id, now, tel_json, target_frame_sha],
        )?;
        conn.execute(
            "INSERT INTO sync_logs (sync_id, device_id, status, frame_sha256, battery_pct, indoor_temp_c, indoor_hum_pct, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                sync_id,
                device_id,
                status,
                target_frame_sha,
                telemetry.battery_pct.map(|v| v as i64),
                telemetry.indoor_temp_c.map(|v| v as f64),
                telemetry.indoor_hum_pct.map(|v| v as f64),
                detail,
                now
            ],
        )?;
        Ok(())
    }

    pub fn list_sync_logs(&self, device_id: &str, limit: usize) -> Result<Vec<SyncLogRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, sync_id, device_id, status, frame_sha256, battery_pct, indoor_temp_c, indoor_hum_pct, detail, created_at
             FROM sync_logs WHERE device_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![device_id, limit as i64], |r| {
            Ok(SyncLogRecord {
                id: r.get(0)?,
                sync_id: r.get(1)?,
                device_id: r.get(2)?,
                status: r.get(3)?,
                frame_sha256: r.get(4)?,
                battery_pct: r.get::<_, Option<i64>>(5)?.map(|v| v as u8),
                indoor_temp_c: r.get::<_, Option<f64>>(6)?.map(|v| v as f32),
                indoor_hum_pct: r.get::<_, Option<f64>>(7)?.map(|v| v as f32),
                detail: r.get(8)?,
                created_at: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn insert_photo(
        &self,
        album_id: &str,
        name: &str,
        description: &str,
        ext: &str,
        width: u32,
        height: u32,
        original_bytes: &[u8],
        thumb_bytes: &[u8],
    ) -> Result<PhotoRecord> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let crop_meta = CropFocus::default();
        let crop_json = serde_json::to_string(&crop_meta)?;
        let rec = PhotoRecord {
            id: id.clone(),
            album_id: album_id.to_string(),
            name: name.to_string(),
            description: description.to_string(),
            original_ext: ext.to_string(),
            width,
            height,
            crop_meta,
            storage_provider: "local".into(),
            storage_key: String::new(),
            created_at: now.clone(),
        };
        let orig_path = self.photo_file_path(&rec);
        let thumb_path = self.thumb_file_path(&id);
        fs::write(&orig_path, original_bytes)?;
        fs::write(&thumb_path, thumb_bytes)?;

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO albums (id, name, created_at) VALUES (?1, ?1, ?2)",
            params![album_id, now],
        )?;
        conn.execute(
            "INSERT INTO photos (id, album_id, name, description, original_ext, width, height, crop_meta_json, storage_provider, storage_key, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'local', '', ?9)",
            params![
                id,
                album_id,
                name,
                description,
                ext,
                width as i64,
                height as i64,
                crop_json,
                now
            ],
        )?;
        Ok(rec)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_remote_photo(
        &self,
        id: &str,
        album_id: &str,
        name: &str,
        description: &str,
        ext: &str,
        width: u32,
        height: u32,
        storage_provider: &str,
        storage_key: &str,
        thumb_bytes: &[u8],
    ) -> Result<PhotoRecord> {
        let now = Utc::now().to_rfc3339();
        let crop_meta = CropFocus::default();
        let crop_json = serde_json::to_string(&crop_meta)?;
        let rec = PhotoRecord {
            id: id.to_string(),
            album_id: album_id.to_string(),
            name: name.to_string(),
            description: description.to_string(),
            original_ext: ext.to_string(),
            width,
            height,
            crop_meta,
            storage_provider: storage_provider.to_string(),
            storage_key: storage_key.to_string(),
            created_at: now.clone(),
        };
        let thumb_path = self.thumb_file_path(id);
        fs::write(&thumb_path, thumb_bytes)?;

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO albums (id, name, created_at) VALUES (?1, ?1, ?2)",
            params![album_id, now],
        )?;
        conn.execute(
            "INSERT INTO photos (id, album_id, name, description, original_ext, width, height, crop_meta_json, storage_provider, storage_key, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                album_id,
                name,
                description,
                ext,
                width as i64,
                height as i64,
                crop_json,
                storage_provider,
                storage_key,
                now
            ],
        )?;
        Ok(rec)
    }

    pub fn list_albums(&self) -> Result<Vec<AlbumRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, created_at FROM albums ORDER BY CASE WHEN id = 'default' THEN 0 ELSE 1 END, created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(AlbumRecord {
                id: r.get(0)?,
                name: r.get(1)?,
                created_at: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn create_album(&self, id: &str, name: &str) -> Result<AlbumRecord> {
        let aid = id.trim().to_string();
        let aname = name.trim().to_string();
        if aid.is_empty()
            || aid.len() > 32
            || !aid
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(anyhow!("相册 ID 仅支持 1-32 位字母、数字、连字符和下划线"));
        }
        if aname.is_empty() || aname.chars().count() > 40 {
            return Err(anyhow!("相册名称需为 1-40 个字符"));
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO albums (id, name, created_at) VALUES (?1, ?2, ?3)",
            params![aid, aname, now],
        )?;
        Ok(AlbumRecord {
            id: aid,
            name: aname,
            created_at: now,
        })
    }

    pub fn delete_album(&self, id: &str) -> Result<bool> {
        if id == "default" {
            return Err(anyhow!("默认相册不可删除"));
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE photos SET album_id = 'default' WHERE album_id = ?1",
            params![id],
        )?;
        conn.execute(
            "UPDATE devices SET album_id = 'default', config_revision = config_revision + 1 WHERE album_id = ?1",
            params![id],
        )?;
        let rows = conn.execute("DELETE FROM albums WHERE id = ?1", params![id])?;
        Ok(rows > 0)
    }

    pub fn update_photo(&self, id: &str, patch: UpdatePhotoInput) -> Result<Option<PhotoRecord>> {
        let Some(mut photo) = self.get_photo(id)? else {
            return Ok(None);
        };
        if let Some(name) = patch.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(anyhow!("照片名称不能为空"));
            }
            photo.name = trimmed.to_string();
        }
        if let Some(desc) = patch.description {
            photo.description = desc.trim().to_string();
        }
        if let Some(aid) = patch.album_id {
            let trimmed = aid.trim();
            if trimmed.is_empty() {
                return Err(anyhow!("相册 ID 不能为空"));
            }
            photo.album_id = trimmed.to_string();
        }
        if let Some(mut cm) = patch.crop_meta {
            cm.focus_x = cm.focus_x.clamp(0.0, 1.0);
            cm.focus_y = cm.focus_y.clamp(0.0, 1.0);
            photo.crop_meta = cm;
        }
        let crop_json = serde_json::to_string(&photo.crop_meta)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO albums (id, name, created_at) VALUES (?1, ?1, ?2)",
            params![photo.album_id, now],
        )?;
        conn.execute(
            "UPDATE photos SET name = ?2, description = ?3, album_id = ?4, crop_meta_json = ?5 WHERE id = ?1",
            params![photo.id, photo.name, photo.description, photo.album_id, crop_json],
        )?;
        Ok(Some(photo))
    }

    pub fn list_telemetry_history(&self, device_id: &str, limit: usize) -> Result<Vec<SyncLogRecord>> {
        let mut logs = self.list_sync_logs(device_id, limit)?;
        logs.reverse();
        Ok(logs)
    }

    pub fn list_photos(&self, album_id: Option<&str>) -> Result<Vec<PhotoRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(aid) = album_id {
            let mut stmt = conn.prepare(
                "SELECT id, album_id, name, description, original_ext, width, height, crop_meta_json, storage_provider, storage_key, created_at
                 FROM photos WHERE album_id = ?1 ORDER BY created_at DESC",
            )?;
            for row in stmt.query_map(params![aid], row_to_photo)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, album_id, name, description, original_ext, width, height, crop_meta_json, storage_provider, storage_key, created_at
                 FROM photos ORDER BY created_at DESC",
            )?;
            for row in stmt.query_map([], row_to_photo)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn get_photo(&self, id: &str) -> Result<Option<PhotoRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, album_id, name, description, original_ext, width, height, crop_meta_json, storage_provider, storage_key, created_at
             FROM photos WHERE id = ?1",
            params![id],
            row_to_photo,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_photo(&self, id: &str) -> Result<bool> {
        let Some(photo) = self.get_photo(id)? else {
            return Ok(false);
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET selected_photo_id = NULL WHERE selected_photo_id = ?1",
            params![id],
        )?;
        let rows = conn.execute("DELETE FROM photos WHERE id = ?1", params![id])?;
        drop(conn);
        let _ = fs::remove_file(self.photo_file_path(&photo));
        let _ = fs::remove_file(self.thumb_file_path(id));
        let _ = fs::remove_file(self.qiniu_cache_file_path(&photo));
        Ok(rows > 0)
    }

    /// Resolve the photo to render on a given device for a given local date.
    /// Uses non-repeating per-round album rotation when no photo is pinned.
    pub fn resolve_photo_for_device(
        &self,
        device: &DeviceRecord,
        local_day: chrono::NaiveDate,
    ) -> Result<Option<PhotoRecord>> {
        if let Some(ref pid) = device.selected_photo_id {
            if let Some(photo) = self.get_photo(pid)? {
                return Ok(Some(photo));
            }
        }
        let mut photos = self.list_photos(Some(&device.album_id))?;
        if photos.is_empty() {
            return Ok(None);
        }
        photos.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
        let day_str = local_day.format("%Y-%m-%d").to_string();

        let raw_state: Option<String> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT rotation_state_json FROM devices WHERE id = ?1",
                params![device.id],
                |r| r.get(0),
            )
            .optional()?
        };
        let mut state: RotationState = raw_state
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();

        if state.day == day_str {
            if let Some(ref pid) = state.photo_id {
                if let Some(found) = photos.iter().find(|p| &p.id == pid) {
                    return Ok(Some(found.clone()));
                }
            }
        }

        // Advance rotation when day changes or current photo vanished.
        let valid_ids: std::collections::HashSet<&str> =
            photos.iter().map(|p| p.id.as_str()).collect();
        state.used.retain(|id| valid_ids.contains(id.as_str()));

        let mut remaining: Vec<&PhotoRecord> = photos
            .iter()
            .filter(|p| !state.used.iter().any(|u| u == &p.id))
            .collect();
        if remaining.is_empty() {
            state.used.clear();
            remaining = photos.iter().collect();
            if remaining.len() > 1 {
                if let Some(ref prev) = state.photo_id {
                    remaining.retain(|p| &p.id != prev);
                }
            }
        }

        use sha2::{Digest, Sha256};
        let seed = Sha256::digest(format!("{}:{}", device.id, day_str).as_bytes());
        let pick_idx = (u32::from_be_bytes(seed[..4].try_into().unwrap()) as usize) % remaining.len();
        let chosen = remaining[pick_idx].clone();

        state.day = day_str;
        state.photo_id = Some(chosen.id.clone());
        state.used.push(chosen.id.clone());

        let state_json = serde_json::to_string(&state)?;
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE devices SET rotation_state_json = ?2 WHERE id = ?1",
            params![device.id, state_json],
        );

        Ok(Some(chosen))
    }

    pub fn add_task(&self, device_id: Option<&str>, title: &str) -> Result<TaskRecord> {
        let cleaned = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() || cleaned.chars().count() > 60 {
            return Err(anyhow!("待办内容需为 1-60 个字符"));
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO tasks (device_id, title, created_at) VALUES (?1, ?2, ?3)",
            params![device_id, cleaned, now],
        )?;
        let id = conn.last_insert_rowid();
        Ok(TaskRecord {
            id,
            device_id: device_id.map(str::to_string),
            title: cleaned,
            created_at: now,
        })
    }

    pub fn list_tasks_for_device(&self, device_id: Option<&str>) -> Result<Vec<TaskRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(did) = device_id {
            let mut stmt = conn.prepare(
                "SELECT id, device_id, title, created_at FROM tasks
                 WHERE device_id IS NULL OR device_id = ?1
                 ORDER BY CASE WHEN device_id IS NOT NULL THEN 0 ELSE 1 END, id DESC",
            )?;
            for row in stmt.query_map(params![did], row_to_task)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, device_id, title, created_at FROM tasks ORDER BY id DESC",
            )?;
            for row in stmt.query_map([], row_to_task)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn delete_task(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])? > 0)
    }

    pub fn add_event(&self, input: CreateEventInput) -> Result<EventRecord> {
        let title = input.title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            return Err(anyhow!("日期名称不能为空"));
        }
        if !matches!(input.kind.as_str(), "birthday" | "anniversary" | "homecoming") {
            return Err(anyhow!("无效日期类型"));
        }
        if !matches!(input.calendar_type.as_str(), "solar" | "lunar") {
            return Err(anyhow!("calendar_type 必须为 solar 或 lunar"));
        }
        if !(1..=12).contains(&input.month) || !(1..=31).contains(&input.day) {
            return Err(anyhow!("月日超出合法范围"));
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO events (device_id, title, kind, calendar_type, year, month, day, yearly, leap_month, missing_day, missing_month, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                input.device_id,
                title,
                input.kind,
                input.calendar_type,
                input.year,
                input.month as i64,
                input.day as i64,
                if input.yearly { 1 } else { 0 },
                if input.leap_month { 1 } else { 0 },
                input.missing_day,
                input.missing_month,
                now
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(EventRecord {
            id,
            device_id: input.device_id,
            title,
            kind: input.kind,
            calendar_type: input.calendar_type,
            year: input.year,
            month: input.month,
            day: input.day,
            yearly: input.yearly,
            leap_month: input.leap_month,
            missing_day: input.missing_day,
            missing_month: input.missing_month,
            created_at: now,
        })
    }

    pub fn list_events_for_device(&self, device_id: Option<&str>) -> Result<Vec<EventRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(did) = device_id {
            let mut stmt = conn.prepare(
                "SELECT id, device_id, title, kind, calendar_type, year, month, day, yearly, leap_month, missing_day, missing_month, created_at
                 FROM events WHERE device_id IS NULL OR device_id = ?1 ORDER BY id ASC",
            )?;
            for row in stmt.query_map(params![did], row_to_event)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, device_id, title, kind, calendar_type, year, month, day, yearly, leap_month, missing_day, missing_month, created_at
                 FROM events ORDER BY id ASC",
            )?;
            for row in stmt.query_map([], row_to_event)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn delete_event(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM events WHERE id = ?1", params![id])? > 0)
    }

    pub fn list_distinct_weather_targets(&self) -> Result<Vec<WeatherTarget>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT weather_city_name, weather_lat, weather_lon, timezone
             FROM devices WHERE enabled = 1",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(WeatherTarget {
                city_name: r.get(0)?,
                lat: r.get(1)?,
                lon: r.get(2)?,
                timezone: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn save_weather_result(
        &self,
        key: &str,
        city_name: &str,
        payload_json: Option<&str>,
        attempted_at: &str,
        failed: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(payload) = payload_json {
            conn.execute(
                "INSERT INTO weather_cache (coord_key, city_name, payload_json, fetched_at, attempted_at, failed)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5)
                 ON CONFLICT(coord_key) DO UPDATE SET
                   city_name = excluded.city_name,
                   payload_json = excluded.payload_json,
                   fetched_at = excluded.fetched_at,
                   attempted_at = excluded.attempted_at,
                   failed = excluded.failed",
                params![key, city_name, payload, attempted_at, if failed { 1 } else { 0 }],
            )?;
        } else {
            conn.execute(
                "INSERT INTO weather_cache (coord_key, city_name, payload_json, fetched_at, attempted_at, failed)
                 VALUES (?1, ?2, NULL, NULL, ?3, 1)
                 ON CONFLICT(coord_key) DO UPDATE SET
                   attempted_at = excluded.attempted_at,
                   failed = 1",
                params![key, city_name, attempted_at],
            )?;
        }
        Ok(())
    }

    pub fn get_weather_for_device(&self, dev: &DeviceRecord) -> Result<Option<WeatherCacheRecord>> {
        let key = coord_key(dev.weather_lat, dev.weather_lon);
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT coord_key, city_name, payload_json, fetched_at, attempted_at, failed
             FROM weather_cache WHERE coord_key = ?1",
            params![key],
            |r| {
                Ok(WeatherCacheRecord {
                    coord_key: r.get(0)?,
                    city_name: r.get(1)?,
                    payload_json: r.get(2)?,
                    fetched_at: r.get(3)?,
                    attempted_at: r.get(4)?,
                    failed: r.get::<_, i64>(5)? != 0,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_cached_city_geo(&self, city_name: &str) -> Result<Option<(String, f64, f64)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT resolved_name, lat, lon FROM city_geo_cache WHERE city_name = ?1",
            params![city_name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn save_cached_city_geo(
        &self,
        city_name: &str,
        resolved_name: &str,
        lat: f64,
        lon: f64,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO city_geo_cache (city_name, resolved_name, lat, lon, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(city_name) DO UPDATE SET
               resolved_name = excluded.resolved_name,
               lat = excluded.lat,
               lon = excluded.lon,
               updated_at = excluded.updated_at",
            params![city_name, resolved_name, lat, lon, now],
        )?;
        Ok(())
    }
}

fn load_or_create_secret(path: &Path, byte_len: usize) -> Result<String> {
    if !path.exists() {
        let token = generate_hex_token(byte_len);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        match opts.open(path) {
            Ok(mut f) => {
                writeln!(f, "{token}")?;
                f.sync_all()?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    let text = fs::read_to_string(path)?.trim().to_string();
    if text.is_empty() {
        return Err(anyhow!("secret file {} is empty", path.display()));
    }
    Ok(text)
}

fn row_to_device(r: &rusqlite::Row) -> rusqlite::Result<DeviceRecord> {
    let sleep_json: String = r.get(14)?;
    let local_json: String = r.get(15)?;
    let telemetry_json: Option<String> = r.get(19)?;
    let sleep_policy = serde_json::from_str(&sleep_json).unwrap_or_default();
    let local_policy = serde_json::from_str(&local_json).unwrap_or_default();
    let telemetry = telemetry_json.and_then(|s| serde_json::from_str(&s).ok());
    Ok(DeviceRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        sign_pubkey_hex: r.get(2)?,
        kx_pubkey_hex: r.get(3)?,
        enabled: r.get::<_, i64>(4)? != 0,
        timezone: r.get(5)?,
        weather_city_name: r.get(6)?,
        weather_lat: r.get(7)?,
        weather_lon: r.get(8)?,
        forecast_days: (r.get::<_, i64>(9)? as u8).clamp(1, 5),
        display_mode: r.get(10)?,
        album_id: r.get(11)?,
        selected_photo_id: r.get(12)?,
        rotation: r.get::<_, i64>(13)? as u16,
        sleep_policy,
        local_policy,
        config_revision: r.get::<_, i64>(16)? as u64,
        frame_sequence: r.get::<_, i64>(17)? as u64,
        last_seen_at: r.get(18)?,
        telemetry,
        current_frame_sha256: r.get(20)?,
        created_at: r.get(21)?,
        updated_at: r.get(22)?,
        target_fw_version: r.get(23)?,
    })
}

fn row_to_firmware(r: &rusqlite::Row) -> rusqlite::Result<FirmwareReleaseRecord> {
    Ok(FirmwareReleaseRecord {
        id: r.get(0)?,
        version: r.get(1)?,
        size_bytes: r.get::<_, i64>(2)? as u64,
        sha256_hex: r.get(3)?,
        signature_hex: r.get(4)?,
        notes: r.get(5)?,
        created_at: r.get(6)?,
    })
}

fn ensure_column(conn: &Connection, table: &str, col: &str, ddl_type: &str) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut exists = false;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for row in rows {
        if row? == col {
            exists = true;
            break;
        }
    }
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {col} {ddl_type}"),
            [],
        )?;
    }
    Ok(())
}

fn row_to_photo(r: &rusqlite::Row) -> rusqlite::Result<PhotoRecord> {
    let crop_json: String = r.get(7)?;
    let crop_meta: CropFocus = serde_json::from_str(&crop_json).unwrap_or_default();
    Ok(PhotoRecord {
        id: r.get(0)?,
        album_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        original_ext: r.get(4)?,
        width: r.get::<_, i64>(5)? as u32,
        height: r.get::<_, i64>(6)? as u32,
        crop_meta,
        storage_provider: r.get(8)?,
        storage_key: r.get(9)?,
        created_at: r.get(10)?,
    })
}

fn row_to_task(r: &rusqlite::Row) -> rusqlite::Result<TaskRecord> {
    Ok(TaskRecord {
        id: r.get(0)?,
        device_id: r.get(1)?,
        title: r.get(2)?,
        created_at: r.get(3)?,
    })
}

fn row_to_event(r: &rusqlite::Row) -> rusqlite::Result<EventRecord> {
    Ok(EventRecord {
        id: r.get(0)?,
        device_id: r.get(1)?,
        title: r.get(2)?,
        kind: r.get(3)?,
        calendar_type: r.get(4)?,
        year: r.get(5)?,
        month: r.get::<_, i64>(6)? as u32,
        day: r.get::<_, i64>(7)? as u32,
        yearly: r.get::<_, i64>(8)? != 0,
        leap_month: r.get::<_, i64>(9)? != 0,
        missing_day: r.get(10)?,
        missing_month: r.get(11)?,
        created_at: r.get(12)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use p256::ecdsa::SigningKey;
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    use p256::SecretKey;
    use rand::rngs::OsRng;
    use tempfile::tempdir;

    #[test]
    fn album_crud_photo_crop_and_non_repeating_rotation() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();

        let album = db.create_album("travel", "旅行相册").unwrap();
        assert_eq!(album.id, "travel");

        let sign_sk = SigningKey::random(&mut OsRng);
        let kx_sk = SecretKey::random(&mut OsRng);
        let sign_pk = hex::encode(sign_sk.verifying_key().to_encoded_point(false).as_bytes());
        let kx_pk = hex::encode(kx_sk.public_key().to_encoded_point(false).as_bytes());

        let (dev, _) = db
            .create_device(CreateDeviceInput {
                id: "dev-rot".into(),
                name: "测试机".into(),
                sign_pubkey_hex: sign_pk,
                kx_pubkey_hex: kx_pk,
                timezone: None,
                weather_city_name: None,
                weather_lat: None,
                weather_lon: None,
                forecast_days: None,
                display_mode: None,
                album_id: Some("travel".into()),
                local_shared_code: None,
            })
            .unwrap();

        let p1 = db
            .insert_photo("travel", "A", "", "png", 100, 100, b"1", b"t1")
            .unwrap();
        let p2 = db
            .insert_photo("travel", "B", "", "png", 100, 100, b"2", b"t2")
            .unwrap();
        let p3 = db
            .insert_photo("travel", "C", "", "png", 100, 100, b"3", b"t3")
            .unwrap();

        let updated = db
            .update_photo(
                &p1.id,
                UpdatePhotoInput {
                    name: Some("A-更新".into()),
                    crop_meta: Some(CropFocus {
                        focus_x: 0.25,
                        focus_y: 0.75,
                        mode: "manual".into(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "A-更新");
        assert!((updated.crop_meta.focus_y - 0.75).abs() < 1e-5);

        let d1 = db
            .resolve_photo_for_device(&dev, NaiveDate::from_ymd_opt(2026, 11, 22).unwrap())
            .unwrap()
            .unwrap();
        // Same day remains deterministic
        let d1_again = db
            .resolve_photo_for_device(&dev, NaiveDate::from_ymd_opt(2026, 11, 22).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(d1.id, d1_again.id);

        let d2 = db
            .resolve_photo_for_device(&dev, NaiveDate::from_ymd_opt(2026, 11, 23).unwrap())
            .unwrap()
            .unwrap();
        let d3 = db
            .resolve_photo_for_device(&dev, NaiveDate::from_ymd_opt(2026, 11, 24).unwrap())
            .unwrap()
            .unwrap();
        let seen = std::collections::HashSet::from([d1.id, d2.id, d3.id]);
        assert_eq!(seen.len(), 3);
        assert!(seen.contains(&p1.id) && seen.contains(&p2.id) && seen.contains(&p3.id));

        // Deleting non-default album moves photos & devices back to default
        assert!(db.delete_album("travel").unwrap());
        assert_eq!(db.get_photo(&p1.id).unwrap().unwrap().album_id, "default");
        assert_eq!(db.get_device("dev-rot").unwrap().unwrap().album_id, "default");
    }
}
