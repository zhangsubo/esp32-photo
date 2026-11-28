#include "frame_proto/request_signer.h"
#include "frame_proto/crypto_backend.h"

namespace frame_proto::signer {

std::string hex_encode(const uint8_t* data, size_t len) {
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out;
    out.reserve(len * 2);
    for (size_t i = 0; i < len; ++i) {
        out.push_back(kHex[data[i] >> 4]);
        out.push_back(kHex[data[i] & 0x0f]);
    }
    return out;
}

static int hex_val(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

bool hex_decode(const std::string& hex, uint8_t* out, size_t expected_len) {
    if (hex.size() != expected_len * 2) return false;
    for (size_t i = 0; i < expected_len; ++i) {
        int hi = hex_val(hex[i * 2]);
        int lo = hex_val(hex[i * 2 + 1]);
        if (hi < 0 || lo < 0) return false;
        out[i] = static_cast<uint8_t>((hi << 4) | lo);
    }
    return true;
}

std::string base64_encode(const uint8_t* data, size_t len) {
    static constexpr char kTbl[] =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    std::string out;
    out.reserve(((len + 2) / 3) * 4);
    for (size_t i = 0; i < len; i += 3) {
        uint32_t b0 = data[i];
        uint32_t b1 = (i + 1 < len) ? data[i + 1] : 0;
        uint32_t b2 = (i + 2 < len) ? data[i + 2] : 0;
        uint32_t triple = (b0 << 16) | (b1 << 8) | b2;
        out.push_back(kTbl[(triple >> 18) & 0x3f]);
        out.push_back(kTbl[(triple >> 12) & 0x3f]);
        out.push_back((i + 1 < len) ? kTbl[(triple >> 6) & 0x3f] : '=');
        out.push_back((i + 2 < len) ? kTbl[triple & 0x3f] : '=');
    }
    return out;
}

std::string build_canonical_message(
    const std::string& method,
    const std::string& path_and_query,
    const std::string& device_id,
    int64_t timestamp,
    const std::string& nonce,
    const uint8_t* body,
    size_t body_len) {
    uint8_t body_sha[32] = {};
    crypto::sha256(body, body_len, body_sha);
    std::string msg;
    msg.reserve(method.size() + path_and_query.size() + device_id.size() + nonce.size() + 96);
    msg += method;
    msg.push_back('\n');
    msg += path_and_query;
    msg.push_back('\n');
    msg += device_id;
    msg.push_back('\n');
    msg += std::to_string(timestamp);
    msg.push_back('\n');
    msg += nonce;
    msg.push_back('\n');
    msg += hex_encode(body_sha, sizeof(body_sha));
    return msg;
}

bool sign_request(
    const uint8_t device_sign_priv32[32],
    const std::string& method,
    const std::string& path_and_query,
    const std::string& device_id,
    int64_t timestamp,
    const std::string& nonce,
    const uint8_t* body,
    size_t body_len,
    std::string& sig_b64_out) {
    const std::string msg = build_canonical_message(
        method, path_and_query, device_id, timestamp, nonce, body, body_len);
    uint8_t sig64[64] = {};
    if (!crypto::ecdsa_p256_sign(
            device_sign_priv32,
            reinterpret_cast<const uint8_t*>(msg.data()),
            msg.size(),
            sig64)) {
        return false;
    }
    sig_b64_out = base64_encode(sig64, sizeof(sig64));
    return true;
}

} // namespace frame_proto::signer
