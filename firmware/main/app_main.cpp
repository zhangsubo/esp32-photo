#include "bsp_rev2/axp2101.h"
#include "bsp_rev2/board_io.h"
#include "bsp_rev2/epd_7in3e.h"
#include "bsp_rev2/shtc3.h"
#include "frame_proto/palette4.h"
#include "frame_proto/panel_recovery.h"
#include "frame_proto/request_signer.h"
#include "frame_proto/wifi_selector.h"
#include "portal/softap_portal.h"

#include "nvs_store.h"
#include "server_public_key.h"
#include "sync_client.h"

#include <cstring>
#include <memory>

#include "esp_event.h"
#include "esp_heap_caps.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_ota_ops.h"
#include "esp_sleep.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/event_groups.h"

namespace {
constexpr char TAG[] = "app_main";
constexpr uint32_t kPanelTimeoutMs = 90000;

RTC_DATA_ATTR char rtc_displayed_sha[65] = {};
RTC_DATA_ATTR char rtc_last_sync_id[40] = {};
RTC_DATA_ATTR char rtc_last_status[24] = {};
RTC_DATA_ATTR uint32_t rtc_wifi_fail_streak = 0;
RTC_DATA_ATTR bool rtc_has_ap_cache = false;
RTC_DATA_ATTR uint8_t rtc_ap_bssid[6] = {};
RTC_DATA_ATTR uint8_t rtc_ap_channel = 0;
RTC_DATA_ATTR char rtc_ota_fail_ver[36] = {};
RTC_DATA_ATTR uint8_t rtc_ota_fail_cnt = 0;

void mark_running_firmware_valid_if_pending() {
    const esp_partition_t* running = esp_ota_get_running_partition();
    if (!running) return;
    esp_ota_img_states_t state = ESP_OTA_IMG_UNDEFINED;
    if (esp_ota_get_state_partition(running, &state) == ESP_OK
        && state == ESP_OTA_IMG_PENDING_VERIFY) {
        const esp_err_t err = esp_ota_mark_app_valid_cancel_rollback();
        ESP_LOGI(TAG, "Confirmed OTA firmware valid on %s (err=%d)",
            running->label, static_cast<int>(err));
    }
}

class PanelHardwareAdapter {
public:
    PanelHardwareAdapter(bsp_rev2::Epd7in3e& epd, app::NvsStore& store)
        : epd_(epd), store_(store) {}

    bool initialize(bool reset) { return epd_.init_panel(kPanelTimeoutMs, reset); }
    bool refresh() { return true; } // display_buffer performs full refresh cycle atomically
    bool restart_available() { return store_.is_panel_restart_available(); }
    bool mark_restart() { return store_.set_panel_restart_marker(true); }
    void clear_restart_marker() { store_.set_panel_restart_marker(false); }

private:
    bsp_rev2::Epd7in3e& epd_;
    app::NvsStore& store_;
};

class StaConnector {
public:
    StaConnector(const std::vector<app::WifiEntry>& entries)
        : entries_(entries), events_(xEventGroupCreate()) {}

    ~StaConnector() {
        if (events_) vEventGroupDelete(events_);
    }

    int64_t now_ms() const { return esp_timer_get_time() / 1000; }

    bool init() {
        netif_ = esp_netif_create_default_wifi_sta();
        wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();
        if (esp_wifi_init(&cfg) != ESP_OK) return false;
        esp_wifi_set_storage(WIFI_STORAGE_RAM);
        esp_wifi_set_mode(WIFI_MODE_STA);
        esp_wifi_set_ps(WIFI_PS_NONE);
        esp_event_handler_register(WIFI_EVENT, ESP_EVENT_ANY_ID, &StaConnector::on_event, this);
        esp_event_handler_register(IP_EVENT, IP_EVENT_STA_GOT_IP, &StaConnector::on_event, this);
        return true;
    }

