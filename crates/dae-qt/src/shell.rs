//! Shell-wide helpers QML cannot answer from its own event stream.
//!
//! Tearing a tab out is decided by the platform's own drag loop: QML hands the
//! gesture over with `startTabDrag`, and the native half (`cpp/drag.cpp`) runs
//! it until the drop lands or the gesture is cancelled. That loop is what makes
//! the preview follow the grab point and what lets the pointer leave the window
//! on OLE, NSDraggingSession and X11/Wayland alike. This module is the typed
//! seam: the drag entry point, the logical cursor position the tear-off window
//! is placed at, and the token allocator.
//!
//! The registry itself (token → QML window) stays in QML (`Shell.js`): windows
//! are QML objects, and handing them through Rust would buy nothing.

#![allow(clippy::too_many_arguments)]

use std::sync::atomic::{AtomicU64, Ordering};

use qtbridge::{QmlElement, qobject};

#[cxx::bridge]
pub mod ffi {
    unsafe extern "C++" {
        include!("drag.h");
        #[namespace = "dae_qt"]
        #[rust_name = "start_tab_drag"]
        fn dae_qt_start_tab_drag_rs(
            source_token: &str,
            title: &str,
            tab_index: i32,
            grab_x: i32,
            grab_y: i32,
            width: i32,
            height: i32,
            background: &str,
            border: &str,
            text: &str,
        ) -> i32;

        #[namespace = "dae_qt"]
        #[rust_name = "start_window_tab_drag"]
        fn dae_qt_start_window_tab_drag_rs(
            source_token: &str,
            tab_index: i32,
            window_grab_x: i32,
            window_grab_y: i32,
        ) -> i32;

        #[namespace = "dae_qt"]
        #[rust_name = "cursor_logical_x"]
        fn dae_qt_cursor_logical_x() -> i32;

        #[namespace = "dae_qt"]
        #[rust_name = "cursor_logical_y"]
        fn dae_qt_cursor_logical_y() -> i32;

        #[namespace = "dae_qt"]
        #[rust_name = "last_tab_drag_cancelled"]
        fn dae_qt_last_tab_drag_cancelled() -> bool;

        include!("window.h");
        #[namespace = "dae_qt"]
        #[rust_name = "is_wayland"]
        fn dae_qt_is_wayland() -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "supports_toplevel_drag"]
        fn dae_qt_supports_toplevel_drag() -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "focus_window"]
        fn dae_qt_focus_window_rs(token: &str) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "set_external_parent"]
        fn dae_qt_set_external_parent_rs(token: &str, parent_handle: &str) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "clear_external_parent"]
        fn dae_qt_clear_external_parent_rs(token: &str);

        #[namespace = "dae_qt"]
        #[rust_name = "measure_advance"]
        fn dae_qt_measure_advance_rs(
            text: &str,
            pixel_size: i32,
            weight: i32,
            family: &str,
        ) -> f64;

        #[namespace = "dae_qt"]
        #[rust_name = "popup_uses_native_popup"]
        fn dae_qt_popup_uses_native_popup() -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "supports_positioned_overlays"]
        fn dae_qt_supports_positioned_overlays() -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "attach_popup"]
        fn dae_qt_attach_popup_rs(token: &str, owner_token: &str) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "set_popup_anchor"]
        fn dae_qt_set_popup_anchor_rs(
            token: &str,
            window_role: i32,
            anchor_edges: i32,
            gravity_edges: i32,
            constraints: i32,
            anchor_x: f64,
            anchor_y: f64,
            anchor_width: f64,
            anchor_height: f64,
            offset_x: f64,
            offset_y: f64,
            full_width: f64,
            full_height: f64,
            shadow_margin: i32,
        ) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "attach_overlay"]
        fn dae_qt_attach_overlay_rs(
            token: &str,
            owner_token: &str,
            dismiss_on_host_input: bool,
        ) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "apply_popup_backdrop"]
        fn dae_qt_apply_popup_backdrop_rs(
            token: &str,
            blur_requested: bool,
            dark: bool,
        ) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "apply_backdrop_tone"]
        fn dae_qt_apply_backdrop_tone_rs(
            token: &str,
            blur_requested: bool,
            dark: bool,
            tone: i32,
        ) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "popup_chrome_mode"]
        fn dae_qt_popup_chrome_mode_rs(token: &str) -> i32;

        #[namespace = "dae_qt"]
        #[rust_name = "popup_anchor_bounds"]
        fn dae_qt_popup_anchor_bounds_rs(
            owner_token: &str,
            local_x: f64,
            local_y: f64,
        ) -> String;
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod shell_impl {
    use super::*;

    #[derive(Default)]
    pub struct Shell {
        next_token: AtomicU64,
    }

    impl Shell {

        #[qslot]

        fn new_token(&self) -> String {
            let serial = self.next_token.fetch_add(1, Ordering::Relaxed) + 1;
            format!("dae-window-{serial}")
        }

        #[qslot]

        fn cursor_logical_x(&self) -> i32 {
            ffi::cursor_logical_x()
        }

        #[qslot]

        fn cursor_logical_y(&self) -> i32 {
            ffi::cursor_logical_y()
        }

        #[qslot]

        fn last_tab_drag_cancelled(&self) -> bool {
            ffi::last_tab_drag_cancelled()
        }

        #[qslot]

        fn is_wayland(&self) -> bool {
            ffi::is_wayland()
        }

        #[qslot]

        fn supports_toplevel_drag(&self) -> bool {
            ffi::supports_toplevel_drag()
        }

        #[qslot]

        fn start_window_tab_drag(
            &self,
            source_token: String,
            tab_index: i32,
            window_grab_x: i32,
            window_grab_y: i32,
        ) -> i32 {
            ffi::start_window_tab_drag(&source_token, tab_index, window_grab_x, window_grab_y)
        }

        #[qslot]

        fn focus_window(&self, token: String) -> bool {
            ffi::focus_window(&token)
        }

        #[qslot]

        fn set_external_parent(&self, token: String, parent_handle: String) -> bool {
            ffi::set_external_parent(&token, &parent_handle)
        }

        #[qslot]

        fn clear_external_parent(&self, token: String) {
            ffi::clear_external_parent(&token);
        }

        #[qslot]
        fn popup_uses_native_popup(&self) -> bool {
            ffi::popup_uses_native_popup()
        }

        #[qslot]
        fn supports_positioned_overlays(&self) -> bool {
            ffi::supports_positioned_overlays()
        }

        #[qslot]
        fn attach_popup(&self, token: String, owner_token: String) -> bool {
            ffi::attach_popup(&token, &owner_token)
        }

        #[qslot]
        fn set_popup_anchor(
            &self,
            token: String,
            window_role: i32,
            anchor_edges: i32,
            gravity_edges: i32,
            constraints: i32,
            anchor_x: f64,
            anchor_y: f64,
            anchor_width: f64,
            anchor_height: f64,
            offset_x: f64,
            offset_y: f64,
            full_width: f64,
            full_height: f64,
            shadow_margin: i32,
        ) -> bool {
            ffi::set_popup_anchor(
                &token,
                window_role,
                anchor_edges,
                gravity_edges,
                constraints,
                anchor_x,
                anchor_y,
                anchor_width,
                anchor_height,
                offset_x,
                offset_y,
                full_width,
                full_height,
                shadow_margin,
            )
        }

        #[qslot]
        fn attach_overlay(
            &self,
            token: String,
            owner_token: String,
            dismiss_on_host_input: bool,
        ) -> bool {
            ffi::attach_overlay(&token, &owner_token, dismiss_on_host_input)
        }

        #[qslot]
        fn apply_popup_backdrop(&self, token: String, blur: bool, dark: bool) -> bool {
            ffi::apply_popup_backdrop(&token, blur, dark)
        }

        #[qslot]
        fn apply_backdrop_tone(
            &self,
            token: String,
            blur: bool,
            dark: bool,
            tone: i32,
        ) -> bool {
            ffi::apply_backdrop_tone(&token, blur, dark, tone)
        }

        #[qslot]
        fn popup_chrome_mode(&self, token: String) -> i32 {
            ffi::popup_chrome_mode(&token)
        }

        #[qslot]
        fn popup_anchor_bounds(
            &self,
            owner_token: String,
            local_x: f64,
            local_y: f64,
        ) -> String {
            ffi::popup_anchor_bounds(&owner_token, local_x, local_y)
        }

        #[qslot]

        fn measure_advance(
            &self,
            text: String,
            pixel_size: i32,
            weight: i32,
            family: String,
        ) -> f64 {
            ffi::measure_advance(&text, pixel_size, weight, &family)
        }

        #[qslot]

        fn start_tab_drag(
            &self,
            source_token: String,
            title: String,
            tab_index: i32,
            grab_x: i32,
            grab_y: i32,
            width: i32,
            height: i32,
            background: String,
            border: String,
            text: String,
        ) -> i32 {
            ffi::start_tab_drag(
                &source_token,
                &title,
                tab_index,
                grab_x,
                grab_y,
                width,
                height,
                &background,
                &border,
                &text,
            )
        }
    }
}

pub use shell_impl::Shell;

impl QmlElement for Shell {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "Shell";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}

#[cfg(test)]
mod tests {
    use super::ffi;

    #[test]
    fn measure_advance_handles_empty_and_invalid_sizes() {
        assert_eq!(ffi::measure_advance("", 13, 450, ""), 0.0);
        assert_eq!(ffi::measure_advance("readme.md", 0, 400, ""), 0.0);
        assert_eq!(ffi::measure_advance("readme.md", -4, 400, "Google Sans Flex"), 0.0);
    }
}
