#pragma once

#include <cstdint>
#include "driver/i2c_master.h"

namespace bsp_rev2 {

enum class WakeCause {
    ColdBoot,
    Timer,
    KeyButton,
    BootButton,
};

void init_leds();
void set_red_led(bool on);
void set_green_led(bool on);

void init_buttons();
WakeCause detect_wake_cause();
bool is_key_long_pressed(uint32_t hold_ms);

i2c_master_bus_handle_t init_i2c_bus();

void disable_audio_amp();
void shutdown_audio_codecs(i2c_master_bus_handle_t bus);

/// Configure RTC IO wakeup (BOOT/KEY active low) + timer and enter esp_deep_sleep_start().
[[noreturn]] void enter_deep_sleep(uint64_t sleep_seconds);

} // namespace bsp_rev2
