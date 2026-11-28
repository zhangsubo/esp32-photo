#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include "nvs_store.h"

namespace app {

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

struct SyncResult {
    bool ok = false;
    bool has_new_frame = false;
    uint64_t sleep_seconds = 3600;
    uint64_t server_config_revision = 0;
    uint16_t rotation = 180;
    std::string sync_id;
    std::string frame_sha256;
    std::vector<uint8_t> palette4_wire; // 192,054 bytes when has_new_frame == true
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

} // namespace app
