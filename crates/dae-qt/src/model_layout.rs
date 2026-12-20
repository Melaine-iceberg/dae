//! The Qt layout-change calls the model bridge does not expose.
//!
//! Re-sorts reorder rows without replacing them, so the model emits
//! `layoutAboutToBeChanged` / `layoutChanged` and remaps Qt's persistent
//! indexes instead of resetting. The small C++ header wraps those calls; the
//! model supplies the old-row-to-new-row permutation.

#[cxx::bridge]
mod ffi {
    unsafe extern "C++" {
        include!("model_layout.h");

        #[namespace = "dae_qt"]
        #[rust_name = "model_layout_begin"]
        fn dae_qt_model_layout_begin_rs(model: usize);

        #[namespace = "dae_qt"]
        #[rust_name = "model_layout_end"]
        fn dae_qt_model_layout_end_rs(model: usize, old_to_new: &[u32]);

        #[namespace = "dae_qt"]
        #[rust_name = "probe_capture"]
        #[allow(dead_code)]
        fn dae_qt_model_layout_probe_capture_rs(model: usize, row: i32);

        #[namespace = "dae_qt"]
        #[rust_name = "probe_row"]
        #[allow(dead_code)]
        fn dae_qt_model_layout_probe_row_rs() -> i32;
    }
}

pub(crate) fn begin(model: usize) {
    if model != 0 {
        ffi::model_layout_begin(model);
    }
}

pub(crate) fn end(model: usize, old_to_new: &[u32]) {
    if model != 0 {
        ffi::model_layout_end(model, old_to_new);
    }
}

#[cfg(test)]
pub(crate) fn capture_persistent(model: usize, row: i32) {
    ffi::probe_capture(model, row);
}

#[cfg(test)]
pub(crate) fn persistent_row() -> i32 {
    ffi::probe_row()
}
