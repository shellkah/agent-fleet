//! Phase 4 owns this module. Phase 3 ships only the one seam it needs.

/// Which terminal window is focused right now, for auto-acknowledgment.
///
/// Returns the PID that owns the currently active X11 window — the *terminal
/// emulator*, not the Claude session. `App::is_tab_focused` resolves that to a
/// session by checking the session's `/proc` ancestor chain.
///
/// # Phase 4 wire-up
///
/// Replace this body with the `_NET_ACTIVE_WINDOW` -> `_NET_WM_PID` lookup and
/// add the `Focuser` chain alongside it. Nothing else in Phase 3 changes: the
/// ancestor comparison in `App::is_tab_focused` is already written against the
/// real contract. Phase 4 should additionally narrow this with the
/// current-session check (spec 5) so that focusing a Konsole *window* only acks
/// the tab actually on screen, not every session in that window.
///
/// Until then every session reports `tab_focused: false`, which is the safe
/// direction: alerts are never silenced by accident.
pub fn focused_pid() -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn focused_pid_is_none_until_phase_4_lands() {
        assert_eq!(super::focused_pid(), None);
    }
}
