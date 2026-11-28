#pragma once

#include <cstddef>
#include <cstdint>
#include <string>

namespace frame_proto::signer {

std::string hex_encode(const uint8_t* data, size_t len);
bool hex_decode(const std::string& hex, uint8_t* out, size_t expected_len);
std::string base64_encode(const uint8_t* data, size_t len);

std::string build_canonical_message(
    const std::string& method,
    const std::string& path_and_query,
    const std::string& device_id,
    int64_t timestamp,
    const std::string& nonce,
    const uint8_t* body,
    size_t body_len);

bool sign_request(
    const uint8_t device_sign_priv32[32],
    const std::string& method,
    const std::string& path_and_query,
    const std::string& device_id,
    int64_t timestamp,
    const std::string& nonce,
    const uint8_t* body,
    size_t body_len,
    std::string& sig_b64_out);

} // namespace frame_proto::signer
