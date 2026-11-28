#include "bsp_rev2/board_io.h"
#include "bsp_rev2/board_pins.h"

#include "driver/gpio.h"
#include "driver/rtc_io.h"
#include "esp_log.h"
#include "esp_sleep.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

namespace bsp_rev2 {
namespace {
constexpr char TAG[] = "board_io";
} // namespace

void init_leds() {
    gpio_config_t cfg = {};
    cfg.intr_type = GPIO_INTR_DISABLE;
    cfg.mode = GPIO_MODE_OUTPUT;
    cfg.pin_bit_mask = (1ULL << pins::kLedRed) | (1ULL << pins::kLedGreen);
    cfg.pull_up_en = GPIO_PULLUP_DISABLE;
    cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    gpio_config(&cfg);
    set_red_led(false);
    set_green_led(false);
}

void set_red_led(bool on) { gpio_set_level(pins::kLedRed, on ? 0 : 1); }
void set_green_led(bool on) { gpio_set_level(pins::kLedGreen, on ? 0 : 1); }

void init_buttons() {
    gpio_config_t cfg = {};
    cfg.intr_type = GPIO_INTR_DISABLE;
    cfg.mode = GPIO_MODE_INPUT;
    cfg.pin_bit_mask = (1ULL << pins::kBtnBoot) | (1ULL << pins::kBtnKey);
    cfg.pull_up_en = GPIO_PULLUP_ENABLE;
    cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    gpio_config(&cfg);
}

WakeCause detect_wake_cause() {
    const auto cause = esp_sleep_get_wakeup_cause();
    if (cause == ESP_SLEEP_WAKEUP_TIMER) {
        return WakeCause::Timer;
    }
    if (cause == ESP_SLEEP_WAKEUP_EXT1) {
        const uint64_t mask = esp_sleep_get_ext1_wakeup_status();
        if (mask & (1ULL << pins::kBtnKey)) return WakeCause::KeyButton;
        if (mask & (1ULL << pins::kBtnBoot)) return WakeCause::BootButton;
    }
    return WakeCause::ColdBoot;
}

bool is_key_long_pressed(uint32_t hold_ms) {
    if (gpio_get_level(pins::kBtnKey) != 0) return false;
    const uint32_t steps = hold_ms / 50;
    for (uint32_t i = 0; i < steps; ++i) {
        vTaskDelay(pdMS_TO_TICKS(50));
        if (gpio_get_level(pins::kBtnKey) != 0) {
            return false;
        }
    }
    return true;
}

i2c_master_bus_handle_t init_i2c_bus() {
    i2c_master_bus_config_t cfg = {};
    cfg.clk_source = I2C_CLK_SRC_DEFAULT;
    cfg.i2c_port = I2C_NUM_0;
    cfg.scl_io_num = static_cast<gpio_num_t>(pins::kI2cScl);
    cfg.sda_io_num = static_cast<gpio_num_t>(pins::kI2cSda);
    cfg.glitch_ignore_cnt = 7;
    cfg.flags.enable_internal_pullup = true;
    i2c_master_bus_handle_t handle = nullptr;
    if (i2c_new_master_bus(&cfg, &handle) != ESP_OK) {
        ESP_LOGE(TAG, "i2c_new_master_bus failed");
        return nullptr;
    }
    return handle;
}

void disable_audio_amp() {
    rtc_gpio_hold_dis(pins::kAmpEnable);
    rtc_gpio_deinit(pins::kAmpEnable);

    gpio_config_t cfg = {};
    cfg.intr_type = GPIO_INTR_DISABLE;
    cfg.mode = GPIO_MODE_OUTPUT;
    cfg.pin_bit_mask = (1ULL << pins::kAmpEnable);
    cfg.pull_up_en = GPIO_PULLUP_DISABLE;
    cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    gpio_config(&cfg);
    gpio_set_level(pins::kAmpEnable, 0);
}

void shutdown_audio_codecs(i2c_master_bus_handle_t bus) {
    if (!bus) {
        ESP_LOGI(TAG, "Audio codec shutdown skipped (no I2C bus)");
        return;
    }

    auto write_reg = [](i2c_master_dev_handle_t dev, uint8_t reg, uint8_t val) -> bool {
        uint8_t pkt[2] = {reg, val};
        return i2c_master_transmit(dev, pkt, sizeof(pkt), 100) == ESP_OK;
    };
    auto read_reg = [](i2c_master_dev_handle_t dev, uint8_t reg, uint8_t* val) -> bool {
        return i2c_master_transmit_receive(dev, &reg, 1, val, 1, 100) == ESP_OK;
    };
    auto update_bits = [&](i2c_master_dev_handle_t dev, uint8_t reg, uint8_t clear_mask, uint8_t set_mask) -> bool {
        uint8_t val = 0;
        if (!read_reg(dev, reg, &val)) return false;
        const uint8_t next = static_cast<uint8_t>((val & ~clear_mask) | set_mask);
        return write_reg(dev, reg, next);
    };

    bool es8311_ok = false;
    i2c_device_config_t es8311_cfg = {};
    es8311_cfg.dev_addr_length = I2C_ADDR_BIT_LEN_7;
    es8311_cfg.device_address = pins::kEs8311Addr;
    es8311_cfg.scl_speed_hz = 100000;
    i2c_master_dev_handle_t es8311_dev = nullptr;
    if (i2c_master_bus_add_device(bus, &es8311_cfg, &es8311_dev) == ESP_OK) {
        es8311_ok = update_bits(es8311_dev, 0x31, 0x00, 0x60)
            && update_bits(es8311_dev, 0x00, 0x80, 0x00)
            && update_bits(es8311_dev, 0x01, 0x3F, 0x00);
        i2c_master_bus_rm_device(es8311_dev);
    }

    bool es7210_ok = false;
    i2c_device_config_t es7210_cfg = {};
    es7210_cfg.dev_addr_length = I2C_ADDR_BIT_LEN_7;
    es7210_cfg.device_address = pins::kEs7210Addr;
    es7210_cfg.scl_speed_hz = 100000;
    i2c_master_dev_handle_t es7210_dev = nullptr;
    if (i2c_master_bus_add_device(bus, &es7210_cfg, &es7210_dev) == ESP_OK) {
        es7210_ok = update_bits(es7210_dev, 0x00, 0x01, 0x00)
            && write_reg(es7210_dev, 0x4B, 0xFF)
            && write_reg(es7210_dev, 0x4C, 0xFF)
            && update_bits(es7210_dev, 0x40, 0x00, 0x80)
            && update_bits(es7210_dev, 0x01, 0x00, 0x7F)
            && update_bits(es7210_dev, 0x06, 0x00, 0x07);
        i2c_master_bus_rm_device(es7210_dev);
    }

    ESP_LOGI(TAG, "Audio codec shutdown: es8311_ok=%d es7210_ok=%d", es8311_ok ? 1 : 0, es7210_ok ? 1 : 0);
}

[[noreturn]] void enter_deep_sleep(uint64_t sleep_seconds) {
    set_red_led(false);
    set_green_led(false);

    // Hold NS4150B amplifier shutdown pin low across deep sleep.
    rtc_gpio_init(pins::kAmpEnable);
    rtc_gpio_set_direction(pins::kAmpEnable, RTC_GPIO_MODE_OUTPUT_ONLY);
    rtc_gpio_pulldown_dis(pins::kAmpEnable);
    rtc_gpio_pullup_dis(pins::kAmpEnable);
    rtc_gpio_set_level(pins::kAmpEnable, 0);
    rtc_gpio_hold_en(pins::kAmpEnable);

    const uint64_t wakeup_mask = (1ULL << pins::kBtnBoot) | (1ULL << pins::kBtnKey);
    rtc_gpio_pulldown_dis(pins::kBtnBoot);
    rtc_gpio_pullup_en(pins::kBtnBoot);
    rtc_gpio_pulldown_dis(pins::kBtnKey);
    rtc_gpio_pullup_en(pins::kBtnKey);

    esp_sleep_enable_ext1_wakeup_io(wakeup_mask, ESP_EXT1_WAKEUP_ANY_LOW);
    esp_sleep_enable_timer_wakeup(sleep_seconds * 1000000ULL);
    ESP_LOGI(TAG, "Entering deep sleep for %llu seconds", static_cast<unsigned long long>(sleep_seconds));
    vTaskDelay(pdMS_TO_TICKS(20));
    esp_deep_sleep_start();
}

} // namespace bsp_rev2