    bool begin(size_t slot) {
        if (slot >= entries_.size()) return false;
        retries_left_ = 2;
        wifi_config_t wcfg = {};
        std::strncpy(reinterpret_cast<char*>(wcfg.sta.ssid), entries_[slot].ssid.c_str(), sizeof(wcfg.sta.ssid) - 1);
        std::strncpy(reinterpret_cast<char*>(wcfg.sta.password), entries_[slot].password.c_str(), sizeof(wcfg.sta.password) - 1);
        wcfg.sta.scan_method = WIFI_ALL_CHANNEL_SCAN;
        wcfg.sta.sort_method = WIFI_CONNECT_AP_BY_SIGNAL;
        if (slot == 0 && rtc_has_ap_cache) {
            std::memcpy(wcfg.sta.bssid, rtc_ap_bssid, 6);
            wcfg.sta.bssid_set = true;
            wcfg.sta.channel = rtc_ap_channel;
        }
        xEventGroupClearBits(events_, kBitGotIp | kBitDisconn);
        if (esp_wifi_set_config(WIFI_IF_STA, &wcfg) != ESP_OK) return false;
        return esp_wifi_start() == ESP_OK;
    }

    frame_proto::wifi::Event wait(uint32_t timeout_ms) {
        const EventBits_t bits = xEventGroupWaitBits(
            events_, kBitGotIp | kBitDisconn, pdTRUE, pdFALSE, pdMS_TO_TICKS(timeout_ms));
        if (bits & kBitGotIp) return frame_proto::wifi::Event::got_ip;
        if (bits & kBitDisconn) return frame_proto::wifi::Event::disconnected;
        return frame_proto::wifi::Event::timeout;
    }

    void online(size_t slot) {
        wifi_ap_record_t ap = {};
        if (esp_wifi_sta_get_ap_info(&ap) == ESP_OK) {
            std::memcpy(rtc_ap_bssid, ap.bssid, 6);
            rtc_ap_channel = ap.primary;
            rtc_has_ap_cache = true;
            wifi_ap_record_t* unused = &ap;
            (void)unused;
        }
        if (slot > 0) rtc_has_ap_cache = false;
        wifi_ap_record_t r = {};
        if (esp_wifi_sta_get_ap_info(&r) == ESP_OK) rssi_ = r.rssi;
    }

    bool stop() {
        esp_wifi_disconnect();
        esp_wifi_stop();
        return true;
    }

    void deinit() {
        esp_event_handler_unregister(WIFI_EVENT, ESP_EVENT_ANY_ID, &StaConnector::on_event);
        esp_event_handler_unregister(IP_EVENT, IP_EVENT_STA_GOT_IP, &StaConnector::on_event);
        esp_wifi_stop();
        esp_wifi_deinit();
        if (netif_) esp_netif_destroy_default_wifi(netif_);
    }

    int rssi() const { return rssi_; }

private:
    static constexpr EventBits_t kBitGotIp = BIT0;
    static constexpr EventBits_t kBitDisconn = BIT1;

    static void on_event(void* arg, esp_event_base_t base, int32_t id, void*) {
        auto* self = static_cast<StaConnector*>(arg);
        if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
            xEventGroupSetBits(self->events_, kBitGotIp);
        } else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_START) {
            esp_wifi_set_ps(WIFI_PS_NONE);
            esp_wifi_connect();
        } else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_DISCONNECTED) {
            rtc_has_ap_cache = false;
            if (self->retries_left_ > 0) {
                --self->retries_left_;
                wifi_config_t cur = {};
                if (esp_wifi_get_config(WIFI_IF_STA, &cur) == ESP_OK && cur.sta.bssid_set) {
                    cur.sta.bssid_set = false;
                    cur.sta.channel = 0;
                    std::memset(cur.sta.bssid, 0, sizeof(cur.sta.bssid));
                    esp_wifi_set_config(WIFI_IF_STA, &cur);
                }
                esp_wifi_connect();
            } else {
                xEventGroupSetBits(self->events_, kBitDisconn);
            }
        }
    }

    const std::vector<app::WifiEntry>& entries_;
    EventGroupHandle_t events_ = nullptr;
    esp_netif_t* netif_ = nullptr;
    int rssi_ = -60;
    int retries_left_ = 0;
};

