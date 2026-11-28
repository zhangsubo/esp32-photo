#pragma once

#include <cstdint>
#include "driver/i2c_master.h"

namespace bsp_rev2 {

struct BatteryStatus {
    bool valid = false;
    bool charging = false;
    bool vbus_present = false;
    uint16_t voltage_mv = 0;
    uint8_t percent = 0;
};

class Axp2101 {
public:
    bool init(i2c_master_bus_handle_t bus);
    BatteryStatus read_battery();
    void enable_peripheral_rails(bool enabled);
    void prepare_for_deep_sleep();

private:
    i2c_master_dev_handle_t dev_ = nullptr;
    bool read_reg(uint8_t reg, uint8_t* buf, size_t len);
    bool write_reg(uint8_t reg, uint8_t val);
};

} // namespace bsp_rev2
