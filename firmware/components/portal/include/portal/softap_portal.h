#pragma once

#include <cstdint>
#include <functional>
#include <string>
#include <vector>

#include "frame_proto/config_merge.h"

namespace portal {

struct PortalContext {
    std::string device_id;
    std::string sign_pubkey_hex;
    std::string kx_pubkey_hex;
    frame_proto::config::EffectiveConfig effective_cfg;
    std::vector<std::string> saved_ssids;
    uint16_t battery_mv = 0;
    uint8_t battery_pct = 0;
    bool charging = false;
    float indoor_temp_c = 0.0f;
    float indoor_hum_pct = 0.0f;

    std::function<bool(const std::string& ssid, const std::string& password)> on_add_wifi;
    std::function<bool()> on_clear_wifi;
    std::function<bool(const std::string& url)> on_set_server_url;
    std::function<bool(const uint8_t* palette4_wire, size_t len)> on_local_frame;
};

enum class PortalOutcome {
    SyncRequested,
    IdleTimeout,
};

/// Start SoftAP (`ESPPhoto-<id>`) + HTTP local management portal (`192.168.4.1`).
/// Automatically returns after `idle_timeout_ms` (default 5 minutes) or user trigger.
PortalOutcome run_softap_portal(PortalContext& ctx, uint32_t idle_timeout_ms = 300000);

} // namespace portal
