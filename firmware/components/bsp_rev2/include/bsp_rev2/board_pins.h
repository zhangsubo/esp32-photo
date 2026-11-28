#pragma once

#include "driver/gpio.h"

namespace bsp_rev2::pins {

// 7.3" 6-color EPD (SPI3)
constexpr int kEpdMosi = 11;
constexpr int kEpdSclk = 10;
constexpr int kEpdDc   = 8;
constexpr int kEpdCs   = 9;
constexpr int kEpdRst  = 12;
constexpr int kEpdBusy = 13;

// Shared I2C0 Bus (AXP2101 + SHTC3 + Audio Codecs)
constexpr int kI2cScl = 48;
constexpr int kI2cSda = 47;
constexpr uint8_t kAxp2101Addr = 0x34;
constexpr uint8_t kShtc3Addr   = 0x70;
constexpr uint8_t kEs8311Addr  = 0x18;
constexpr uint8_t kEs7210Addr  = 0x40;

// Audio amplifier enable (NS4150B, active high)
constexpr gpio_num_t kAmpEnable = GPIO_NUM_7;

// PMIC & Charger pins
constexpr gpio_num_t kAxpIrq    = GPIO_NUM_21;
constexpr gpio_num_t kAxpChgled = GPIO_NUM_3;

// Buttons (RTC-capable, active low)
constexpr gpio_num_t kBtnBoot = GPIO_NUM_0;
constexpr gpio_num_t kBtnKey  = GPIO_NUM_4;

// Status LEDs (active low: 0 = ON, 1 = OFF)
constexpr gpio_num_t kLedRed   = GPIO_NUM_45;
constexpr gpio_num_t kLedGreen = GPIO_NUM_42;

} // namespace bsp_rev2::pins
