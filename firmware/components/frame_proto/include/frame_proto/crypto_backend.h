#pragma once

#include <cstddef>
#include <cstdint>

namespace frame_proto::crypto {

bool sha256(const uint8_t* data, size_t len, uint8_t out32[32]);

/// Verify raw 64-byte (r || s) ECDSA-P256 signature using 65-byte uncompressed SEC1 pubkey.
bool ecdsa_p256_verify(
    const uint8_t pub65[65],
    const uint8_t* msg,
    size_t msg_len,
    const uint8_t sig64[64]);

/// Sign message with 32-byte big-endian P-256 scalar, outputting raw 64-byte (r || s).
bool ecdsa_p256_sign(
    const uint8_t priv32[32],
    const uint8_t* msg,
    size_t msg_len,
    uint8_t sig64_out[64]);

/// Compute 32-byte raw X coordinate of ECDH-P256 shared secret.
bool ecdh_p256_shared_x(
    const uint8_t priv32[32],
    const uint8_t peer_pub65[65],
    uint8_t out32[32]);

bool hkdf_sha256(
    const uint8_t* salt,
    size_t salt_len,
    const uint8_t* ikm,
    size_t ikm_len,
    const uint8_t* info,
    size_t info_len,
    uint8_t out32[32]);

bool aes256_gcm_decrypt(
    const uint8_t key32[32],
    const uint8_t nonce12[12],
    const uint8_t* aad,
    size_t aad_len,
    const uint8_t* ciphertext,
    size_t ciphertext_len,
    const uint8_t tag16[16],
    uint8_t* plaintext_out);

bool pbkdf2_hmac_sha256(
    const uint8_t* password,
    size_t password_len,
    const uint8_t* salt,
    size_t salt_len,
    uint32_t iterations,
    uint8_t out32[32]);

bool generate_p256_keypair(uint8_t priv32_out[32], uint8_t pub65_out[65]);

bool random_bytes(uint8_t* out, size_t len);

} // namespace frame_proto::crypto
