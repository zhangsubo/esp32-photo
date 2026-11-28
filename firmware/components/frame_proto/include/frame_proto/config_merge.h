#pragma once

#include <cstdint>
#include <string>

namespace frame_proto::config {

struct DeviceDefaults {
    std::string server_url;
    std::string shared_code_hash;
    uint16_t rotation = 180;
    float shtc3_temp_offset_c = -4.0f;
    bool allow_local_photo = true;
    bool lock_server_url = false;
};

struct LocalOverrides {
    bool has_server_url = false;
    std::string server_url;
    bool has_rotation = false;
    uint16_t rotation = 180;
};

struct ServerOverrideConfig {
    bool has_override = false;
    uint64_t config_revision = 0;
    std::string authority; // expected "server_override"
    std::string weather_city_name;
    std::string display_mode;
    uint16_t rotation = 180;
    std::string shared_code_hash;
    bool allow_local_photo = true;
    bool lock_server_url = true;
    float shtc3_temp_offset_c = -4.0f;
};

struct EffectiveConfig {
    std::string server_url;
    std::string shared_code_hash;
    uint64_t applied_server_revision = 0;
    uint16_t rotation = 180;
    float shtc3_temp_offset_c = -4.0f;
    bool allow_local_photo = true;
    bool lock_server_url = false;
    bool server_authoritative = false;
    std::string weather_city_name;
    std::string display_mode = "calendar";
};

/// Server override ALWAYS outranks local configuration when present.
EffectiveConfig merge(
    const DeviceDefaults& defaults,
    const LocalOverrides& local,
    const ServerOverrideConfig& server);

inline bool can_local_edit_server_url(const EffectiveConfig& cfg) {
    return !cfg.lock_server_url;
}

inline bool can_local_upload_photo(const EffectiveConfig& cfg) {
    return cfg.allow_local_photo;
}

/// Verify plaintext family shared code against `v1$<salt_hex>$<dk_hex>` (PBKDF2-HMAC-SHA256, 10k iters).
bool verify_shared_code(const std::string& plain_code, const std::string& encoded_hash);

} // namespace frame_proto::config
