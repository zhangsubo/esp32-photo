#pragma once

#include <cstdint>
#include <string>

namespace frame_proto::ota {

/// Check version string: 1..=32 ASCII chars from [A-Za-z0-9._+-].
bool is_valid_version_token(const std::string& version);

/// Build canonical OTA manifest bytes: "esp32-photo-ota-v1\n<version>\n<size_bytes>\n<sha256_lower_hex>".
std::string canonical_manifest(
    const std::string& version,
    uint64_t size_bytes,
    const std::string& sha256_lower_hex);

/// Verify ECDSA-P256 signature over the canonical OTA manifest against the embedded server public key.
/// On success, writes the decoded 32-byte expected SHA-256 digest into `out_expected_sha32`.
bool verify_manifest(
    const uint8_t server_pub65[65],
    const std::string& version,
    uint64_t size_bytes,
    const std::string& sha256_hex,
    const std::string& signature_hex,
    uint8_t out_expected_sha32[32]);

} // namespace frame_proto::ota
