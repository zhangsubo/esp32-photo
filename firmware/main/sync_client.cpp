#include "sync_client.h"
#include "frame_proto/crypto_backend.h"
#include "frame_proto/epf1.h"
#include "frame_proto/ota_manifest.h"
#include "frame_proto/palette4.h"
#include "frame_proto/request_signer.h"

#include <cstdlib>
#include <cstring>
#include <ctime>
#include <sys/time.h>

#include "cJSON.h"
#include "esp_crt_bundle.h"
#include "esp_http_client.h"
#include "esp_log.h"
#include "esp_ota_ops.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "mbedtls/sha256.h"

namespace app {
namespace {
constexpr char TAG[] = "sync_client";
constexpr int kHttpTimeoutMs = 45000;
constexpr int kOtaHttpTimeoutMs = 180000;
constexpr size_t kMaxEnvelopeBytes = 256 * 1024;
constexpr uint64_t kMinOtaFirmwareBytes = 16 * 1024;

struct ResponseCollect {
    std::vector<uint8_t> body;
    uint64_t sleep_seconds = 3600;
    int64_t server_time = 0;
    uint64_t config_version = 0;
    uint16_t rotation = 180;
    std::string frame_sha256;
    std::string sync_id;
    std::string ota_version;
    uint64_t ota_size_bytes = 0;
    std::string ota_sha256_hex;
    std::string ota_signature_hex;
};

esp_err_t http_event_handler(esp_http_client_event_t* evt) {
    auto* col = static_cast<ResponseCollect*>(evt->user_data);
    if (!col) return ESP_OK;

    if (evt->event_id == HTTP_EVENT_ON_HEADER) {
        if (strcasecmp(evt->header_key, "X-Sleep-Seconds") == 0) {
            col->sleep_seconds = std::strtoull(evt->header_value, nullptr, 10);
        } else if (strcasecmp(evt->header_key, "X-Server-Time") == 0) {
            col->server_time = std::strtoll(evt->header_value, nullptr, 10);
        } else if (strcasecmp(evt->header_key, "X-Device-Config-Version") == 0) {
            col->config_version = std::strtoull(evt->header_value, nullptr, 10);
        } else if (strcasecmp(evt->header_key, "X-Rotation") == 0) {
            col->rotation = static_cast<uint16_t>(std::atoi(evt->header_value));
        } else if (strcasecmp(evt->header_key, "X-Frame-SHA256") == 0) {
            col->frame_sha256 = evt->header_value;
        } else if (strcasecmp(evt->header_key, "X-Sync-Id") == 0) {
            col->sync_id = evt->header_value;
        } else if (strcasecmp(evt->header_key, "X-OTA-Version") == 0) {
            col->ota_version = evt->header_value;
        } else if (strcasecmp(evt->header_key, "X-OTA-Size") == 0) {
            col->ota_size_bytes = std::strtoull(evt->header_value, nullptr, 10);
        } else if (strcasecmp(evt->header_key, "X-OTA-SHA256") == 0) {
            col->ota_sha256_hex = evt->header_value;
        } else if (strcasecmp(evt->header_key, "X-OTA-Signature") == 0) {
            col->ota_signature_hex = evt->header_value;
        }
    } else if (evt->event_id == HTTP_EVENT_ON_DATA) {
        if (col->body.size() + evt->data_len <= kMaxEnvelopeBytes) {
            const auto* p = static_cast<const uint8_t*>(evt->data);
            col->body.insert(col->body.end(), p, p + evt->data_len);
        }
    }
    return ESP_OK;
}

void sync_rtc_clock(int64_t server_time) {
    if (server_time > 1700000000LL) {
        struct timeval tv = {};
        tv.tv_sec = static_cast<time_t>(server_time);
        settimeofday(&tv, nullptr);
    }
}

bool fetch_clock_from_healthz(const std::string& server_url) {
    const std::string url = server_url + "/healthz";
    for (int attempt = 0; attempt < 2; ++attempt) {
        ResponseCollect col;
        esp_http_client_config_t cfg = {};
        cfg.url = url.c_str();
        cfg.method = HTTP_METHOD_GET;
        cfg.timeout_ms = 6000;
        cfg.crt_bundle_attach = esp_crt_bundle_attach;
        cfg.event_handler = http_event_handler;
        cfg.user_data = &col;
        esp_http_client_handle_t client = esp_http_client_init(&cfg);
        if (!client) continue;
        const esp_err_t err = esp_http_client_perform(client);
        const int status = esp_http_client_get_status_code(client);
        esp_http_client_cleanup(client);
        if (err == ESP_OK && status == 200 && col.server_time > 1700000000LL) {
            sync_rtc_clock(col.server_time);
            return true;
        }
        vTaskDelay(pdMS_TO_TICKS(300));
    }
    return false;
}

bool ensure_valid_clock(const std::string& server_url) {
    if (std::time(nullptr) >= 1700000000LL) {
        return true;
    }
    return fetch_clock_from_healthz(server_url);
}

int signed_http_request_once(
    const DeviceIdentity& identity,
    const std::string& server_url,
    esp_http_client_method_t method,
    const char* method_str,
    const std::string& path_and_query,
    const std::string& body_json,
    ResponseCollect& out_col) {
    out_col = ResponseCollect{};

    uint8_t nonce_bytes[16] = {};
    frame_proto::crypto::random_bytes(nonce_bytes, sizeof(nonce_bytes));
    const std::string nonce = frame_proto::signer::hex_encode(nonce_bytes, sizeof(nonce_bytes));
    const int64_t ts = static_cast<int64_t>(std::time(nullptr));

    std::string sig_b64;
    if (!frame_proto::signer::sign_request(
            identity.sign_priv32,
            method_str,
            path_and_query,
            identity.device_id,
            ts,
            nonce,
            reinterpret_cast<const uint8_t*>(body_json.data()),
            body_json.size(),
            sig_b64)) {
        return -1;
    }

    const std::string full_url = server_url + path_and_query;
    esp_http_client_config_t cfg = {};
    cfg.url = full_url.c_str();
    cfg.method = method;
    cfg.timeout_ms = kHttpTimeoutMs;
    cfg.buffer_size = 4096;
    cfg.buffer_size_tx = 1024;
    cfg.disable_auto_redirect = true;
    cfg.crt_bundle_attach = esp_crt_bundle_attach;
    cfg.event_handler = http_event_handler;
    cfg.user_data = &out_col;

    esp_http_client_handle_t client = esp_http_client_init(&cfg);
    if (!client) return -1;

    esp_http_client_set_header(client, "X-Device-Id", identity.device_id.c_str());
    esp_http_client_set_header(client, "X-Timestamp", std::to_string(ts).c_str());
    esp_http_client_set_header(client, "X-Nonce", nonce.c_str());
    esp_http_client_set_header(client, "X-Device-Signature", sig_b64.c_str());
    if (!body_json.empty()) {
        esp_http_client_set_header(client, "Content-Type", "application/json");
        esp_http_client_set_post_field(client, body_json.c_str(), static_cast<int>(body_json.size()));
    }

    const esp_err_t err = esp_http_client_perform(client);
    const int status = (err == ESP_OK) ? esp_http_client_get_status_code(client) : -1;
    esp_http_client_cleanup(client);
    sync_rtc_clock(out_col.server_time);
    return status;
}

int signed_http_request(
    const DeviceIdentity& identity,
    const std::string& server_url,
    esp_http_client_method_t method,
    const char* method_str,
    const std::string& path_and_query,
    const std::string& body_json,
    ResponseCollect& out_col) {
    if (!ensure_valid_clock(server_url)) {
        ESP_LOGW(TAG, "Failed to bootstrap RTC clock from /healthz");
        return -1;
    }

    int status = signed_http_request_once(
        identity, server_url, method, method_str, path_and_query, body_json, out_col);
    if (status == 401) {
        bool resynced = (out_col.server_time > 1700000000LL);
        if (!resynced) {
            resynced = fetch_clock_from_healthz(server_url);
        }
        if (resynced) {
            ESP_LOGW(TAG, "HTTP 401 on %s; clock resynced, retrying once", path_and_query.c_str());
            status = signed_http_request_once(
                identity, server_url, method, method_str, path_and_query, body_json, out_col);
        }
    }
    return status;
}

} // namespace

SyncResult perform_sync(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const uint8_t server_sign_pub65[65],
    const SyncRequestTelemetry& tel) {
    SyncResult res;
    cJSON* root = cJSON_CreateObject();
    if (!tel.displayed_sha256.empty()) cJSON_AddStringToObject(root, "displayed_sha256", tel.displayed_sha256.c_str());
    if (!tel.last_sync_id.empty()) cJSON_AddStringToObject(root, "last_sync_id", tel.last_sync_id.c_str());
    if (!tel.last_sync_status.empty()) cJSON_AddStringToObject(root, "last_sync_status", tel.last_sync_status.c_str());
    cJSON_AddStringToObject(root, "wake_reason", tel.wake_reason.c_str());
    cJSON_AddNumberToObject(root, "battery_mv", tel.battery_mv);
    cJSON_AddNumberToObject(root, "battery_pct", tel.battery_pct);
    cJSON_AddBoolToObject(root, "charging", tel.charging);
    cJSON_AddNumberToObject(root, "rssi", tel.rssi);
    if (tel.has_indoor) {
        cJSON_AddNumberToObject(root, "indoor_temp_c", tel.indoor_temp_c);
        cJSON_AddNumberToObject(root, "indoor_hum_pct", tel.indoor_hum_pct);
    }
    cJSON_AddStringToObject(root, "fw_version", kFirmwareVersion);
    cJSON_AddNumberToObject(root, "local_config_revision", double(tel.local_config_revision));

    char* printed = cJSON_PrintUnformatted(root);
    std::string body = printed ? printed : "{}";
    cJSON_free(printed);
    cJSON_Delete(root);

    ResponseCollect col;
    const int status = signed_http_request(
        identity, server_url, HTTP_METHOD_POST, "POST", "/api/v1/device/sync", body, col);
    if (status != 200 && status != 204) {
        ESP_LOGW(TAG, "sync HTTP status=%d", status);
        return res;
    }

    res.sleep_seconds = col.sleep_seconds > 0 ? col.sleep_seconds : 3600;
    res.server_config_revision = col.config_version;
    res.rotation = col.rotation;
    res.sync_id = col.sync_id;
    res.frame_sha256 = col.frame_sha256;
    if (!col.ota_version.empty()
        && col.ota_version != kFirmwareVersion
        && col.ota_size_bytes > 0
        && !col.ota_sha256_hex.empty()
        && !col.ota_signature_hex.empty()) {
        res.ota.available = true;
        res.ota.version = col.ota_version;
        res.ota.size_bytes = col.ota_size_bytes;
        res.ota.sha256_hex = col.ota_sha256_hex;
        res.ota.signature_hex = col.ota_signature_hex;
    }

    if (status == 204) {
        res.ok = true;
        res.has_new_frame = false;
        return res;
    }

    frame_proto::epf1::OpenedEnvelope opened;
    const auto err = frame_proto::epf1::open_envelope(
        server_sign_pub65,
        identity.device_id,
        identity.kx_priv32,
        0,
        col.body.data(),
        col.body.size(),
        opened);
    if (err != frame_proto::epf1::Error::Ok ||
        opened.payload_type != frame_proto::epf1::PayloadType::Palette4Frame ||
        !frame_proto::palette4::validate_wire(opened.plaintext.data(), opened.plaintext.size())) {
        ESP_LOGE(TAG, "EPF1 frame verification failed: %s", frame_proto::epf1::error_str(err));
        return res;
    }

    res.ok = true;
    res.has_new_frame = true;
    res.palette4_wire = std::move(opened.plaintext);
    return res;
}

bool fetch_and_apply_config(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const uint8_t server_sign_pub65[65],
    NvsStore& store,
    uint64_t min_revision) {
    ResponseCollect col;
    const int status = signed_http_request(
        identity, server_url, HTTP_METHOD_GET, "GET", "/api/v1/device/config", "", col);
    if (status != 200) {
        ESP_LOGW(TAG, "config fetch failed status=%d", status);
        return false;
    }

    frame_proto::epf1::OpenedEnvelope opened;
    const auto err = frame_proto::epf1::open_envelope(
        server_sign_pub65,
        identity.device_id,
        identity.kx_priv32,
        min_revision,
        col.body.data(),
        col.body.size(),
        opened);
    if (err != frame_proto::epf1::Error::Ok ||
        opened.payload_type != frame_proto::epf1::PayloadType::RemoteConfigJson) {
        ESP_LOGE(TAG, "EPF1 config verification failed: %s", frame_proto::epf1::error_str(err));
        return false;
    }

    const std::string cfg_json(opened.plaintext.begin(), opened.plaintext.end());
    frame_proto::config::ServerOverrideConfig parsed;
    if (!NvsStore::parse_server_override_json(cfg_json, parsed)) {
        ESP_LOGE(TAG, "Invalid remote override config JSON");
        return false;
    }
    return store.save_server_override_json(cfg_json);
}

bool report_device_status(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const std::string& sync_id,
    const std::string& status,
    const std::string& detail) {
    cJSON* root = cJSON_CreateObject();
    cJSON_AddStringToObject(root, "sync_id", sync_id.c_str());
    cJSON_AddStringToObject(root, "status", status.c_str());
    cJSON_AddStringToObject(root, "detail", detail.c_str());
    char* printed = cJSON_PrintUnformatted(root);
    std::string body = printed ? printed : "{}";
    cJSON_free(printed);
    cJSON_Delete(root);

    ResponseCollect col;
    const int code = signed_http_request(
        identity, server_url, HTTP_METHOD_POST, "POST", "/api/v1/device/report", body, col);
    return code == 200;
}

namespace {

struct OtaStreamCtx {
    const esp_partition_t* update_part = nullptr;
    uint64_t expected_size = 0;
    esp_ota_handle_t ota_handle = 0;
    bool ota_started = false;
    bool status_checked = false;
    bool failed = false;
    uint64_t written = 0;
    int http_status = 0;
    std::string error;
    mbedtls_sha256_context sha_ctx = {};
};

esp_err_t ota_http_event_handler(esp_http_client_event_t* evt) {
    auto* ctx = static_cast<OtaStreamCtx*>(evt->user_data);
    if (!ctx) return ESP_OK;

    if (evt->event_id == HTTP_EVENT_ON_DATA) {
        if (ctx->failed || evt->data_len <= 0) {
            return ctx->failed ? ESP_FAIL : ESP_OK;
        }
        if (!ctx->status_checked) {
            ctx->status_checked = true;
            ctx->http_status = esp_http_client_get_status_code(evt->client);
            if (ctx->http_status != 200) {
                ctx->failed = true;
                ctx->error = "http status " + std::to_string(ctx->http_status);
                return ESP_FAIL;
            }
        }
        const auto* bytes = static_cast<const uint8_t*>(evt->data);
        const size_t chunk_len = static_cast<size_t>(evt->data_len);
        if (!ctx->ota_started) {
            if (bytes[0] != 0xE9) {
                ctx->failed = true;
                ctx->error = "invalid ESP image magic";
                return ESP_FAIL;
            }
            const esp_err_t err = esp_ota_begin(
                ctx->update_part, OTA_WITH_SEQUENTIAL_WRITES, &ctx->ota_handle);
            if (err != ESP_OK) {
                ctx->failed = true;
                ctx->error = "esp_ota_begin failed: " + std::to_string(static_cast<int>(err));
                return ESP_FAIL;
            }
            ctx->ota_started = true;
        }
        if (ctx->written + chunk_len > ctx->expected_size) {
            ctx->failed = true;
            ctx->error = "firmware stream exceeded declared size";
            return ESP_FAIL;
        }
        const esp_err_t werr = esp_ota_write(ctx->ota_handle, bytes, chunk_len);
        if (werr != ESP_OK) {
            ctx->failed = true;
            ctx->error = "esp_ota_write failed: " + std::to_string(static_cast<int>(werr));
            return ESP_FAIL;
        }
        if (mbedtls_sha256_update(&ctx->sha_ctx, bytes, chunk_len) != 0) {
            ctx->failed = true;
            ctx->error = "sha256 update failed";
            return ESP_FAIL;
        }
        ctx->written += chunk_len;
    }
    return ESP_OK;
}

} // namespace

bool perform_signed_ota_update(
    const DeviceIdentity& identity,
    const std::string& server_url,
    const uint8_t server_sign_pub65[65],
    const OtaOffer& offer,
    std::string& out_error) {
    out_error.clear();

    uint8_t expected_sha32[32] = {};
    if (!frame_proto::ota::verify_manifest(
            server_sign_pub65,
            offer.version,
            offer.size_bytes,
            offer.sha256_hex,
            offer.signature_hex,
            expected_sha32)) {
        out_error = "manifest signature verification failed";
        return false;
    }

    const esp_partition_t* update_part = esp_ota_get_next_update_partition(nullptr);
    if (!update_part) {
        out_error = "no target OTA partition available";
        return false;
    }
    if (offer.size_bytes < kMinOtaFirmwareBytes || offer.size_bytes > update_part->size) {
        out_error = "firmware size out of OTA slot bounds";
        return false;
    }

    if (!ensure_valid_clock(server_url)) {
        out_error = "clock sync failed before OTA";
        return false;
    }

    const std::string path_and_query = "/api/v1/device/ota?version=" + offer.version;
    uint8_t nonce_bytes[16] = {};
    frame_proto::crypto::random_bytes(nonce_bytes, sizeof(nonce_bytes));
    const std::string nonce = frame_proto::signer::hex_encode(nonce_bytes, sizeof(nonce_bytes));
    const int64_t ts = static_cast<int64_t>(std::time(nullptr));

    std::string sig_b64;
    if (!frame_proto::signer::sign_request(
            identity.sign_priv32,
            "GET",
            path_and_query,
            identity.device_id,
            ts,
            nonce,
            nullptr,
            0,
            sig_b64)) {
        out_error = "failed to sign OTA request";
        return false;
    }

    OtaStreamCtx ctx;
    ctx.update_part = update_part;
    ctx.expected_size = offer.size_bytes;
    mbedtls_sha256_init(&ctx.sha_ctx);
    if (mbedtls_sha256_starts(&ctx.sha_ctx, 0) != 0) {
        mbedtls_sha256_free(&ctx.sha_ctx);
        out_error = "sha256 init failed";
        return false;
    }

    const std::string full_url = server_url + path_and_query;
    esp_http_client_config_t cfg = {};
    cfg.url = full_url.c_str();
    cfg.method = HTTP_METHOD_GET;
    cfg.timeout_ms = kOtaHttpTimeoutMs;
    cfg.buffer_size = 4096;
    cfg.buffer_size_tx = 1024;
    cfg.disable_auto_redirect = true;
    cfg.crt_bundle_attach = esp_crt_bundle_attach;
    cfg.event_handler = ota_http_event_handler;
    cfg.user_data = &ctx;

    esp_http_client_handle_t client = esp_http_client_init(&cfg);
    if (!client) {
        mbedtls_sha256_free(&ctx.sha_ctx);
        out_error = "http client init failed";
        return false;
    }

    esp_http_client_set_header(client, "X-Device-Id", identity.device_id.c_str());
    esp_http_client_set_header(client, "X-Timestamp", std::to_string(ts).c_str());
    esp_http_client_set_header(client, "X-Nonce", nonce.c_str());
    esp_http_client_set_header(client, "X-Device-Signature", sig_b64.c_str());

    const esp_err_t http_err = esp_http_client_perform(client);
    const int status = (http_err == ESP_OK) ? esp_http_client_get_status_code(client) : -1;
    esp_http_client_cleanup(client);

    uint8_t actual_sha32[32] = {};
    const bool sha_fin_ok = (mbedtls_sha256_finish(&ctx.sha_ctx, actual_sha32) == 0);
    mbedtls_sha256_free(&ctx.sha_ctx);

    if (http_err != ESP_OK || status != 200 || ctx.failed || !ctx.ota_started) {
        if (ctx.ota_started) {
            esp_ota_abort(ctx.ota_handle);
        }
        out_error = !ctx.error.empty()
            ? ctx.error
            : ("OTA download failed http_err=" + std::to_string(static_cast<int>(http_err))
                + " status=" + std::to_string(status));
        return false;
    }

    if (ctx.written != offer.size_bytes) {
        esp_ota_abort(ctx.ota_handle);
        out_error = "firmware size mismatch: got " + std::to_string(ctx.written)
            + " expected " + std::to_string(offer.size_bytes);
        return false;
    }

    uint8_t diff = 0;
    for (size_t i = 0; i < 32; ++i) {
        diff |= static_cast<uint8_t>(actual_sha32[i] ^ expected_sha32[i]);
    }
    if (!sha_fin_ok || diff != 0) {
        esp_ota_abort(ctx.ota_handle);
        out_error = "firmware SHA-256 verification mismatch";
        return false;
    }

    const esp_err_t end_err = esp_ota_end(ctx.ota_handle);
    if (end_err != ESP_OK) {
        out_error = "esp_ota_end failed: " + std::to_string(static_cast<int>(end_err));
        return false;
    }

    const esp_err_t boot_err = esp_ota_set_boot_partition(update_part);
    if (boot_err != ESP_OK) {
        out_error = "esp_ota_set_boot_partition failed: " + std::to_string(static_cast<int>(boot_err));
        return false;
    }

    ESP_LOGI(TAG, "OTA v%s (%llu bytes) verified & written to %s",
        offer.version.c_str(),
        static_cast<unsigned long long>(ctx.written),
        update_part->label);
    return true;
}

} // namespace app
