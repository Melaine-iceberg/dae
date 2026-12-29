//! Qt Bridge singleton exposing `dae_core::commands` to QML.

use qtbridge::{QmlElement, qobject};
use serde::Serialize;

use dae_core::commands::{self, CommandDescriptor};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandJson {
    id: &'static str,
    palette_id: &'static str,
    shortcut_id: &'static str,
    fallback_shortcut: &'static str,
    label: &'static str,
    i18n_context: &'static str,
    group: &'static str,
    glyph: &'static str,
    scope: &'static str,
    local_only: bool,
}

impl From<&CommandDescriptor> for CommandJson {
    fn from(desc: &CommandDescriptor) -> Self {
        Self {
            id: desc.id,
            palette_id: desc.palette_id,
            shortcut_id: desc.shortcut_id.unwrap_or(""),
            fallback_shortcut: desc.fallback_shortcut,
            label: desc.label,
            i18n_context: desc.i18n_context,
            group: desc.group,
            glyph: desc.glyph,
            scope: desc.scope.as_str(),
            local_only: desc.local_only,
        }
    }
}

fn serialize_all() -> String {
    let list: Vec<CommandJson> = commands::all_commands().iter().map(CommandJson::from).collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_owned())
}

fn serialize_palette(folder_active: bool, remote_location: bool) -> String {
    let list: Vec<CommandJson> = commands::palette_commands(folder_active, remote_location)
        .into_iter()
        .map(CommandJson::from)
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_owned())
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod command_registry_impl {
    use super::*;

    #[derive(Default)]
    pub struct CommandRegistry {}

    impl CommandRegistry {
        #[qslot]
        fn all_commands_json(&self) -> String {
            serialize_all()
        }

        #[qslot]
        fn palette_commands_json(&self, folder_active: bool, remote_location: bool) -> String {
            serialize_palette(folder_active, remote_location)
        }

        #[qslot]
        fn resolve_id(&self, id_or_alias: String) -> String {
            commands::resolve_canonical_id(&id_or_alias)
                .unwrap_or("")
                .to_owned()
        }

        #[qslot]
        fn shortcut_id_for(&self, id_or_alias: String) -> String {
            commands::find_command(&id_or_alias)
                .and_then(|entry| entry.shortcut_id)
                .unwrap_or("")
                .to_owned()
        }
    }
}

pub use command_registry_impl::CommandRegistry;

impl QmlElement for CommandRegistry {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "CommandRegistry";
    const MAJOR_VERSION: u8 = 1;
    const MINOR_VERSION: u8 = 0;
    const IS_SINGLETON: bool = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_commands_and_resolves_aliases() {
        let all: serde_json::Value =
            serde_json::from_str(&serialize_all()).expect("valid all commands json");
        assert!(all.as_array().is_some_and(|arr| arr.len() > 70));

        let palette: serde_json::Value =
            serde_json::from_str(&serialize_palette(true, false)).expect("valid palette json");
        let has_new_folder = palette
            .as_array()
            .is_some_and(|arr| arr.iter().any(|item| item["paletteId"] == "new-folder"));
        assert!(has_new_folder);

        let remote_palette: serde_json::Value =
            serde_json::from_str(&serialize_palette(true, true)).expect("valid remote palette json");
        let has_trash = remote_palette
            .as_array()
            .is_some_and(|arr| arr.iter().any(|item| item["paletteId"] == "trash-selection"));
        assert!(!has_trash);

        assert_eq!(commands::resolve_canonical_id("new-tab"), Some("app.newTab"));
    }
}
