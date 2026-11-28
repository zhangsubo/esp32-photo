#pragma once

#include <atomic>

namespace frame_proto {

/// 90-second BUSY watchdog recovery state machine for the e-paper panel.
/// Mirrors remote-album's proven sequence:
///   BUSY timeout -> soft reset & retry once -> still fails: persist NVS marker & reboot once ->
///   fails after reboot: enter `stopped` state to avoid infinite battery-draining boot loops.
template <typename Hardware>
class PanelRecovery {
public:
    explicit PanelRecovery(Hardware& hardware) : hardware_(hardware) {}

    bool prepare() {
        if (stopped()) return false;
        if (hardware_.initialize(false)) return true;
        return handle_timeout();
    }

    bool refresh() {
        if (stopped()) return false;
        if (!hardware_.refresh()) return handle_timeout();
        tried_reset_ = false;
        hardware_.clear_restart_marker();
        return true;
    }

    bool stopped() const { return state_.load() != State::ready; }
    bool needs_restart() const { return state_.load() == State::restart; }

private:
    enum class State { ready, restart, stopped };
    Hardware& hardware_;
    std::atomic<State> state_{State::ready};
    bool tried_reset_ = false;

    bool handle_timeout() {
        if (!hardware_.restart_available()) {
            state_.store(State::stopped);
        } else if (tried_reset_ || !hardware_.initialize(true)) {
            state_.store(hardware_.mark_restart() ? State::restart : State::stopped);
        } else {
            tried_reset_ = true;
        }
        return false;
    }
};

} // namespace frame_proto
