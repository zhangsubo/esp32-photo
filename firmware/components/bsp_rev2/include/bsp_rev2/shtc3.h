#pragma once

#include "driver/i2c_master.h"

namespace bsp_rev2 {

struct Shtc3Reading {
    bool valid = false;
    float temp_c = 0.0f;
    float hum_pct = 0.0f;
};

class Shtc3 {
public:
    bool init(i2c_master_bus_handle_t bus);
    Shtc3Reading measure_and_sleep(float temp_offset_c);

private:
    i2c_master_dev_handle_t dev_ = nullptr;
    bool send_cmd(uint16_t cmd);
    static bool check_crc(const uint8_t* data, size_t len, uint8_t expected);
};

} // namespace bsp_rev2
