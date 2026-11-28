#include "frame_proto/ota_manifest.h"
#include "frame_proto/crypto_backend.h"
#include "frame_proto/request_signer.h"

#include <cctype>

namespace frame_proto::ota {

bool is_valid_version_token(const std::string& version) {
    if (version.empty() || version.size() > 32) {
        return false;
    }
    for (unsigned char ch : version) {
        const bool ok = std::isalnum(ch) || ch == '.' || ch == '_' || ch == '+' || ch == '-';
        if (!ok) {
            return false;
        }
    }
    return true;
}

std::string canonical_manifest(
    const std::string& version,
    uint64_t size_bytes,
    const std::string& sha256_lower_hex) {
    return "esp32-photo-ota-v1\n" + version + "\n" + std::to_string(size_bytes) + "\n" + sha256_lower_hex;
}

bool verify_manifest(
    const uint8_t server_pub65[65],
    const std::string& version,
    uint64_t size_bytes,
    const std::string& sha256_hex,
    const std::string& signature_hex,
    uint8_t out_expected_sha32[32]) {
    if (!server_pub65 || !out_expected_sha32) {
        return false;
    }
    if (!is_valid_version_token(version) || size_bytes == 0) {
        return false;
    }
    if (sha256_hex.size() != 64 || signature_hex.size() != 128) {
        return false;
    }

    uint8_t sig64[64] = {};
    if (!signer::hex_decode(sha256_hex, out_expected_sha32, 32)) {
        return false;
    }
    if (!signer::hex_decode(signature_hex, sig64, 64)) {
        return false;
    }

    std::string sha_lower = sha256_hex;
    for (char& ch : sha_lower) {
        ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    }
    const std::string msg = canonical_manifest(version, size_bytes, sha_lower);
    return crypto::ecdsa_p256_verify(
        server_pub65,
        reinterpret_cast<const uint8_t*>(msg.data()),
        msg.size(),
        sig64);
}

} // namespace frame_proto::ota
