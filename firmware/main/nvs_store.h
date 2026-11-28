#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include "frame_proto/config_merge.h"

namespace app {

struct WifiEntry {
    std::string ssid;
    std::string password;
};

struct DeviceIdentity {
    std::string device_id;
    uint8_t sign_priv32[32] = {};
    uint8_t sign_pub65[65] = {};
    uint8_t kx_priv32[32] = {};
    uint8_t kx_pub65[65] = {};
};

class NvsStore {
public:
    bool init();

    bool load_or_create_identity(DeviceIdentity& out);
    std::vector<WifiEntry> load_wifi_list();
    bool add_wifi(const std::string& ssid, const std::string& password);
    bool clear_wifi();

    std::string load_local_server_url();
    bool save_local_server_url(const std::string& url);

    std::string load_server_override_json();
    bool save_server_override_json(const std::string& json);

    frame_proto::config::EffectiveConfig load_effective_config();
    static bool parse_server_override_json(
        const std::string& json,
        frame_proto::config::ServerOverrideConfig& out);

    bool is_panel_restart_available();
    bool set_panel_restart_marker(bool used);
};

} // namespace app
