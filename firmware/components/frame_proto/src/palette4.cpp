#include "frame_proto/palette4.h"

namespace frame_proto::palette4 {
namespace {

uint16_t read_le16(const uint8_t* p) {
    return uint16_t(p[0]) | (uint16_t(p[1]) << 8);
}

uint32_t read_le32(const uint8_t* p) {
    return uint32_t(p[0]) | (uint32_t(p[1]) << 8) |
           (uint32_t(p[2]) << 16) | (uint32_t(p[3]) << 24);
}

} // namespace

bool validate_bmp_header(const uint8_t* p, size_t len) {
    if (!p || len < kHeaderSize || p[0] != 'B' || p[1] != 'M') {
        return false;
    }
    return read_le32(p + 2) == kCanonicalBmpSize
        && read_le32(p + 10) == kHeaderSize
        && read_le32(p + 14) == 40
        && read_le32(p + 18) == kWidth
        && read_le32(p + 22) == kHeight
        && read_le16(p + 26) == 1
        && read_le16(p + 28) == 24
        && read_le32(p + 30) == 0;
}

bool validate_wire(const uint8_t* wire, size_t len) {
    if (!wire || len != kWireSize || !validate_bmp_header(wire, kHeaderSize)) {
        return false;
    }
    const uint8_t* px = wire + kHeaderSize;
    for (size_t i = 0; i < kDataSize; ++i) {
        if (!valid_color_code(px[i] >> 4) || !valid_color_code(px[i] & 0x0f)) {
            return false;
        }
    }
    return true;
}

bool decode_to_epd_buffer(
    const uint8_t* wire,
    size_t len,
    uint16_t rotation_deg,
    uint8_t* epd_buf_192k) {
    if (!epd_buf_192k || (rotation_deg != 0 && rotation_deg != 180)) {
        return false;
    }
    if (!validate_wire(wire, len)) {
        return false;
    }

    const uint8_t* src = wire + kHeaderSize;
    constexpr uint32_t kRowBytes = kWidth / 2; // 400 bytes

    if (rotation_deg == 0) {
        // BMP rows are bottom-up: bmp_row 0 corresponds to top-down y = 479.
        for (uint32_t bmp_row = 0; bmp_row < kHeight; ++bmp_row) {
            const uint32_t y_top = (kHeight - 1) - bmp_row;
            const uint8_t* srow = src + bmp_row * kRowBytes;
            uint8_t* drow = epd_buf_192k + y_top * kRowBytes;
            for (uint32_t i = 0; i < kRowBytes; ++i) {
                drow[i] = srow[i];
            }
        }
    } else {
        // 180-degree rotation: reverse both vertical rows and horizontal pixel nibbles.
        // dst_y = bmp_row, dst_byte[399 - i] swaps high/low nibbles of src_byte[i].
        for (uint32_t bmp_row = 0; bmp_row < kHeight; ++bmp_row) {
            const uint8_t* srow = src + bmp_row * kRowBytes;
            uint8_t* drow = epd_buf_192k + bmp_row * kRowBytes;
            for (uint32_t i = 0; i < kRowBytes; ++i) {
                const uint8_t b = srow[i];
                drow[(kRowBytes - 1) - i] = static_cast<uint8_t>(((b & 0x0f) << 4) | (b >> 4));
            }
        }
    }
    return true;
}

} // namespace frame_proto::palette4
