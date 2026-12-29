//! Qt Bridge singleton exposing discovered WLX/WDX extensions and custom columns to QML.

use qtbridge::{QmlElement, qobject};

fn serialize_extensions() -> String {
    serde_json::to_string(&dae_core::extensions::global().summaries())
        .unwrap_or_else(|_| "[]".to_owned())
}

fn serialize_columns() -> String {
    serde_json::to_string(&dae_core::extensions::global().columns())
        .unwrap_or_else(|_| "[]".to_owned())
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod extensions_impl {
    use super::*;

    pub struct Extensions {
        extensions_json: String,
        columns_json: String,
        revision: i32,
    }

    impl Default for Extensions {
        fn default() -> Self {
            Self {
                extensions_json: serialize_extensions(),
                columns_json: serialize_columns(),
                revision: 1,
            }
        }
    }

    impl Extensions {
        qproperty!("extensionsJson", Member = extensions_json, Notify = extensions_json_changed);
        qproperty!("columnsJson", Member = columns_json, Notify = columns_json_changed);
        qproperty!("revision", Member = revision, Notify = revision_changed);

        #[qsignal]
        fn extensions_json_changed(&mut self);
        #[qsignal]
        fn columns_json_changed(&mut self);
        #[qsignal]
        fn revision_changed(&mut self);

        #[qslot]
        fn reload(&mut self) {
            dae_core::extensions::global().reload();
            self.extensions_json = serialize_extensions();
            self.columns_json = serialize_columns();
            self.revision = self.revision.wrapping_add(1);
            self.extensions_json_changed();
            self.columns_json_changed();
            self.revision_changed();
        }

        #[qslot]
        fn extensions_dir(&self) -> String {
            dae_core::extensions::default_extensions_dir()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default()
        }

        #[qslot]
        fn has_custom_columns(&self) -> bool {
            dae_core::extensions::global().has_columns()
        }
    }
}

pub use extensions_impl::Extensions;

impl QmlElement for Extensions {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "Extensions";
    const MAJOR_VERSION: u8 = 1;
    const MINOR_VERSION: u8 = 0;
    const IS_SINGLETON: bool = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_extensions_and_columns_as_valid_json_arrays() {
        let exts: serde_json::Value =
            serde_json::from_str(&serialize_extensions()).expect("valid extensions json");
        let cols: serde_json::Value =
            serde_json::from_str(&serialize_columns()).expect("valid columns json");
        assert!(exts.is_array());
        assert!(cols.is_array());
    }
}
