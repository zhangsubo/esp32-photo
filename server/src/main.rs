use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use clap::{Parser, Subcommand};
use p256::ecdsa::SigningKey;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::SecretKey;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

use esp32_photo_server::api::{build_router, AppState, DEFAULT_PLATFORM_NAME};
use esp32_photo_server::crypto::{
    hash_shared_code, parse_verifying_key_hex, seal_envelope, sign_ota_manifest,
    verify_device_request, EnvelopePayloadType, ServerKeys,
};
use esp32_photo_server::db::{Database, DeviceRecord, DeviceTelemetry, LocalAdminPolicy};
use esp32_photo_server::palette::encode_palette4;
use esp32_photo_server::qiniu::QiniuConfig;
use esp32_photo_server::render::{RenderInput, Renderer};
use esp32_photo_server::schedule::SleepPolicy;
use esp32_photo_server::weather::{weather_refresh_loop, DailyForecastView, WeatherView};

#[derive(Parser)]
#[command(name = "esp32-photo-server", about = "ESP32 Photo 电子相框管理平台服务端")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the HTTP/API server and background weather scheduler
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8765)]
        port: u16,
        #[arg(long, default_value = "../data")]
        data_dir: PathBuf,
        /// Platform display name shown in the Web console (also configurable via ESP_PHOTO_PLATFORM_NAME)
        #[arg(long)]
        platform_name: Option<String>,
    },
    /// Render a standalone 800x480 sample PNG frame for layout verification
    RenderSample {
        #[arg(long, default_value = "../output/sample.png")]
        output: PathBuf,
        #[arg(long)]
        photo: Option<PathBuf>,
        #[arg(long, default_value = "calendar")]
        mode: String,
    },
    /// Export the server P-256 public key C header for firmware compilation
    ExportServerKey {
        #[arg(long, default_value = "../data")]
        data_dir: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Cross-language (Rust <-> C++17 firmware) crypto & protocol interop test helpers
    Interop {
        #[command(subcommand)]
        action: InteropAction,
    },
}

#[derive(Subcommand)]
enum InteropAction {
    /// Generate dynamic runtime test keys + EPF1 frame & config envelopes for C++17 verification
    Generate {
        #[arg(long)]
        out_dir: PathBuf,
    },
    /// Verify a device HTTP request signature produced by the C++17 request_signer
    VerifyReq {
        #[arg(long)]
        pubkey_hex: String,
        #[arg(long)]
        method: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        device_id: String,
        #[arg(long)]
        timestamp: i64,
        #[arg(long)]
        nonce: String,
        #[arg(long)]
        body_file: PathBuf,
        #[arg(long)]
        signature_b64: String,
    },
}

