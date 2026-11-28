#include "frame_proto/epf1.h"
#include "frame_proto/crypto_backend.h"

#include <cstring>

namespace frame_proto::epf1 {
namespace {

uint32_t read_be32(const uint8_t* p) {
    return (uint32_t(p[0]) << 24) | (uint32_t(p[1]) << 16) |
           (uint32_t(p[2]) << 8) | uint32_t(p[3]);
}

uint64_t read_be64(const uint8_t* p) {
    return (uint64_t(read_be32(p)) << 32) | uint64_t(read_be32(p + 4));
}

} // namespace

const char* error_str(Error err) {
    switch (err) {
        case Error::Ok: return "ok";
        case Error::TooShort: return "too_short";
        case Error::BadMagic: return "bad_magic";
        case Error::BadVersion: return "bad_version";
        case Error::BadPayloadType: return "bad_payload_type";
        case Error::DeviceIdMismatch: return "device_id_mismatch";
        case Error::InvalidSignature: return "invalid_signature";
        case Error::SequenceRollback: return "sequence_rollback";
        case Error::CipherLenMismatch: return "cipher_len_mismatch";
        case Error::KeyDeriveFailed: return "key_derive_failed";
        case Error::DecryptFailed: return "decrypt_failed";
        case Error::DigestMismatch: return "digest_mismatch";
    }
    return "unknown";
}

Error open_envelope(
    const uint8_t server_sign_pub65[65],
    const std::string& expected_device_id,
    const uint8_t device_kx_priv32[32],
    uint64_t min_sequence,
    const uint8_t* raw,
    size_t raw_len,
    OpenedEnvelope& out) {
    if (!raw || raw_len < kMinEnvelopeLen) {
        return Error::TooShort;
    }

    const size_t signed_len = raw_len - kSigLen;
    const uint8_t* header = raw;
    const uint8_t* body = raw + kHeaderLen;
    const size_t body_len = signed_len - kHeaderLen;
    const uint8_t* sig = raw + signed_len;

    if (std::memcmp(header, "EPF1", 4) != 0) {
        return Error::BadMagic;
    }
    if (header[4] != 1) {
        return Error::BadVersion;
    }
    if (header[5] != 1 && header[5] != 2) {
        return Error::BadPayloadType;
    }
    const PayloadType ptype = static_cast<PayloadType>(header[5]);
    const uint64_t issued_at = read_be64(header + 8);
    const uint64_t sequence = read_be64(header + 16);

    uint8_t expected_dev_sha[32] = {};
    if (!crypto::sha256(
            reinterpret_cast<const uint8_t*>(expected_device_id.data()),
            expected_device_id.size(),
            expected_dev_sha)) {
        return Error::KeyDeriveFailed;
    }
    if (std::memcmp(header + 24, expected_dev_sha, 16) != 0) {
        return Error::DeviceIdMismatch;
    }

    if (!crypto::ecdsa_p256_verify(server_sign_pub65, raw, signed_len, sig)) {
        return Error::InvalidSignature;
    }
    if (sequence < min_sequence) {
        return Error::SequenceRollback;
    }

    const uint8_t* ephem_pub = header + 40;
    const uint8_t* nonce = header + 105;
    const uint32_t cipher_len = read_be32(header + 117);
    const uint8_t* expected_plain_sha = header + 121;

    if (body_len != size_t(cipher_len) + kTagLen) {
        return Error::CipherLenMismatch;
    }

    uint8_t shared_x[32] = {};
    if (!crypto::ecdh_p256_shared_x(device_kx_priv32, ephem_pub, shared_x)) {
        return Error::KeyDeriveFailed;
    }

    // info = "esp32-photo-v1" (14 bytes) || device_id_hash (16 bytes)
    uint8_t info[30];
    std::memcpy(info, "esp32-photo-v1", 14);
    std::memcpy(info + 14, expected_dev_sha, 16);

    uint8_t aes_key[32] = {};
    if (!crypto::hkdf_sha256(nonce, 12, shared_x, sizeof(shared_x), info, sizeof(info), aes_key)) {
        return Error::KeyDeriveFailed;
    }

    std::vector<uint8_t> plaintext(cipher_len);
    const uint8_t* ct = body;
    const uint8_t* tag = body + cipher_len;
    if (!crypto::aes256_gcm_decrypt(
            aes_key,
            nonce,
            header,
            kHeaderLen,
            ct,
            cipher_len,
            tag,
            plaintext.empty() ? nullptr : plaintext.data())) {
        return Error::DecryptFailed;
    }

    uint8_t actual_sha[32] = {};
    if (!crypto::sha256(plaintext.empty() ? nullptr : plaintext.data(), plaintext.size(), actual_sha)) {
        return Error::DigestMismatch;
    }
    if (std::memcmp(actual_sha, expected_plain_sha, 32) != 0) {
        return Error::DigestMismatch;
    }

    out.payload_type = ptype;
    out.issued_at = issued_at;
    out.sequence = sequence;
    out.plaintext = std::move(plaintext);
    return Error::Ok;
}

} // namespace frame_proto::epf1
