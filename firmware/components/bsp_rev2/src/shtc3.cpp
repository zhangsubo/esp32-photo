#include "bsp_rev2/shtc3.h"
#include "bsp_rev2/board_pins.h"

#include "esp_log.h"
#include "esp_rom_sys.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

namespace bsp_rev2 {
namespace {
constexpr char TAG[] = "shtc3";
constexpr uint16_t kCmdWakeup     = 0x3517;
constexpr uint16_t kCmdSleep      = 0xB098;
constexpr uint16_t kCmdMeasNormal = 0x7866;
} // namespace

bool Shtc3::send_cmd(uint16_t cmd) {
    if (!dev_) return false;
    uint8_t pkt[2] = {static_cast<uint8_t>(cmd >> 8), static_cast<uint8_t>(cmd & 0xFF)};
    return i2c_master_transmit(dev_, pkt, sizeof(pkt), 1000) == ESP_OK;
}

bool Shtc3::check_crc(const uint8_t* data, size_t len, uint8_t expected) {
    uint8_t crc = 0xFF;
    for (size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int b = 0; b < 8; ++b) {
            crc = (crc & 0x80) ? static_cast<uint8_t>((crc << 1) ^ 0x31) : static_cast<uint8_t>(crc << 1);
        }
    }
    return crc == expected;
}

bool Shtc3::init(i2c_master_bus_handle_t bus) {
    if (!bus) return false;
    if (!dev_) {
        i2c_device_config_t cfg = {};
        cfg.dev_addr_length = I2C_ADDR_BIT_LEN_7;
        cfg.device_address = pins::kShtc3Addr;
        cfg.scl_speed_hz = 100000;
        if (i2c_master_bus_add_device(bus, &cfg, &dev_) != ESP_OK) {
            ESP_LOGW(TAG, "failed to add SHTC3 I2C device");
            return false;
        }
    }
    return true;
}

Shtc3Reading Shtc3::measure_and_sleep(float temp_offset_c) {
    Shtc3Reading out;
    if (!dev_) return out;

    if (!send_cmd(kCmdWakeup)) {
        ESP_LOGW(TAG, "SHTC3 wakeup failed");
        return out;
    }
    esp_rom_delay_us(1000);

    if (!send_cmd(kCmdMeasNormal)) {
        ESP_LOGW(TAG, "SHTC3 measure cmd failed");
        send_cmd(kCmdSleep);
        return out;
    }
    vTaskDelay(pdMS_TO_TICKS(20) + 1);

    uint8_t buf[6] = {};
    if (i2c_master_receive(dev_, buf, sizeof(buf), 1000) != ESP_OK) {
        send_cmd(kCmdSleep);
        return out;
    }
    send_cmd(kCmdSleep);

    if (!check_crc(buf, 2, buf[2]) || !check_crc(buf + 3, 2, buf[5])) {
        ESP_LOGW(TAG, "SHTC3 CRC mismatch");
        return out;
    }

    const uint16_t raw_t = (uint16_t(buf[0]) << 8) | buf[1];
    const uint16_t raw_h = (uint16_t(buf[3]) << 8) | buf[4];
    out.temp_c = -45.0f + 175.0f * (float(raw_t) / 65536.0f) + temp_offset_c;
    out.hum_pct = 100.0f * (float(raw_h) / 65536.0f);
    if (out.hum_pct < 0.0f) out.hum_pct = 0.0f;
    if (out.hum_pct > 100.0f) out.hum_pct = 100.0f;
    out.valid = true;
    ESP_LOGI(TAG, "SHTC3 temp=%.1fC hum=%.1f%%", out.temp_c, out.hum_pct);
    return out;
}

} // namespace bsp_rev2
