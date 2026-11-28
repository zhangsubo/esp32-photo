#include "sync_client.h"
#include "frame_proto/crypto_backend.h"
#include "frame_proto/epf1.h"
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
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

namespace app {
namespace {
constexpr char TAG[] = "sync_client";
constexpr int kHttpTimeoutMs = 45000;
constexpr size_t kMaxEnvelopeBytes = 256 * 1024;

struct ResponseCollect {
    std::vector<uint8_t> body;
    uint64_t sleep_seconds = 3600;
    int64_t server_time = 0;
    uint64_t config_version = 0;
    uint16_t rotation = 180;
    std::string frame_sha256;
    std::string sync_id;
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

bool ensure_valid_clock(const std::string& server_url) {
    if (std::time(nullptr) >= 1700000000LL) {
        return true;
    }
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
    cJSON_AddStringToObject(root, "fw_version", "0.2.0");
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

} // namespace app