const char* wake_reason_str(bsp_rev2::WakeCause c) {
    switch (c) {
        case bsp_rev2::WakeCause::Timer: return "timer";
        case bsp_rev2::WakeCause::KeyButton: return "key";
        case bsp_rev2::WakeCause::BootButton: return "boot";
        default: return "cold";
    }
}

bool render_wire_to_epd(
    bsp_rev2::Epd7in3e& epd,
    app::NvsStore& store,
    const uint8_t* wire_192k,
    size_t wire_len,
    uint16_t rotation) {
    auto* epd_buf = static_cast<uint8_t*>(
        heap_caps_malloc(frame_proto::palette4::kDataSize, MALLOC_CAP_SPIRAM | MALLOC_CAP_8BIT));
    if (!epd_buf) return false;

    if (!frame_proto::palette4::decode_to_epd_buffer(wire_192k, wire_len, rotation, epd_buf)) {
        heap_caps_free(epd_buf);
        return false;
    }

    PanelHardwareAdapter hw(epd, store);
    frame_proto::PanelRecovery<PanelHardwareAdapter> recovery(hw);
    bool ok = recovery.prepare();
    if (ok) {
        ok = epd.display_buffer(epd_buf, kPanelTimeoutMs);
        if (ok) {
            recovery.refresh();
        }
    }
    heap_caps_free(epd_buf);

    if (!ok && recovery.needs_restart()) {
        esp_restart();
    }
    return ok;
}

} // namespace