fn sample_device_and_weather(mode: String) -> (DeviceRecord, WeatherView) {
    let now = Utc::now();
    let dev = DeviceRecord {
        id: "sample-frame".into(),
        name: "样张相框".into(),
        sign_pubkey_hex: String::new(),
        kx_pubkey_hex: String::new(),
        enabled: true,
        timezone: "Asia/Shanghai".into(),
        weather_city_name: "杭州".into(),
        weather_lat: 30.27,
        weather_lon: 120.16,
        forecast_days: 4,
        display_mode: mode,
        album_id: "default".into(),
        selected_photo_id: None,
        rotation: 0,
        sleep_policy: SleepPolicy::default(),
        local_policy: LocalAdminPolicy::default(),
        config_revision: 1,
        frame_sequence: 0,
        last_seen_at: None,
        telemetry: Some(DeviceTelemetry {
            battery_mv: Some(3980),
            battery_pct: Some(78),
            charging: Some(false),
            rssi: Some(-60),
            indoor_temp_c: Some(23.4),
            indoor_hum_pct: Some(48.0),
            wake_reason: Some("timer".into()),
            fw_version: Some("0.1.0".into()),
            displayed_sha256: None,
            last_sync_id: None,
            last_sync_status: None,
            local_config_revision: Some(1),
            reported_at: now.to_rfc3339(),
        }),
        current_frame_sha256: None,
        target_fw_version: None,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let weather = WeatherView {
        city: "杭州".into(),
        available: true,
        stale: false,
        current_temp: "17°".into(),
        current_condition: "晴间多云".into(),
        current_code: 1,
        daily: vec![
            DailyForecastView {
                date: "2026-11-22".into(),
                weekday_label: "今天".into(),
                weather_code: 1,
                condition: "晴间多云".into(),
                temp_min: 9,
                temp_max: 18,
                temp_range: "9/18°".into(),
            },
            DailyForecastView {
                date: "2026-11-23".into(),
                weekday_label: "明天".into(),
                weather_code: 61,
                condition: "小雨".into(),
                temp_min: 8,
                temp_max: 15,
                temp_range: "8/15°".into(),
            },
            DailyForecastView {
                date: "2026-11-24".into(),
                weekday_label: "周二".into(),
                weather_code: 3,
                condition: "阴".into(),
                temp_min: 7,
                temp_max: 14,
                temp_range: "7/14°".into(),
            },
            DailyForecastView {
                date: "2026-11-25".into(),
                weekday_label: "周三".into(),
                weather_code: 0,
                condition: "晴".into(),
                temp_min: 6,
                temp_max: 17,
                temp_range: "6/17°".into(),
            },
        ],
    };
    (dev, weather)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Serve {
            host,
            port,
            data_dir,
            platform_name,
        } => {
            let platform_name = platform_name
                .or_else(|| std::env::var("ESP_PHOTO_PLATFORM_NAME").ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| DEFAULT_PLATFORM_NAME.to_string());

            let db = Arc::new(Database::open(&data_dir)?);
            let keys = Arc::new(ServerKeys::load_or_create(&data_dir)?);
            let renderer = Arc::new(Renderer::new()?);
            let qiniu = QiniuConfig::from_env()?.map(Arc::new);
            let http_client = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()?;

            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let weather_task = tokio::spawn(weather_refresh_loop(
                db.clone(),
                http_client.clone(),
                shutdown_rx,
            ));

            let app = build_router(AppState {
                db: db.clone(),
                keys: keys.clone(),
                renderer,
                http_client,
                qiniu: qiniu.clone(),
                platform_name: platform_name.clone(),
            });

            let addr: SocketAddr = format!("{host}:{port}").parse()?;
            let listener = tokio::net::TcpListener::bind(addr).await?;
            info!(
                "{}服务端 listening on http://{} (data_dir={})",
                platform_name,
                addr,
                data_dir.display()
            );
            if let Some(ref q) = qiniu {
                info!(
                    "qiniu private bucket enabled: bucket={}, domain={}, prefix={}, ttl={}s",
                    q.bucket, q.domain, q.key_prefix, q.link_ttl_secs
                );
            } else {
                info!("album storage mode: local filesystem (QINIU_* env vars not set)");
            }
            info!(
                "admin token stored in: {}",
                data_dir.join("admin-token.txt").display()
            );
            info!("server signing public key hex: {}", keys.public_key_hex());

            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;

            let _ = shutdown_tx.send(true);
            let _ = weather_task.await;
        }
        Commands::RenderSample {
            output,
            photo,
            mode,
        } => {
            let renderer = Renderer::new()?;
            let now = Utc::now();
            let (dev, weather) = sample_device_and_weather(mode);
            let img = renderer.render_device_frame(&RenderInput {
                device: &dev,
                now_utc: now,
                weather: &weather,
                photo_path: photo.as_deref(),
                photo_crop: None,
                tasks: &[],
                events: &[],
            })?;
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            img.save(&output)?;
            println!("Rendered {} ({}x{})", output.display(), img.width(), img.height());
        }
        Commands::ExportServerKey { data_dir, output } => {
            let keys = ServerKeys::load_or_create(&data_dir)?;
            let header = keys.render_c_header();
            if let Some(out) = output {
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&out, &header)?;
                println!("Wrote {}", out.display());
            } else {
                print!("{header}");
            }
        }
        Commands::Interop { action } => match action {
            InteropAction::Generate { out_dir } => {
                fs::create_dir_all(&out_dir)?;
                let server = ServerKeys::from_signing_key(SigningKey::random(&mut OsRng));
                let dev_kx_sk = SecretKey::random(&mut OsRng);
                let dev_kx_pk = dev_kx_sk.public_key();
                let dev_kx_priv_hex = hex::encode(dev_kx_sk.to_bytes());
                let dev_kx_pub_hex = hex::encode(dev_kx_pk.to_encoded_point(false).as_bytes());
                let device_id = "interop-frame-01";

                let renderer = Renderer::new()?;
                let (dev, weather) = sample_device_and_weather("calendar".into());
                let rgb = renderer.render_device_frame(&RenderInput {
                    device: &dev,
                    now_utc: Utc::now(),
                    weather: &weather,
                    photo_path: None,
                    photo_crop: None,
                    tasks: &[],
                    events: &[],
                })?;
                let (palette4_bytes, frame_sha) = encode_palette4(&rgb)?;
                let frame_seq = 7u64;
                let frame_env = seal_envelope(
                    server.signing_key(),
                    device_id,
                    &dev_kx_pk,
                    EnvelopePayloadType::Palette4Frame,
                    1_700_000_000,
                    frame_seq,
                    &palette4_bytes,
                )?;

                let shared_code = "952700";
                let cfg_json = serde_json::json!({
                    "authority": "server_override",
                    "device_id": device_id,
                    "config_revision": 3,
                    "timezone": "Asia/Shanghai",
                    "display_mode": "calendar",
                    "rotation": 180,
                    "weather_city": { "name": "深圳", "lat": 22.54, "lon": 114.05, "forecast_days": 4 },
                    "local_admin_policy": {
                        "shared_code_hash": hash_shared_code(shared_code),
                        "allow_local_photo": false,
                        "lock_server_url": true,
                        "shtc3_temp_offset_c": -4.0,
                        "show_indoor_sensor": true,
                        "show_battery": true
                    }
                });
                let cfg_bytes = serde_json::to_vec(&cfg_json)?;
                let cfg_seq = 3u64;
                let cfg_env = seal_envelope(
                    server.signing_key(),
                    device_id,
                    &dev_kx_pk,
                    EnvelopePayloadType::RemoteConfigJson,
                    1_700_000_001,
                    cfg_seq,
                    &cfg_bytes,
                )?;

                fs::write(out_dir.join("frame.epf1"), &frame_env)?;
                fs::write(out_dir.join("expected_frame.bin"), &palette4_bytes)?;
                fs::write(out_dir.join("config.epf1"), &cfg_env)?;
                fs::write(out_dir.join("expected_config.json"), &cfg_bytes)?;
                let ota_version = "0.3.0";
                let ota_size_bytes = 1_096_800u64;
                let ota_sha256_hex = hex::encode(Sha256::digest(b"esp32-photo-ota-interop-payload"));
                let ota_signature_hex = sign_ota_manifest(
                    server.signing_key(),
                    ota_version,
                    ota_size_bytes,
                    &ota_sha256_hex,
                );
                let fixture = serde_json::json!({
                    "device_id": device_id,
                    "server_sign_pub_hex": server.public_key_hex(),
                    "dev_kx_priv_hex": dev_kx_priv_hex,
                    "dev_kx_pub_hex": dev_kx_pub_hex,
                    "expected_frame_sha256": hex::encode(frame_sha),
                    "expected_shared_code": shared_code,
                    "frame_seq": frame_seq,
                    "config_seq": cfg_seq,
                    "ota_version": ota_version,
                    "ota_size_bytes": ota_size_bytes.to_string(),
                    "ota_sha256_hex": ota_sha256_hex,
                    "ota_signature_hex": ota_signature_hex,
                });
                fs::write(out_dir.join("fixture.json"), serde_json::to_string_pretty(&fixture)?)?;
                println!("Generated interop fixtures in {}", out_dir.display());
            }
            InteropAction::VerifyReq {
                pubkey_hex,
                method,
                path,
                device_id,
                timestamp,
                nonce,
                body_file,
                signature_b64,
            } => {
                let vk = parse_verifying_key_hex(&pubkey_hex)?;
                let body = fs::read(&body_file)?;
                verify_device_request(
                    &vk,
                    &method,
                    &path,
                    &device_id,
                    timestamp,
                    &nonce,
                    &body,
                    &signature_b64,
                )?;
                println!("OK");
            }
        },
    }
    Ok(())
}
