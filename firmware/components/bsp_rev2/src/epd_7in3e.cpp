#include "bsp_rev2/epd_7in3e.h"
#include "bsp_rev2/board_pins.h"

#include <cstring>
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_log.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

namespace bsp_rev2 {
namespace {
constexpr char TAG[] = "epd_7in3e";
constexpr int kBufferLen = (800 * 480) / 2; // 192,000 bytes
} // namespace

Epd7in3e::~Epd7in3e() = default;

bool Epd7in3e::init_bus() {
    if (bus_ready_) return true;

    spi_bus_config_t buscfg = {};
    buscfg.miso_io_num = -1;
    buscfg.mosi_io_num = pins::kEpdMosi;
    buscfg.sclk_io_num = pins::kEpdSclk;
    buscfg.quadwp_io_num = -1;
    buscfg.quadhd_io_num = -1;
    buscfg.max_transfer_sz = 800 * 480;

    spi_device_interface_config_t devcfg = {};
    devcfg.spics_io_num = -1;
    devcfg.clock_speed_hz = 40 * 1000 * 1000;
    devcfg.mode = 0;
    devcfg.queue_size = 7;
    devcfg.flags = SPI_DEVICE_HALFDUPLEX;

    if (spi_bus_initialize(SPI3_HOST, &buscfg, SPI_DMA_CH_AUTO) != ESP_OK) {
        ESP_LOGE(TAG, "spi_bus_initialize failed");
        return false;
    }
    spi_device_handle_t handle = nullptr;
    if (spi_bus_add_device(SPI3_HOST, &devcfg, &handle) != ESP_OK) {
        ESP_LOGE(TAG, "spi_bus_add_device failed");
        return false;
    }
    spi_handle_ = handle;

    gpio_config_t out_cfg = {};
    out_cfg.intr_type = GPIO_INTR_DISABLE;
    out_cfg.mode = GPIO_MODE_OUTPUT;
    out_cfg.pin_bit_mask =
        (1ULL << pins::kEpdRst) | (1ULL << pins::kEpdDc) | (1ULL << pins::kEpdCs);
    out_cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    out_cfg.pull_up_en = GPIO_PULLUP_DISABLE;
    gpio_config(&out_cfg);

    gpio_config_t busy_cfg = {};
    busy_cfg.intr_type = GPIO_INTR_DISABLE;
    busy_cfg.mode = GPIO_MODE_INPUT;
    busy_cfg.pin_bit_mask = (1ULL << pins::kEpdBusy);
    busy_cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    busy_cfg.pull_up_en = GPIO_PULLUP_DISABLE;
    gpio_config(&busy_cfg);

    set_cs(1);
    set_rst(1);
    bus_ready_ = true;
    return true;
}

void Epd7in3e::set_rst(int level) { gpio_set_level(static_cast<gpio_num_t>(pins::kEpdRst), level ? 1 : 0); }
void Epd7in3e::set_cs(int level) { gpio_set_level(static_cast<gpio_num_t>(pins::kEpdCs), level ? 1 : 0); }
void Epd7in3e::set_dc(int level) { gpio_set_level(static_cast<gpio_num_t>(pins::kEpdDc), level ? 1 : 0); }
int Epd7in3e::get_busy() { return gpio_get_level(static_cast<gpio_num_t>(pins::kEpdBusy)); }

void Epd7in3e::reset_pulse() {
    set_rst(1);
    vTaskDelay(pdMS_TO_TICKS(50));
    set_rst(0);
    vTaskDelay(pdMS_TO_TICKS(20));
    set_rst(1);
    vTaskDelay(pdMS_TO_TICKS(50));
}

bool Epd7in3e::wait_busy_until(int64_t deadline_us, const char* stage) {
    while (esp_timer_get_time() < deadline_us) {
        if (get_busy() != 0) {
            return true;
        }
        vTaskDelay(pdMS_TO_TICKS(10));
    }
    ESP_LOGE(TAG, "EPD BUSY timeout at stage: %s", stage);
    panel_ready_ = false;
    return false;
}

void Epd7in3e::send_cmd(uint8_t cmd) {
    spi_transaction_t t = {};
    t.length = 8;
    t.tx_buffer = &cmd;
    set_dc(0);
    set_cs(0);
    spi_device_polling_transmit(static_cast<spi_device_handle_t>(spi_handle_), &t);
    set_cs(1);
}

void Epd7in3e::send_data(uint8_t data) {
    spi_transaction_t t = {};
    t.length = 8;
    t.tx_buffer = &data;
    set_dc(1);
    set_cs(0);
    spi_device_polling_transmit(static_cast<spi_device_handle_t>(spi_handle_), &t);
    set_cs(1);
}

void Epd7in3e::send_buffer(const uint8_t* data, int len) {
    set_dc(1);
    set_cs(0);
    int offset = 0;
    while (offset < len) {
        const int chunk = (len - offset > 5000) ? 5000 : (len - offset);
        spi_transaction_t t = {};
        t.length = chunk * 8;
        t.tx_buffer = data + offset;
        spi_device_polling_transmit(static_cast<spi_device_handle_t>(spi_handle_), &t);
        offset += chunk;
    }
    set_cs(1);
}

bool Epd7in3e::init_panel(uint32_t timeout_ms, bool force_reset) {
    if (!init_bus()) return false;
    if (panel_ready_ && !force_reset) return true;

    const int64_t deadline_us = esp_timer_get_time() + int64_t(timeout_ms) * 1000;
    reset_pulse();
    if (!wait_busy_until(deadline_us, "post_reset")) return false;
    vTaskDelay(pdMS_TO_TICKS(50));

    send_cmd(0xAA);
    send_data(0x49); send_data(0x55); send_data(0x20);
    send_data(0x08); send_data(0x09); send_data(0x18);

    send_cmd(0x01); send_data(0x3F);
    send_cmd(0x00); send_data(0x5F); send_data(0x69);
    send_cmd(0x03); send_data(0x00); send_data(0x54); send_data(0x00); send_data(0x44);
    send_cmd(0x05); send_data(0x40); send_data(0x1F); send_data(0x1F); send_data(0x2C);
    send_cmd(0x06); send_data(0x6F); send_data(0x1F); send_data(0x17); send_data(0x49);
    send_cmd(0x08); send_data(0x6F); send_data(0x1F); send_data(0x1F); send_data(0x22);
    send_cmd(0x30); send_data(0x03);
    send_cmd(0x50); send_data(0x3F);
    send_cmd(0x60); send_data(0x02); send_data(0x00);
    send_cmd(0x61); send_data(0x03); send_data(0x20); send_data(0x01); send_data(0xE0);
    send_cmd(0x84); send_data(0x01);
    send_cmd(0xE3); send_data(0x2F);

    send_cmd(0x04);
    vTaskDelay(pdMS_TO_TICKS(30));
    if (!wait_busy_until(deadline_us, "init_power_on")) return false;
    panel_ready_ = true;
    return true;
}

bool Epd7in3e::display_buffer(const uint8_t* buf_192k, uint32_t timeout_ms) {
    if (!buf_192k || !panel_ready_) return false;
    const int64_t deadline_us = esp_timer_get_time() + int64_t(timeout_ms) * 1000;

    send_cmd(0x10);
    send_buffer(buf_192k, kBufferLen);

    send_cmd(0x04);
    vTaskDelay(pdMS_TO_TICKS(30));
    if (!wait_busy_until(deadline_us, "display_power_on")) return false;

    send_cmd(0x06);
    send_data(0x6F); send_data(0x1F); send_data(0x17); send_data(0x49);

    const int64_t refresh_t0 = esp_timer_get_time();
    send_cmd(0x12);
    send_data(0x00);
    vTaskDelay(pdMS_TO_TICKS(30));
    if (!wait_busy_until(deadline_us, "display_refresh")) return false;
    ESP_LOGI(TAG, "EPD display_refresh completed in %lld ms",
        static_cast<long long>((esp_timer_get_time() - refresh_t0) / 1000));

    send_cmd(0x02);
    send_data(0x00);
    vTaskDelay(pdMS_TO_TICKS(30));
    if (!wait_busy_until(deadline_us, "display_power_off")) return false;
    return true;
}

void Epd7in3e::enter_deep_sleep() {
    if (bus_ready_) {
        if (panel_ready_) {
            send_cmd(0x07);
            send_data(0xA5);
            panel_ready_ = false;
        }
        if (spi_handle_) {
            spi_bus_remove_device(static_cast<spi_device_handle_t>(spi_handle_));
            spi_handle_ = nullptr;
        }
        spi_bus_free(SPI3_HOST);
        bus_ready_ = false;
    }

    // Park all 5 SPI/control pins low before ALDO4 is cleared to prevent back-feeding current
    // (0xA5 ends with MOSI=1 if left driven/held by SPI).
    gpio_config_t park_cfg = {};
    park_cfg.intr_type = GPIO_INTR_DISABLE;
    park_cfg.mode = GPIO_MODE_OUTPUT;
    park_cfg.pin_bit_mask = (1ULL << pins::kEpdCs)
        | (1ULL << pins::kEpdDc)
        | (1ULL << pins::kEpdRst)
        | (1ULL << pins::kEpdSclk)
        | (1ULL << pins::kEpdMosi);
    park_cfg.pull_up_en = GPIO_PULLUP_DISABLE;
    park_cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    gpio_config(&park_cfg);

    set_cs(0);
    set_dc(0);
    set_rst(0);
    gpio_set_level(static_cast<gpio_num_t>(pins::kEpdSclk), 0);
    gpio_set_level(static_cast<gpio_num_t>(pins::kEpdMosi), 0);

    gpio_config_t busy_cfg = {};
    busy_cfg.intr_type = GPIO_INTR_DISABLE;
    busy_cfg.mode = GPIO_MODE_INPUT;
    busy_cfg.pin_bit_mask = (1ULL << pins::kEpdBusy);
    busy_cfg.pull_up_en = GPIO_PULLUP_DISABLE;
    busy_cfg.pull_down_en = GPIO_PULLDOWN_DISABLE;
    gpio_config(&busy_cfg);
}

} // namespace bsp_rev2
