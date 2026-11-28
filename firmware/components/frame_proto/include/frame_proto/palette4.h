#pragma once

#include <cstddef>
#include <cstdint>

namespace frame_proto::palette4 {

constexpr uint32_t kWidth = 800;
constexpr uint32_t kHeight = 480;
constexpr size_t kHeaderSize = 54;
constexpr size_t kDataSize = (kWidth * kHeight) / 2;       // 192,000
constexpr size_t kWireSize = kHeaderSize + kDataSize;      // 192,054
constexpr size_t kCanonicalBmpSize = kHeaderSize + kWidth * kHeight * 3; // 1,152,054

inline bool valid_color_code(uint8_t code) {
    return code <= 6 && code != 4;
}

bool validate_bmp_header(const uint8_t* header, size_t len);

bool validate_wire(const uint8_t* wire, size_t len);

/// Decode 192,054-byte palette4-v1 wire payload directly into 192,000-byte EPD buffer.
/// `rotation_deg` supports 0 (native top-down) and 180 (Waveshare Rev2 default mount).
bool decode_to_epd_buffer(
    const uint8_t* wire,
    size_t len,
    uint16_t rotation_deg,
    uint8_t* epd_buf_192k);

} // namespace frame_proto::palette4
