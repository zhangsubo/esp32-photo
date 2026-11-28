#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace frame_proto::epf1 {

constexpr size_t kHeaderLen = 153;
constexpr size_t kTagLen = 16;
constexpr size_t kSigLen = 64;
constexpr size_t kMinEnvelopeLen = kHeaderLen + kTagLen + kSigLen;

enum class PayloadType : uint8_t {
    Palette4Frame = 1,
    RemoteConfigJson = 2,
};

enum class Error {
    Ok = 0,
    TooShort,
    BadMagic,
    BadVersion,
    BadPayloadType,
    DeviceIdMismatch,
    InvalidSignature,
    SequenceRollback,
    CipherLenMismatch,
    KeyDeriveFailed,
    DecryptFailed,
    DigestMismatch,
};

struct OpenedEnvelope {
    PayloadType payload_type = PayloadType::Palette4Frame;
    uint64_t issued_at = 0;
    uint64_t sequence = 0;
    std::vector<uint8_t> plaintext;
};

const char* error_str(Error err);

/// Verify server ECDSA-P256 signature and decrypt an EPF1 envelope.
/// Signature is ALWAYS verified before ECDH/AES-GCM decryption (Encrypt-then-Sign).
Error open_envelope(
    const uint8_t server_sign_pub65[65],
    const std::string& expected_device_id,
    const uint8_t device_kx_priv32[32],
    uint64_t min_sequence,
    const uint8_t* raw,
    size_t raw_len,
    OpenedEnvelope& out);

} // namespace frame_proto::epf1