extern "C" void app_main(void) {
    bsp_rev2::init_leds();
    bsp_rev2::disable_audio_amp();
    bsp_rev2::init_buttons();
    const auto wake_cause = bsp_rev2::detect_wake_cause();

    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());

    app::NvsStore store;
    ESP_ERROR_CHECK(store.init() ? ESP_OK : ESP_FAIL);

    app::DeviceIdentity identity;
    ESP_ERROR_CHECK(store.load_or_create_identity(identity) ? ESP_OK : ESP_FAIL);
    auto effective_cfg = store.load_effective_config();

    auto i2c = bsp_rev2::init_i2c_bus();
    bsp_rev2::Axp2101 pmic;
    bsp_rev2::Shtc3 shtc3;
    pmic.init(i2c);
    shtc3.init(i2c);

    const auto bat = pmic.read_battery();
    const auto env = shtc3.measure_and_sleep(effective_cfg.shtc3_temp_offset_c);
    ESP_LOGI(TAG, "Boot telemetry: id=%s fw=%s bat=%u%% (%umV, chg=%d, vbus=%d) shtc3_valid=%d",
        identity.device_id.c_str(), app::kFirmwareVersion, bat.percent, bat.voltage_mv,
        bat.charging ? 1 : 0, bat.vbus_present ? 1 : 0, env.valid ? 1 : 0);

    bsp_rev2::Epd7in3e epd;
    auto wifi_list = store.load_wifi_list();

    // Enter SoftAP management portal if KEY held 1.5s or device unconfigured.
    const bool enter_portal = bsp_rev2::is_key_long_pressed(1500)
        || wifi_list.empty()
        || effective_cfg.server_url.empty();

    if (enter_portal) {
        mark_running_firmware_valid_if_pending();
        bsp_rev2::set_green_led(true);
        portal::PortalContext pctx;
        pctx.device_id = identity.device_id;
        pctx.sign_pubkey_hex = frame_proto::signer::hex_encode(identity.sign_pub65, 65);
        pctx.kx_pubkey_hex = frame_proto::signer::hex_encode(identity.kx_pub65, 65);
        pctx.effective_cfg = effective_cfg;
        for (const auto& w : wifi_list) pctx.saved_ssids.push_back(w.ssid);
        pctx.battery_mv = bat.voltage_mv;
        pctx.battery_pct = bat.percent;
        pctx.charging = bat.charging;
        pctx.indoor_temp_c = env.temp_c;
        pctx.indoor_hum_pct = env.hum_pct;
        pctx.on_add_wifi = [&](const std::string& s, const std::string& p) { return store.add_wifi(s, p); };
        pctx.on_clear_wifi = [&]() { return store.clear_wifi(); };
        pctx.on_set_server_url = [&](const std::string& u) { return store.save_local_server_url(u); };
        pctx.on_local_frame = [&](const uint8_t* wire, size_t len) {
            return render_wire_to_epd(epd, store, wire, len, effective_cfg.rotation);
        };

        const auto outcome = portal::run_softap_portal(pctx);
        bsp_rev2::set_green_led(false);
        if (outcome == portal::PortalOutcome::IdleTimeout) {
            epd.enter_deep_sleep();
            bsp_rev2::shutdown_audio_codecs(i2c);
            pmic.prepare_for_deep_sleep();
            bsp_rev2::enter_deep_sleep(3600);
        }
        wifi_list = store.load_wifi_list();
        effective_cfg = store.load_effective_config();
    }

    uint64_t sleep_seconds = 3600;
    if (!wifi_list.empty() && !effective_cfg.server_url.empty()) {
        StaConnector sta(wifi_list);
        if (sta.init()) {
            const size_t slot = frame_proto::wifi::connect_best_slot(wifi_list.size(), sta);
            if (slot < wifi_list.size()) {
                ESP_LOGI(TAG, "Wi-Fi connected slot=%u rssi=%d -> syncing %s",
                    unsigned(slot), sta.rssi(), effective_cfg.server_url.c_str());

                app::SyncRequestTelemetry tel;
                tel.displayed_sha256 = rtc_displayed_sha;
                tel.last_sync_id = rtc_last_sync_id;
                tel.last_sync_status = rtc_last_status;
                tel.wake_reason = wake_reason_str(wake_cause);
                tel.battery_mv = bat.voltage_mv;
                tel.battery_pct = bat.percent;
                tel.charging = bat.charging;
                tel.rssi = sta.rssi();
                tel.indoor_temp_c = env.temp_c;
                tel.indoor_hum_pct = env.hum_pct;
                tel.has_indoor = env.valid;
                tel.local_config_revision = effective_cfg.applied_server_revision;

                const auto sync_res = app::perform_sync(
                    identity, effective_cfg.server_url, ESP_PHOTO_SERVER_SIGN_PUBKEY, tel);

                if (sync_res.ok) {
                    rtc_wifi_fail_streak = 0;
                    mark_running_firmware_valid_if_pending();
                    sleep_seconds = sync_res.sleep_seconds;
                    ESP_LOGI(TAG, "Sync ok=1 has_new_frame=%d ota=%s srv_rev=%llu sleep=%llu",
                        sync_res.has_new_frame ? 1 : 0,
                        sync_res.ota.available ? sync_res.ota.version.c_str() : "none",
                        static_cast<unsigned long long>(sync_res.server_config_revision),
                        static_cast<unsigned long long>(sleep_seconds));
                    if (sync_res.server_config_revision > effective_cfg.applied_server_revision) {
                        app::fetch_and_apply_config(
                            identity,
                            effective_cfg.server_url,
                            ESP_PHOTO_SERVER_SIGN_PUBKEY,
                            store,
                            effective_cfg.applied_server_revision);
                        effective_cfg = store.load_effective_config();
                    }

                    if (sync_res.ota.available) {
                        const bool same_fail_ver = (std::strcmp(rtc_ota_fail_ver, sync_res.ota.version.c_str()) == 0);
                        const uint8_t fail_cnt = same_fail_ver ? rtc_ota_fail_cnt : 0;
                        const bool low_battery_block = (bat.valid && !bat.charging && !bat.vbus_present && bat.percent < 25);
                        if (fail_cnt >= 3) {
                            ESP_LOGW(TAG, "OTA v%s skipped after %u consecutive failures",
                                sync_res.ota.version.c_str(), unsigned(fail_cnt));
                        } else if (low_battery_block) {
                            ESP_LOGW(TAG, "OTA v%s deferred due to low battery (%u%%, no USB)",
                                sync_res.ota.version.c_str(), unsigned(bat.percent));
                        } else {
                            ESP_LOGI(TAG, "Starting signed OTA update -> v%s (%llu bytes)",
                                sync_res.ota.version.c_str(),
                                static_cast<unsigned long long>(sync_res.ota.size_bytes));
                            bsp_rev2::set_green_led(true);
                            std::string ota_err;
                            const bool ota_ok = app::perform_signed_ota_update(
                                identity,
                                effective_cfg.server_url,
                                ESP_PHOTO_SERVER_SIGN_PUBKEY,
                                sync_res.ota,
                                ota_err);
                            bsp_rev2::set_green_led(false);
                            if (ota_ok) {
                                rtc_ota_fail_ver[0] = '\0';
                                rtc_ota_fail_cnt = 0;
                                app::report_device_status(
                                    identity,
                                    effective_cfg.server_url,
                                    sync_res.sync_id,
                                    "ota_reboot",
                                    "upgrading to v" + sync_res.ota.version);
                                ESP_LOGI(TAG, "OTA v%s staged; restarting into new slot",
                                    sync_res.ota.version.c_str());
                                sta.deinit();
                                vTaskDelay(pdMS_TO_TICKS(100));
                                esp_restart();
                            } else {
                                std::strncpy(
                                    rtc_ota_fail_ver,
                                    sync_res.ota.version.c_str(),
                                    sizeof(rtc_ota_fail_ver) - 1);
                                rtc_ota_fail_ver[sizeof(rtc_ota_fail_ver) - 1] = '\0';
                                rtc_ota_fail_cnt = static_cast<uint8_t>(fail_cnt + 1);
                                ESP_LOGE(TAG, "OTA v%s failed (%u/3): %s",
                                    sync_res.ota.version.c_str(),
                                    unsigned(rtc_ota_fail_cnt),
                                    ota_err.c_str());
                                app::report_device_status(
                                    identity,
                                    effective_cfg.server_url,
                                    sync_res.sync_id,
                                    "ota_failed",
                                    ota_err);
                            }
                        }
                    }

                    // Turn off Wi-Fi radio immediately before panel refresh to save battery!
                    sta.deinit();

                    if (sync_res.has_new_frame) {
                        bsp_rev2::set_green_led(true);
                        const bool drawn = render_wire_to_epd(
                            epd,
                            store,
                            sync_res.palette4_wire.data(),
                            sync_res.palette4_wire.size(),
                            sync_res.rotation);
                        bsp_rev2::set_green_led(false);
                        ESP_LOGI(TAG, "EPD refresh result=%d", drawn ? 1 : 0);

                        std::strncpy(rtc_last_sync_id, sync_res.sync_id.c_str(), sizeof(rtc_last_sync_id) - 1);
                        if (drawn) {
                            std::strncpy(rtc_displayed_sha, sync_res.frame_sha256.c_str(), sizeof(rtc_displayed_sha) - 1);
                            std::strncpy(rtc_last_status, "ok", sizeof(rtc_last_status) - 1);
                        } else {
                            std::strncpy(rtc_last_status, "panel_busy", sizeof(rtc_last_status) - 1);
                        }
                    }
                } else {
                    sta.deinit();
                    bsp_rev2::set_red_led(true);
                    vTaskDelay(pdMS_TO_TICKS(150));
                    bsp_rev2::set_red_led(false);
                    ++rtc_wifi_fail_streak;
                    sleep_seconds = frame_proto::wifi::backoff_sleep_seconds(rtc_wifi_fail_streak);
                    ESP_LOGW(TAG, "Sync failed; backoff sleep=%llu s", static_cast<unsigned long long>(sleep_seconds));
                }
            } else {
                sta.deinit();
                ++rtc_wifi_fail_streak;
                sleep_seconds = frame_proto::wifi::backoff_sleep_seconds(rtc_wifi_fail_streak);
                ESP_LOGW(TAG, "No Wi-Fi connected; backoff sleep=%llu s", static_cast<unsigned long long>(sleep_seconds));
            }
        }
    }

    epd.enter_deep_sleep();
    bsp_rev2::shutdown_audio_codecs(i2c);
    pmic.prepare_for_deep_sleep();
    bsp_rev2::enter_deep_sleep(sleep_seconds);
}
