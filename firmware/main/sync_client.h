#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include "nvs_store.h"

namespace app {

constexpr char kFirmwareVersion[] = "0.3.1";

struct SyncRequestTelemetry {
    std::string displayed_sha256;
    std::string last_sync_id;
    std::string last_sync_status;
    std::string wake_reason;
    uint16_t battery_mv = 0;
    uint8_t battery_pct = 0;
    bool charging = false;
    int rssi = 0;
    float indoor_temp_c = 0.0f;
    float indoor_hum_pct = 0.0f;
    bool has_indoor = false;
    uint64_t local_config_revision = 0;
};

struct OtaOffer {
    bool available = false;
    std::string version;
    uint64_t size_bytes = 0;
    std::string sha256_hex;
    std::string signature_hex;
};

struct SyncResult {
    bool ok = false;
    bool has_new_frame = false;
    uint64_t sleep_seconds = 3600;
    uint64_t server_config_revision = 0;
    uint16_t rotation = 180;
    std::string sync_id;
    std::string frame_sha256;
    std::vector<uint8_t> palette4_wire; // 192,054 bytes when has_new_frame == true
    OtaOffer ota;
};

/// Perform 1-RTT signed & encrypted device sync against the server.
SyncResult perform_sync(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const uint8_t server_sign_pub65[65],
    const SyncRequestTelemetry& telemetry);

/// Fetch and verify/decrypt server-authoritative remote configuration.
bool fetch_and_apply_config(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const uint8_t server_sign_pub65[65],
    NvsStore& store,
    uint64_t min_revision);

/// Report panel/display errors to `/api/v1/device/report`.
bool report_device_status(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const std::string& sync_id,
    const std::string& status,
    const std::string& detail);

/// Verify signed OTA manifest, stream binary into next OTA slot, verify SHA-256,
/// and switch boot partition (caller handles Wi-Fi teardown and esp_restart).
bool perform_signed_ota_update(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const uint8_t server_sign_pub65[65],
    const OtaOffer& offer,
    std::string& out_error);

} // namespace app
