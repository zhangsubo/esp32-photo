#include "frame_proto/config_merge.h"
#include "frame_proto/crypto_backend.h"
#include "frame_proto/request_signer.h"

#include <vector>

namespace frame_proto::config {

EffectiveConfig merge(
    const DeviceDefaults& defaults,
    const LocalOverrides& local,
    const ServerOverrideConfig& server) {
    EffectiveConfig out;
    out.server_url = defaults.server_url;
    out.shared_code_hash = defaults.shared_code_hash;
    out.rotation = defaults.rotation;
    out.shtc3_temp_offset_c = defaults.shtc3_temp_offset_c;
    out.allow_local_photo = defaults.allow_local_photo;
    out.lock_server_url = defaults.lock_server_url;

    // Layer 2: local SoftAP overrides (only if server hasn't locked them, or bootstrap URL is empty).
    if (local.has_server_url && !local.server_url.empty()) {
        if (!server.has_override || !server.lock_server_url || out.server_url.empty()) {
            out.server_url = local.server_url;
        }
    }
    if (local.has_rotation) {
        out.rotation = local.rotation;
    }

    // Layer 3: authoritative server overrides win unconditionally.
    if (server.has_override) {
        out.server_authoritative = true;
        out.applied_server_revision = server.config_revision;
        out.rotation = server.rotation;
        out.shtc3_temp_offset_c = server.shtc3_temp_offset_c;
        out.allow_local_photo = server.allow_local_photo;
        out.lock_server_url = server.lock_server_url;
        if (!server.shared_code_hash.empty()) {
            out.shared_code_hash = server.shared_code_hash;
        }
        if (!server.weather_city_name.empty()) {
            out.weather_city_name = server.weather_city_name;
        }
        if (!server.display_mode.empty()) {
            out.display_mode = server.display_mode;
        }
    }
    return out;
}

bool verify_shared_code(const std::string& plain_code, const std::string& encoded_hash) {
    if (encoded_hash.compare(0, 3, "v1$") != 0) {
        return false;
    }
    const size_t sep = encoded_hash.find('$', 3);
    if (sep == std::string::npos) {
        return false;
    }
    const std::string salt_hex = encoded_hash.substr(3, sep - 3);
    const std::string dk_hex = encoded_hash.substr(sep + 1);
    if (salt_hex.empty() || (salt_hex.size() % 2) != 0 || dk_hex.size() != 64) {
        return false;
    }

    std::vector<uint8_t> salt(salt_hex.size() / 2);
    if (!signer::hex_decode(salt_hex, salt.data(), salt.size())) {
        return false;
    }
    uint8_t expected[32] = {};
    if (!signer::hex_decode(dk_hex, expected, sizeof(expected))) {
        return false;
    }
    uint8_t actual[32] = {};
    if (!crypto::pbkdf2_hmac_sha256(
            reinterpret_cast<const uint8_t*>(plain_code.data()),
            plain_code.size(),
            salt.data(),
            salt.size(),
            10000,
            actual)) {
        return false;
    }
    uint8_t diff = 0;
    for (size_t i = 0; i < sizeof(expected); ++i) {
        diff |= static_cast<uint8_t>(actual[i] ^ expected[i]);
    }
    return diff == 0;
}

} // namespace frame_proto::config
