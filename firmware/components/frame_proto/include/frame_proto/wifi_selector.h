#pragma once

#include <cstddef>
#include <cstdint>

namespace frame_proto::wifi {

enum class Event { got_ip, disconnected, timeout };
constexpr uint32_t kDefaultAttemptMs = 15000;

/// Try saved Wi-Fi slots in priority order; returns index of connected slot or `count` on failure.
template <class Station>
size_t connect_best_slot(size_t count, Station& sta, uint32_t attempt_ms = kDefaultAttemptMs) {
    for (size_t slot = 0; slot < count; ++slot) {
        const int64_t deadline = sta.now_ms() + attempt_ms;
        bool connected = false;
        if (sta.begin(slot)) {
            while (!connected) {
                const int64_t remaining = deadline - sta.now_ms();
                if (remaining <= 0) break;
                const Event ev = sta.wait(static_cast<uint32_t>(remaining));
                if (ev == Event::disconnected || ev == Event::timeout) break;
                if (ev == Event::got_ip && sta.now_ms() <= deadline) {
                    sta.online(slot);
                    connected = true;
                }
            }
        }
        if (connected) {
            return slot;
        }
        sta.stop();
    }
    return count;
}

/// Compute exponential backoff sleep seconds when Wi-Fi fails in battery mode:
/// 5m -> 15m -> 30m -> 60m (capped).
inline uint32_t backoff_sleep_seconds(uint32_t consecutive_failures) {
    if (consecutive_failures <= 1) return 300;
    if (consecutive_failures == 2) return 900;
    if (consecutive_failures == 3) return 1800;
    return 3600;
}

} // namespace frame_proto::wifi
