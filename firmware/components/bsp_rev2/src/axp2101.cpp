#include "bsp_rev2/axp2101.h"
#include "bsp_rev2/board_pins.h"

#include "driver/gpio.h"
#include "esp_log.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

namespace bsp_rev2 {
namespace {
constexpr char TAG[] = "axp2101";

constexpr uint8_t kRegStatus1     = 0x00;
constexpr uint8_t kRegStatus2     = 0x01;
constexpr uint8_t kRegChipId      = 0x03;
constexpr uint8_t kRegSleepWake   = 0x17;
constexpr uint8_t kRegAdcEn       = 0x30;
constexpr uint8_t kRegVbatHi      = 0x34;
constexpr uint8_t kRegChgledCtrl  = 0x69;
constexpr uint8_t kRegDcOnOff     = 0x80;
constexpr uint8_t kRegDcForcePwm  = 0x81;
constexpr uint8_t kRegLdoOnOff0   = 0x90;
constexpr uint8_t kRegLdoOnOff1   = 0x91;
constexpr uint8_t kRegAldo4Vol    = 0x95;
constexpr uint8_t kRegBattPct     = 0xA4;

constexpr uint8_t kVol3v3         = 0x1C; // (3300mV - 500mV) / 100mV
constexpr uint8_t kBitAldo3       = 0x04; // Shared I2C/audio rail - never disable (prevents bus clamp)
constexpr uint8_t kBitAldo4       = 0x08; // EPD_VCC - toggleable for deep sleep
constexpr uint8_t kMaskNcDcdcAndCcm = 0x5E; // DCDC2..5 (bits 1..4) + CCM (bit 6); preserves DCDC1 (bit 0)
constexpr uint8_t kMaskDcForcePwm = 0x3C;   // DCDC1..4 forced PWM bits -> 0 enables auto-PFM
constexpr uint8_t kMaskNcLdo0     = 0xF0;   // BLDO1, BLDO2, CPUSLDO, DLDO1 (NC); preserves ALDO1..3
constexpr uint8_t kBitDldo2       = 0x01;   // reg 0x91 bit 0 (DLDO2, NC)
constexpr uint8_t kBitChgledEn    = 0x01;   // reg 0x69 bit 0 (CHGLED enable)
} // namespace

bool Axp2101::read_reg(uint8_t reg, uint8_t* buf, size_t len) {
    if (!dev_) return false;
    return i2c_master_transmit_receive(dev_, &reg, 1, buf, len, 1000) == ESP_OK;
}

bool Axp2101::write_reg(uint8_t reg, uint8_t val) {
    if (!dev_) return false;
    uint8_t pkt[2] = {reg, val};
    return i2c_master_transmit(dev_, pkt, sizeof(pkt), 1000) == ESP_OK;
}

bool Axp2101::init(i2c_master_bus_handle_t bus) {
    if (!bus) return false;
    if (!dev_) {
        i2c_device_config_t cfg = {};
        cfg.dev_addr_length = I2C_ADDR_BIT_LEN_7;
        cfg.device_address = pins::kAxp2101Addr;
        cfg.scl_speed_hz = 100000;
        if (i2c_master_bus_add_device(bus, &cfg, &dev_) != ESP_OK) {
            ESP_LOGE(TAG, "failed to add AXP2101 I2C device");
            return false;
        }
    }

    uint8_t chip_id = 0, reg80 = 0, reg81 = 0, reg90 = 0, reg91 = 0, reg69 = 0;
    if (!read_reg(kRegChipId, &chip_id, 1)) {
        ESP_LOGE(TAG, "AXP2101 not responding");
        return false;
    }
    read_reg(kRegDcOnOff, &reg80, 1);
    read_reg(kRegDcForcePwm, &reg81, 1);
    read_reg(kRegLdoOnOff0, &reg90, 1);
    read_reg(kRegLdoOnOff1, &reg91, 1);
    read_reg(kRegChgledCtrl, &reg69, 1);
    ESP_LOGI(TAG, "AXP2101 chip_id=0x%02x reg80=0x%02x reg81=0x%02x reg90=0x%02x reg91=0x%02x reg69=0x%02x",
        chip_id, reg80, reg81, reg90, reg91, reg69);

    // Disable NC DCDC2..5 + CCM while keeping DCDC1 (bit 0) active, allow auto-PFM, disable DLDO2 (NC).
    write_reg(kRegDcOnOff, static_cast<uint8_t>(reg80 & ~kMaskNcDcdcAndCcm));
    write_reg(kRegDcForcePwm, static_cast<uint8_t>(reg81 & ~kMaskDcForcePwm));
    write_reg(kRegLdoOnOff1, static_cast<uint8_t>(reg91 & ~kBitDldo2));

    // Enable VBAT & VBUS ADC channels and ensure fuel gauge isn't gated by sleep bit.
    write_reg(kRegAdcEn, 0x1D);
    uint8_t reg17 = 0;
    if (read_reg(kRegSleepWake, &reg17, 1)) {
        write_reg(kRegSleepWake, static_cast<uint8_t>(reg17 & 0xFB));
    }

    enable_peripheral_rails(true);
    // Allow ALDO rails and ADC conversion to stabilize after cold boot or deep sleep wake.
    vTaskDelay(pdMS_TO_TICKS(60));
    return true;
}

void Axp2101::enable_peripheral_rails(bool enabled) {
    // PhotoPainter Rev2.0 power tree:
    // - ALDO1/ALDO2: preserve existing state; never clear blindly.
    // - ALDO3 (bit 2 of reg 0x90) supplies ES8311/ES7210 sharing I2C (GPIO47/48).
    //   Disabling ALDO3 clamps SDA/SCL low via unpowered codec ESD diodes.
    // - ALDO4 (bit 3 of reg 0x90, voltage reg 0x95) supplies EPD_VCC (3.3V).
    // - BLDO1/BLDO2/CPUSLDO/DLDO1 (bits 4..7) are NC on Rev2.0 and safely cleared.
    // - DCDC1 remains active for ESP32-S3 3.3V logic.
    uint8_t reg90 = 0;
    if (!read_reg(kRegLdoOnOff0, &reg90, 1)) return;
    reg90 &= static_cast<uint8_t>(~kMaskNcLdo0);
    if (enabled) {
        write_reg(kRegAldo4Vol, kVol3v3);
        reg90 |= static_cast<uint8_t>(kBitAldo3 | kBitAldo4);
    } else {
        reg90 &= static_cast<uint8_t>(~kBitAldo4);
    }
    write_reg(kRegLdoOnOff0, reg90);
}

BatteryStatus Axp2101::read_battery() {
    BatteryStatus st;
    uint8_t s1 = 0, s2 = 0, pct = 0;
    uint8_t vbat[2] = {};
    if (!read_reg(kRegStatus1, &s1, 1) || !read_reg(kRegStatus2, &s2, 1)) {
        return st;
    }
    if (!read_reg(kRegVbatHi, vbat, 2) || !read_reg(kRegBattPct, &pct, 1)) {
        return st;
    }
    st.valid = true;
    st.vbus_present = (s1 & 0x20) != 0;
    // Direction bits [6:5] == 0b01 means battery is charging.
    st.charging = ((s2 & 0x60) == 0x20);
    st.voltage_mv = static_cast<uint16_t>(((vbat[0] & 0x1F) << 8) | vbat[1]);
    st.percent = (pct > 100) ? 100 : pct;
    return st;
}

void Axp2101::prepare_for_deep_sleep() {
    // Disable EPD rail & NC LDOs while preserving ALDO1..3, and disable ADC polling before ESP deep sleep.
    enable_peripheral_rails(false);

    uint8_t reg80 = 0, reg81 = 0, reg90 = 0, reg91 = 0, reg69 = 0;
    if (read_reg(kRegDcOnOff, &reg80, 1)) {
        write_reg(kRegDcOnOff, static_cast<uint8_t>(reg80 & ~kMaskNcDcdcAndCcm));
    }
    if (read_reg(kRegDcForcePwm, &reg81, 1)) {
        write_reg(kRegDcForcePwm, static_cast<uint8_t>(reg81 & ~kMaskDcForcePwm));
    }
    if (read_reg(kRegLdoOnOff1, &reg91, 1)) {
        write_reg(kRegLdoOnOff1, static_cast<uint8_t>(reg91 & ~kBitDldo2));
    }
    if (read_reg(kRegChgledCtrl, &reg69, 1)) {
        write_reg(kRegChgledCtrl, static_cast<uint8_t>(reg69 & ~kBitChgledEn));
    }
    write_reg(kRegAdcEn, 0x00);

    read_reg(kRegDcOnOff, &reg80, 1);
    read_reg(kRegDcForcePwm, &reg81, 1);
    read_reg(kRegLdoOnOff0, &reg90, 1);
    read_reg(kRegLdoOnOff1, &reg91, 1);
    read_reg(kRegChgledCtrl, &reg69, 1);
    ESP_LOGI(TAG, "AXP2101 sleep regs: reg80=0x%02x reg81=0x%02x reg90=0x%02x reg91=0x%02x reg69=0x%02x",
        reg80, reg81, reg90, reg91, reg69);
}

} // namespace bsp_rev2
