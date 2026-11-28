#pragma once

#include <cstdint>

namespace bsp_rev2 {

class Epd7in3e {
public:
    Epd7in3e() = default;
    ~Epd7in3e();

    bool init_bus();
    bool init_panel(uint32_t timeout_ms, bool force_reset = false);
    bool display_buffer(const uint8_t* buf_192k, uint32_t timeout_ms);
    void enter_deep_sleep();

private:
    bool bus_ready_ = false;
    bool panel_ready_ = false;
    void* spi_handle_ = nullptr;

    void set_rst(int level);
    void set_cs(int level);
    void set_dc(int level);
    int get_busy();
    void reset_pulse();
    bool wait_busy_until(int64_t deadline_us, const char* stage);
    void send_cmd(uint8_t cmd);
    void send_data(uint8_t data);
    void send_buffer(const uint8_t* data, int len);
};

} // namespace bsp_rev2
