#include "nvs_store.h"
#include "frame_proto/crypto_backend.h"
#include "frame_proto/request_signer.h"

#include <cstdio>
#include <cstring>

#include "cJSON.h"
#include "esp_log.h"
#include "esp_mac.h"
#include "nvs.h"
#include "nvs_flash.h"

namespace app {
namespace {
constexpr char TAG[] = "nvs_store";
constexpr char kNamespace[] = "esp_photo";
constexpr size_t kMaxWifiSlots = 3;

bool read_blob(nvs_handle_t h, const char* key, uint8_t* dst, size_t expected) {
    size_t len = expected;
    return nvs_get_blob(h, key, dst, &len) == ESP_OK && len == expected;
}

std::string read_str(nvs_handle_t h, const char* key) {
    size_t len = 0;
    if (nvs_get_str(h, key, nullptr, &len) != ESP_OK || len == 0) {
        return {};
    }
    std::string s(len, '\0');
    if (nvs_get_str(h, key, s.data(), &len) != ESP_OK) {
        return {};
    }
    if (!s.empty() && s.back() == '\0') s.pop_back();
    return s;
}

} // namespace

bool NvsStore::init() {
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        nvs_flash_erase();
        err = nvs_flash_init();
    }
    return err == ESP_OK;
}

bool NvsStore::load_or_create_identity(DeviceIdentity& out) {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READWRITE, &h) != ESP_OK) return false;

    out.device_id = read_str(h, "dev_id");
    if (out.device_id.empty()) {
        uint8_t mac[6] = {};
        esp_read_mac(mac, ESP_MAC_WIFI_STA);
        char buf[32];
        std::snprintf(buf, sizeof(buf), "frame-%02x%02x%02x", mac[3], mac[4], mac[5]);
        out.device_id = buf;
        nvs_set_str(h, "dev_id", out.device_id.c_str());
    }

    if (!read_blob(h, "sign_sk", out.sign_priv32, 32) ||
        !read_blob(h, "sign_pk", out.sign_pub65, 65)) {
        if (!frame_proto::crypto::generate_p256_keypair(out.sign_priv32, out.sign_pub65)) {
            nvs_close(h);
            return false;
        }
        nvs_set_blob(h, "sign_sk", out.sign_priv32, 32);
        nvs_set_blob(h, "sign_pk", out.sign_pub65, 65);
        ESP_LOGI(TAG, "Generated new device P-256 signing keypair");
    }

    if (!read_blob(h, "kx_sk", out.kx_priv32, 32) ||
        !read_blob(h, "kx_pk", out.kx_pub65, 65)) {
        if (!frame_proto::crypto::generate_p256_keypair(out.kx_priv32, out.kx_pub65)) {
            nvs_close(h);
            return false;
        }
        nvs_set_blob(h, "kx_sk", out.kx_priv32, 32);
        nvs_set_blob(h, "kx_pk", out.kx_pub65, 65);
        ESP_LOGI(TAG, "Generated new device P-256 ECDH keypair");
    }

    nvs_commit(h);
    nvs_close(h);
    return true;
}

std::vector<WifiEntry> NvsStore::load_wifi_list() {
    std::vector<WifiEntry> out;
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READONLY, &h) != ESP_OK) return out;
    uint8_t cnt = 0;
    if (nvs_get_u8(h, "wifi_cnt", &cnt) == ESP_OK) {
        if (cnt > kMaxWifiSlots) cnt = kMaxWifiSlots;
        for (uint8_t i = 0; i < cnt; ++i) {
            char sk[24], pk[24];
            std::snprintf(sk, sizeof(sk), "wifi_s%u", i);
            std::snprintf(pk, sizeof(pk), "wifi_p%u", i);
            std::string ssid = read_str(h, sk);
            std::string pass = read_str(h, pk);
            if (!ssid.empty()) out.push_back({ssid, pass});
        }
    }
    nvs_close(h);
    return out;
}

bool NvsStore::add_wifi(const std::string& ssid, const std::string& password) {
    if (ssid.empty() || ssid.size() > 32 || password.size() > 64) return false;
    auto list = load_wifi_list();
    // Replace if exists, otherwise keep most recent up to 3 slots (newest first).
    std::vector<WifiEntry> updated;
    updated.push_back({ssid, password});
    for (const auto& item : list) {
        if (item.ssid != ssid && updated.size() < kMaxWifiSlots) {
            updated.push_back(item);
        }
    }

    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READWRITE, &h) != ESP_OK) return false;
    nvs_set_u8(h, "wifi_cnt", static_cast<uint8_t>(updated.size()));
    for (size_t i = 0; i < updated.size(); ++i) {
        char sk[24], pk[24];
        std::snprintf(sk, sizeof(sk), "wifi_s%u", unsigned(i));
        std::snprintf(pk, sizeof(pk), "wifi_p%u", unsigned(i));
        nvs_set_str(h, sk, updated[i].ssid.c_str());
        nvs_set_str(h, pk, updated[i].password.c_str());
    }
    const bool ok = nvs_commit(h) == ESP_OK;
    nvs_close(h);
    return ok;
}

