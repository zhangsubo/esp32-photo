#ifdef ESP_PLATFORM

#include "frame_proto/crypto_backend.h"

#include <cstring>
#include "esp_random.h"
#include "mbedtls/ecdh.h"
#include "mbedtls/ecdsa.h"
#include "mbedtls/ecp.h"
#include "mbedtls/gcm.h"
#include "mbedtls/hkdf.h"
#include "mbedtls/md.h"
#include "mbedtls/pkcs5.h"
#include "mbedtls/sha256.h"

namespace frame_proto::crypto {
namespace {

int hw_rng(void*, unsigned char* out, size_t len) {
    esp_fill_random(out, len);
    return 0;
}

bool load_p256_pub(mbedtls_ecp_group* grp, mbedtls_ecp_point* pt, const uint8_t pub65[65]) {
    if (!pub65 || pub65[0] != 0x04) return false;
    if (mbedtls_ecp_group_load(grp, MBEDTLS_ECP_DP_SECP256R1) != 0) return false;
    if (mbedtls_ecp_point_read_binary(grp, pt, pub65, 65) != 0) return false;
    return mbedtls_ecp_check_pubkey(grp, pt) == 0;
}

bool load_p256_priv(mbedtls_ecp_group* grp, mbedtls_mpi* d, const uint8_t priv32[32]) {
    if (!priv32) return false;
    if (mbedtls_ecp_group_load(grp, MBEDTLS_ECP_DP_SECP256R1) != 0) return false;
    if (mbedtls_mpi_read_binary(d, priv32, 32) != 0) return false;
    return mbedtls_ecp_check_privkey(grp, d) == 0;
}

} // namespace

bool random_bytes(uint8_t* out, size_t len) {
    if (!out && len > 0) return false;
    esp_fill_random(out, len);
    return true;
}

bool sha256(const uint8_t* data, size_t len, uint8_t out32[32]) {
    if (!out32) return false;
    static const uint8_t kEmpty = 0;
    const uint8_t* ptr = (data && len > 0) ? data : &kEmpty;
    return mbedtls_sha256(ptr, len, out32, 0) == 0;
}

bool ecdsa_p256_verify(
    const uint8_t pub65[65],
    const uint8_t* msg,
    size_t msg_len,
    const uint8_t sig64[64]) {
    if (!sig64) return false;
    uint8_t digest[32] = {};
    if (!sha256(msg, msg_len, digest)) return false;

    mbedtls_ecp_group grp;
    mbedtls_ecp_point q;
    mbedtls_mpi r, s;
    mbedtls_ecp_group_init(&grp);
    mbedtls_ecp_point_init(&q);
    mbedtls_mpi_init(&r);
    mbedtls_mpi_init(&s);

    bool ok = load_p256_pub(&grp, &q, pub65)
        && mbedtls_mpi_read_binary(&r, sig64, 32) == 0
        && mbedtls_mpi_read_binary(&s, sig64 + 32, 32) == 0
        && mbedtls_ecdsa_verify(&grp, digest, sizeof(digest), &q, &r, &s) == 0;

    mbedtls_mpi_free(&s);
    mbedtls_mpi_free(&r);
    mbedtls_ecp_point_free(&q);
    mbedtls_ecp_group_free(&grp);
    return ok;
}

bool ecdsa_p256_sign(
    const uint8_t priv32[32],
    const uint8_t* msg,
    size_t msg_len,
    uint8_t sig64_out[64]) {
    if (!sig64_out) return false;
    uint8_t digest[32] = {};
    if (!sha256(msg, msg_len, digest)) return false;

    mbedtls_ecp_group grp;
    mbedtls_mpi d, r, s;
    mbedtls_ecp_group_init(&grp);
    mbedtls_mpi_init(&d);
    mbedtls_mpi_init(&r);
    mbedtls_mpi_init(&s);

    bool ok = load_p256_priv(&grp, &d, priv32)
        && mbedtls_ecdsa_sign_det_ext(&grp, &r, &s, &d, digest, sizeof(digest), MBEDTLS_MD_SHA256, hw_rng, nullptr) == 0
        && mbedtls_mpi_write_binary(&r, sig64_out, 32) == 0
        && mbedtls_mpi_write_binary(&s, sig64_out + 32, 32) == 0;

    mbedtls_mpi_free(&s);
    mbedtls_mpi_free(&r);
    mbedtls_mpi_free(&d);
    mbedtls_ecp_group_free(&grp);
    return ok;
}

bool ecdh_p256_shared_x(
    const uint8_t priv32[32],
    const uint8_t peer_pub65[65],
    uint8_t out32[32]) {
    if (!out32) return false;
    mbedtls_ecp_group grp;
    mbedtls_ecp_point q;
    mbedtls_mpi d, z;
    mbedtls_ecp_group_init(&grp);
    mbedtls_ecp_point_init(&q);
    mbedtls_mpi_init(&d);
    mbedtls_mpi_init(&z);

    bool ok = load_p256_priv(&grp, &d, priv32)
        && load_p256_pub(&grp, &q, peer_pub65)
        && mbedtls_ecdh_compute_shared(&grp, &z, &q, &d, hw_rng, nullptr) == 0
        && mbedtls_mpi_write_binary(&z, out32, 32) == 0;

    mbedtls_mpi_free(&z);
    mbedtls_mpi_free(&d);
    mbedtls_ecp_point_free(&q);
    mbedtls_ecp_group_free(&grp);
    return ok;
}

bool hkdf_sha256(
    const uint8_t* salt,
    size_t salt_len,
    const uint8_t* ikm,
    size_t ikm_len,
    const uint8_t* info,
    size_t info_len,
    uint8_t out32[32]) {
    const mbedtls_md_info_t* md = mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
    if (!md || !out32) return false;
    return mbedtls_hkdf(md, salt, salt_len, ikm, ikm_len, info, info_len, out32, 32) == 0;
}

bool aes256_gcm_decrypt(
    const uint8_t key32[32],
    const uint8_t nonce12[12],
    const uint8_t* aad,
    size_t aad_len,
    const uint8_t* ciphertext,
    size_t ciphertext_len,
    const uint8_t tag16[16],
    uint8_t* plaintext_out) {
    mbedtls_gcm_context gcm;
    mbedtls_gcm_init(&gcm);
    bool ok = mbedtls_gcm_setkey(&gcm, MBEDTLS_CIPHER_ID_AES, key32, 256) == 0
        && mbedtls_gcm_auth_decrypt(
               &gcm,
               ciphertext_len,
               nonce12,
               12,
               aad,
               aad_len,
               tag16,
               16,
               ciphertext,
               plaintext_out) == 0;
    mbedtls_gcm_free(&gcm);
    return ok;
}

bool pbkdf2_hmac_sha256(
    const uint8_t* password,
    size_t password_len,
    const uint8_t* salt,
    size_t salt_len,
    uint32_t iterations,
    uint8_t out32[32]) {
    return mbedtls_pkcs5_pbkdf2_hmac_ext(
               MBEDTLS_MD_SHA256,
               password,
               password_len,
               salt,
               salt_len,
               iterations,
               32,
               out32) == 0;
}

bool generate_p256_keypair(uint8_t priv32_out[32], uint8_t pub65_out[65]) {
    mbedtls_ecp_group grp;
    mbedtls_ecp_point q;
    mbedtls_mpi d;
    mbedtls_ecp_group_init(&grp);
    mbedtls_ecp_point_init(&q);
    mbedtls_mpi_init(&d);

    size_t olen = 0;
    bool ok = mbedtls_ecp_group_load(&grp, MBEDTLS_ECP_DP_SECP256R1) == 0
        && mbedtls_ecp_gen_keypair(&grp, &d, &q, hw_rng, nullptr) == 0
        && mbedtls_mpi_write_binary(&d, priv32_out, 32) == 0
        && mbedtls_ecp_point_write_binary(&grp, &q, MBEDTLS_ECP_PF_UNCOMPRESSED, &olen, pub65_out, 65) == 0
        && olen == 65;

    mbedtls_mpi_free(&d);
    mbedtls_ecp_point_free(&q);
    mbedtls_ecp_group_free(&grp);
    return ok;
}

} // namespace frame_proto::crypto

#endif // ESP_PLATFORM