bool NvsStore::clear_wifi() {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READWRITE, &h) != ESP_OK) return false;
    nvs_set_u8(h, "wifi_cnt", 0);
    const bool ok = nvs_commit(h) == ESP_OK;
    nvs_close(h);
    return ok;
}

std::string NvsStore::load_local_server_url() {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READONLY, &h) != ESP_OK) return {};
    std::string out = read_str(h, "local_srv_url");
    nvs_close(h);
    return out;
}

bool NvsStore::save_local_server_url(const std::string& url) {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READWRITE, &h) != ESP_OK) return false;
    esp_err_t err = nvs_set_str(h, "local_srv_url", url.c_str());
    if (err == ESP_OK) err = nvs_commit(h);
    nvs_close(h);
    return err == ESP_OK;
}

std::string NvsStore::load_server_override_json() {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READONLY, &h) != ESP_OK) return {};
    std::string out = read_str(h, "srv_cfg_json");
    nvs_close(h);
    return out;
}

bool NvsStore::save_server_override_json(const std::string& json) {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READWRITE, &h) != ESP_OK) return false;
    esp_err_t err = nvs_set_str(h, "srv_cfg_json", json.c_str());
    if (err == ESP_OK) err = nvs_commit(h);
    nvs_close(h);
    return err == ESP_OK;
}

bool NvsStore::parse_server_override_json(
    const std::string& json,
    frame_proto::config::ServerOverrideConfig& out) {
    if (json.empty()) return false;
    cJSON* root = cJSON_Parse(json.c_str());
    if (!root) return false;

    cJSON* auth = cJSON_GetObjectItemCaseSensitive(root, "authority");
    cJSON* rev = cJSON_GetObjectItemCaseSensitive(root, "config_revision");
    if (!cJSON_IsString(auth) || std::strcmp(auth->valuestring, "server_override") != 0 ||
        !cJSON_IsNumber(rev)) {
        cJSON_Delete(root);
        return false;
    }

    out.has_override = true;
    out.authority = auth->valuestring;
    out.config_revision = static_cast<uint64_t>(rev->valuedouble);

    cJSON* mode = cJSON_GetObjectItemCaseSensitive(root, "display_mode");
    if (cJSON_IsString(mode)) out.display_mode = mode->valuestring;
    cJSON* rot = cJSON_GetObjectItemCaseSensitive(root, "rotation");
    if (cJSON_IsNumber(rot)) out.rotation = static_cast<uint16_t>(rot->valueint);

    cJSON* wc = cJSON_GetObjectItemCaseSensitive(root, "weather_city");
    if (cJSON_IsObject(wc)) {
        cJSON* cname = cJSON_GetObjectItemCaseSensitive(wc, "name");
        if (cJSON_IsString(cname)) out.weather_city_name = cname->valuestring;
    }

    cJSON* lp = cJSON_GetObjectItemCaseSensitive(root, "local_admin_policy");
    if (cJSON_IsObject(lp)) {
        cJSON* sc = cJSON_GetObjectItemCaseSensitive(lp, "shared_code_hash");
        cJSON* allow_photo = cJSON_GetObjectItemCaseSensitive(lp, "allow_local_photo");
        cJSON* lock_srv = cJSON_GetObjectItemCaseSensitive(lp, "lock_server_url");
        cJSON* offset = cJSON_GetObjectItemCaseSensitive(lp, "shtc3_temp_offset_c");
        if (cJSON_IsString(sc)) out.shared_code_hash = sc->valuestring;
        if (cJSON_IsBool(allow_photo)) out.allow_local_photo = cJSON_IsTrue(allow_photo);
        if (cJSON_IsBool(lock_srv)) out.lock_server_url = cJSON_IsTrue(lock_srv);
        if (cJSON_IsNumber(offset)) out.shtc3_temp_offset_c = static_cast<float>(offset->valuedouble);
    }

    cJSON_Delete(root);
    return true;
}

frame_proto::config::EffectiveConfig NvsStore::load_effective_config() {
    frame_proto::config::DeviceDefaults defs;
    frame_proto::config::LocalOverrides local;
    const std::string srv_url = load_local_server_url();
    if (!srv_url.empty()) {
        local.has_server_url = true;
        local.server_url = srv_url;
    }
    frame_proto::config::ServerOverrideConfig srv_cfg;
    parse_server_override_json(load_server_override_json(), srv_cfg);
    return frame_proto::config::merge(defs, local, srv_cfg);
}

bool NvsStore::is_panel_restart_available() {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READONLY, &h) != ESP_OK) return true;
    uint8_t used = 0;
    esp_err_t err = nvs_get_u8(h, "panel_reboot", &used);
    nvs_close(h);
    if (err == ESP_ERR_NVS_NOT_FOUND) return true;
    return err == ESP_OK && used == 0;
}

bool NvsStore::set_panel_restart_marker(bool used) {
    nvs_handle_t h;
    if (nvs_open(kNamespace, NVS_READWRITE, &h) != ESP_OK) return false;
    esp_err_t err = nvs_set_u8(h, "panel_reboot", used ? 1 : 0);
    if (err == ESP_OK) err = nvs_commit(h);
    nvs_close(h);
    return err == ESP_OK;
}

} // namespace app
