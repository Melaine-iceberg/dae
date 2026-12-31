//! The XDG desktop portal FileChooser backend.
//!
//! On Linux, applications open their file dialogs through
//! `org.freedesktop.portal.FileChooser`, which `xdg-desktop-portal` forwards to
//! a backend listed in `portals.conf`. This module makes dae that backend for
//! the interface: it writes the `dae.portal` descriptor and the user's
//! `portals.conf` preference when dae is set as the default file manager,
//! serves `org.freedesktop.impl.portal.FileChooser` on
//! `org.freedesktop.impl.portal.desktop.dae`, and hands each request to the
//! `FileChooser` QML singleton so every application's picker is the same
//! `qml/FilePicker.qml` dialog dae itself uses.
//!
//! The D-Bus method stays open while the picker is showing. The QML side takes
//! the request as JSON, shows the picker in the most recently active window,
//! and answers with native paths; `Request.Close` cancels the same way.
//!
//! Everything outside the Linux portal service still compiles on Windows and
//! macOS so the QML singleton exists everywhere; the native dialogs stay in
//! use there.

use qtbridge::{QmlElement, QmlObject, qobject};
use std::sync::{Arc, Mutex};

static QT_HANDLE: Mutex<Option<Arc<qtbridge::QThreadHandle<FileChooser>>>> = Mutex::new(None);

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod qml_impl {
    use super::*;

    #[derive(Default)]
    pub struct FileChooser {}

    impl FileChooser {
        /// Emitted when a portal request is waiting to be shown.
        #[qsignal]
        fn requested(&mut self);

        /// Emitted when the portal cancelled a request that is on screen.
        #[qsignal]
        fn dismiss_requested(&mut self, id: String);

        /// Called once by a window when QML is ready. Stores a thread handle
        /// so the D-Bus thread can wake the QML side; harmless when later
        /// windows call it again.
        #[qslot]
        fn ready(&mut self) {
            let handle = Arc::new(self.get_thread_handle());
            *QT_HANDLE
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(handle);
        }

        /// The next waiting portal request as JSON, or an empty string.
        #[qslot]
        fn take_request(&self) -> String {
            #[cfg(target_os = "linux")]
            {
                portal::take_request()
            }
            #[cfg(not(target_os = "linux"))]
            {
                String::new()
            }
        }

        /// Answers `id` with the JSON array of native paths the picker chose.
        #[qslot]
        fn respond(&self, id: String, paths_json: String) -> bool {
            #[cfg(target_os = "linux")]
            {
                portal::respond(&id, &paths_json)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (id, paths_json);
                false
            }
        }

        /// Dismisses `id` without a choice (the user closed the picker).
        #[qslot]
        fn cancel(&self, id: String) -> bool {
            #[cfg(target_os = "linux")]
            {
                portal::cancel(&id)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = id;
                false
            }
        }
    }

    impl FileChooser {
        pub(super) fn emit_request(&mut self) {
            self.requested();
        }

        pub(super) fn emit_dismiss(&mut self, id: String) {
            self.dismiss_requested(id);
        }
    }
}

pub use qml_impl::FileChooser;

impl QmlElement for FileChooser {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "FileChooser";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}

#[cfg(target_os = "linux")]
fn notify_requested() {
    let handle = QT_HANDLE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if let Some(handle) = handle {
        handle.invoke_mut(|chooser| chooser.emit_request());
    }
}

#[cfg(target_os = "linux")]
fn notify_dismissed(id: String) {
    let handle = QT_HANDLE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if let Some(handle) = handle {
        handle.invoke_mut(move |chooser| chooser.emit_dismiss(id));
    }
}

#[cfg(target_os = "linux")]
pub(crate) use portal::{acquire, acquire_if_configured, install, uninstall};

#[cfg(target_os = "linux")]
mod portal {
    use super::{notify_dismissed, notify_requested};

    use std::collections::{HashMap, VecDeque};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};
    use std::time::Instant;

    use tokio::sync::oneshot;
    use zbus::fdo::RequestNameFlags;
    use zbus::object_server::ObjectServer;
    use zbus::{interface, Connection, OwnedObjectPath, OwnedVariant, Variant};

    pub(super) const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.dae";
    const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
    const BACKEND_ID: &str = "dae";
    const PORTAL_FILE: &str = "dae.portal";
    const SERVICE_FILE: &str = "org.freedesktop.impl.portal.desktop.dae.service";
    const STARTUP_FLAG: &str = "--portal-chooser";
    const CONFIG_KEY: &str = "org.freedesktop.impl.portal.FileChooser";
    const CONFIG_SECTION: &str = "[preferred]";
    const STATE_FILE: &str = "portal-chooser.json";
    const CHOOSER_INTERFACE: &str = "org.freedesktop.impl.portal.FileChooser";

    enum Reply {
        Chosen {
            paths: Vec<String>,
            choices: Vec<(String, String)>,
        },
        Cancelled,
    }

    struct Pending {
        request: String,
        presented: bool,
        reply: Option<oneshot::Sender<Reply>>,
    }

    #[derive(Default)]
    struct State {
        entries: HashMap<String, Pending>,
        queue: VecDeque<String>,
    }

    static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
    static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);

    fn lock_state() -> std::sync::MutexGuard<'static, State> {
        STATE.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Removes a request the method future stopped waiting for (for example
    /// when the connection dropped mid-call) and lets QML dismiss it if it was
    /// already on screen.
    struct PendingGuard {
        id: String,
    }

    impl Drop for PendingGuard {
        fn drop(&mut self) {
            let (presented, existed) = {
                let mut state = lock_state();
                match state.entries.remove(&self.id) {
                    Some(entry) => {
                        state.queue.retain(|queued| queued != &self.id);
                        (entry.presented, true)
                    }
                    None => (false, false),
                }
            };
            if existed && presented {
                notify_dismissed(self.id.clone());
            }
        }
    }

    pub(super) fn take_request() -> String {
        let mut state = lock_state();
        while let Some(id) = state.queue.pop_front() {
            let Some(entry) = state.entries.get_mut(&id) else {
                continue;
            };
            if entry.reply.is_none() {
                continue;
            }
            entry.presented = true;
            log::debug!(target: "dae::portal", "showing request {id}");
            return entry.request.clone();
        }
        String::new()
    }

    fn take_sender(id: &str) -> Option<oneshot::Sender<Reply>> {
        let mut state = lock_state();
        let mut entry = state.entries.remove(id)?;
        state.queue.retain(|queued| queued != id);
        entry.reply.take()
    }

    pub(super) fn respond(id: &str, payload_json: &str) -> bool {
        let (paths, choices) = if let Ok(paths) = serde_json::from_str::<Vec<String>>(payload_json) {
            (paths, Vec::new())
        } else if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_json) {
            let Some(paths_value) = value.get("paths") else {
                return false;
            };
            let Ok(paths) = serde_json::from_value::<Vec<String>>(paths_value.clone()) else {
                return false;
            };
            let choices = value
                .get("choices")
                .and_then(|raw| serde_json::from_value::<Vec<(String, String)>>(raw.clone()).ok())
                .unwrap_or_default();
            (paths, choices)
        } else {
            return false;
        };
        let Some(sender) = take_sender(id) else {
            return false;
        };
        log::debug!(
            target: "dae::portal",
            "request {id} answered with {} path(s) and {} choice(s)",
            paths.len(),
            choices.len()
        );
        sender.send(Reply::Chosen { paths, choices }).is_ok()
    }

    pub(super) fn cancel(id: &str) -> bool {
        let Some(sender) = take_sender(id) else {
            return false;
        };
        sender.send(Reply::Cancelled).is_ok()
    }

    fn cancel_from_portal(id: &str) {
        let (sender, presented) = {
            let mut state = lock_state();
            match state.entries.remove(id) {
                Some(mut entry) => {
                    state.queue.retain(|queued| queued != id);
                    (entry.reply.take(), entry.presented)
                }
                None => (None, false),
            }
        };
        if let Some(sender) = sender {
            let _ = sender.send(Reply::Cancelled);
        }
        if presented {
            log::debug!(target: "dae::portal", "request {id} dismissed from the portal");
            notify_dismissed(id.to_owned());
        }
    }

    fn cancel_all() {
        let mut presented = Vec::new();
        let mut senders = Vec::new();
        {
            let mut state = lock_state();
            state.queue.clear();
            for (id, mut entry) in state.entries.drain() {
                if entry.presented {
                    presented.push(id);
                }
                if let Some(sender) = entry.reply.take() {
                    senders.push(sender);
                }
            }
        }
        for sender in senders {
            let _ = sender.send(Reply::Cancelled);
        }
        for id in presented {
            notify_dismissed(id);
        }
    }

    struct PortalRequest {
        id: String,
    }

    #[interface(name = "org.freedesktop.impl.portal.Request")]
    impl PortalRequest {
        async fn close(&self) {
            cancel_from_portal(&self.id);
        }
    }

    #[derive(Clone, PartialEq, Eq)]
    struct PortalFilter {
        name: String,
        tokens: Vec<(u32, String)>,
    }

    struct PortalChoice {
        id: String,
        label: String,
        options: Vec<(String, String)>,
        initial: String,
    }

    #[derive(Default)]
    struct Options {
        multiple: bool,
        directory: bool,
        filters: Vec<PortalFilter>,
        current_filter: Option<PortalFilter>,
        current_folder: Option<PathBuf>,
        current_file: Option<PathBuf>,
        current_name: String,
        accept_label: String,
        choices: Vec<PortalChoice>,
        files: Vec<String>,
    }

    fn decode_path_bytes(mut bytes: Vec<u8>) -> Option<PathBuf> {
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        if bytes.is_empty() {
            return None;
        }
        Some(PathBuf::from(OsString::from_vec(bytes)))
    }

    fn decode_name(mut bytes: Vec<u8>) -> Option<String> {
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        if bytes.is_empty() {
            return None;
        }
        Some(OsString::from_vec(bytes).to_string_lossy().into_owned())
    }

    fn path_from_variant(value: OwnedVariant) -> Option<PathBuf> {
        let bytes = Vec::<u8>::try_from(value).ok()?;
        decode_path_bytes(bytes)
    }

    fn filters_from_variant(value: OwnedVariant) -> Vec<PortalFilter> {
        let variant: Variant<'static> = value.into();
        let Ok(list) = Vec::<(String, Vec<(u32, String)>)>::try_from(variant) else {
            return Vec::new();
        };
        list.into_iter()
            .map(|(name, tokens)| PortalFilter { name, tokens })
            .collect()
    }

    fn filter_from_variant(value: OwnedVariant) -> Option<PortalFilter> {
        let variant: Variant<'static> = value.into();
        let (name, tokens) = <(String, Vec<(u32, String)>)>::try_from(variant).ok()?;
        Some(PortalFilter { name, tokens })
    }

    fn choices_from_variant(value: OwnedVariant) -> Vec<PortalChoice> {
        let variant: Variant<'static> = value.into();
        let Ok(list) =
            Vec::<(String, String, Vec<(String, String)>, String)>::try_from(variant)
        else {
            return Vec::new();
        };
        list.into_iter()
            .map(|(id, label, options, initial)| PortalChoice {
                id,
                label,
                options,
                initial,
            })
            .collect()
    }

    fn files_from_variant(value: OwnedVariant) -> Vec<String> {
        let variant: Variant<'static> = value.into();
        let Ok(raw) = Vec::<Vec<u8>>::try_from(variant) else {
            return Vec::new();
        };
        raw.into_iter().filter_map(decode_name).collect()
    }

    fn parse_options(raw: HashMap<String, OwnedVariant>) -> Options {
        let mut parsed = Options::default();
        for (key, value) in raw {
            match key.as_str() {
                "multiple" => parsed.multiple = bool::try_from(value).unwrap_or(false),
                "directory" => parsed.directory = bool::try_from(value).unwrap_or(false),
                "accept_label" => {
                    parsed.accept_label = String::try_from(value).unwrap_or_default();
                }
                "current_name" => {
                    parsed.current_name = String::try_from(value).unwrap_or_default();
                }
                "current_folder" => parsed.current_folder = path_from_variant(value),
                "current_file" => parsed.current_file = path_from_variant(value),
                "filters" => parsed.filters = filters_from_variant(value),
                "current_filter" => parsed.current_filter = filter_from_variant(value),
                "choices" => parsed.choices = choices_from_variant(value),
                "files" => parsed.files = files_from_variant(value),
                _ => {}
            }
        }
        parsed
    }

    /// A plain `*.ext` glob becomes an extension token for `FilePicker`'s
    /// name filters. Anything more complex (character classes, MIME types)
    /// widens that filter to every file: the portal spec treats filters as
    /// advice and requires apps to accept other files too, and a picker that
    /// hides a file the app can actually open is the worse failure.
    fn simple_extension(pattern: &str) -> Option<&str> {
        let rest = pattern.trim().strip_prefix("*.")?;
        if rest.is_empty()
            || rest
                .chars()
                .any(|c| matches!(c, '*' | '?' | '[' | ']' | '/' | '\\'))
        {
            return None;
        }
        Some(rest)
    }

    #[derive(Default)]
    struct MimeGlobs {
        by_mime: HashMap<String, Vec<String>>,
        by_major: HashMap<String, Vec<String>>,
        aliases: HashMap<String, String>,
    }

    impl MimeGlobs {
        fn load_system() -> Self {
            let mut globs = Self::default();
            for root in dae_core::xdg::data_roots() {
                if let Ok(text) = fs::read_to_string(root.join("mime").join("globs2")) {
                    globs.parse_globs2(&text);
                }
                if let Ok(text) = fs::read_to_string(root.join("mime").join("aliases")) {
                    globs.parse_aliases(&text);
                }
            }
            globs
        }

        #[cfg(test)]
        fn from_contents(globs2: &str, aliases: &str) -> Self {
            let mut globs = Self::default();
            globs.parse_globs2(globs2);
            globs.parse_aliases(aliases);
            globs
        }

        fn parse_globs2(&mut self, text: &str) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split(':');
                let (Some(_weight), Some(mime), Some(pattern)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let Some(ext) = simple_extension(pattern) else {
                    continue;
                };
                let mime = mime.trim().to_ascii_lowercase();
                let Some((major, _)) = mime.split_once('/') else {
                    continue;
                };
                let ext = ext.to_ascii_lowercase();
                let mime_exts = self.by_mime.entry(mime.clone()).or_default();
                if !mime_exts.contains(&ext) {
                    mime_exts.push(ext.clone());
                }
                let major_exts = self.by_major.entry(major.to_owned()).or_default();
                if !major_exts.contains(&ext) {
                    major_exts.push(ext);
                }
            }
        }

        fn parse_aliases(&mut self, text: &str) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let (Some(alias), Some(canonical)) = (parts.next(), parts.next()) else {
                    continue;
                };
                self.aliases
                    .entry(alias.to_ascii_lowercase())
                    .or_insert_with(|| canonical.to_ascii_lowercase());
            }
        }

        fn extensions_for(&self, mime: &str) -> Option<Vec<String>> {
            let lowered = mime.trim().to_ascii_lowercase();
            if lowered.is_empty() || lowered == "*/*" {
                return None;
            }
            if let Some(major) = lowered.strip_suffix("/*") {
                return self.by_major.get(major).cloned().filter(|v| !v.is_empty());
            }
            let mut current = lowered.as_str();
            for _ in 0..4 {
                if let Some(exts) = self.by_mime.get(current)
                    && !exts.is_empty()
                {
                    return Some(exts.clone());
                }
                let Some(next) = self.aliases.get(current) else {
                    break;
                };
                current = next.as_str();
            }
            None
        }
    }

    fn system_mime_globs() -> &'static MimeGlobs {
        static GLOBS: LazyLock<MimeGlobs> = LazyLock::new(MimeGlobs::load_system);
        &GLOBS
    }

    fn picker_filters(filters: &[PortalFilter]) -> Vec<String> {
        picker_filters_with_globs(filters, system_mime_globs())
    }

    fn picker_filters_with_globs(filters: &[PortalFilter], globs: &MimeGlobs) -> Vec<String> {
        filters
            .iter()
            .map(|filter| {
                let name = filter.name.trim();
                let name = if name.is_empty() { "Files" } else { name };
                let mut extensions: Vec<String> = Vec::new();
                let mut allow_all = false;
                for (kind, pattern) in &filter.tokens {
                    match *kind {
                        0 => match simple_extension(pattern) {
                            Some(ext) => {
                                let ext = ext.to_ascii_lowercase();
                                if !extensions.contains(&ext) {
                                    extensions.push(ext);
                                }
                            }
                            None => allow_all = true,
                        },
                        1 => match globs.extensions_for(pattern) {
                            Some(exts) => {
                                for ext in exts {
                                    if !extensions.contains(&ext) {
                                        extensions.push(ext);
                                    }
                                }
                            }
                            None => allow_all = true,
                        },
                        _ => {}
                    }
                }
                if allow_all || extensions.is_empty() {
                    format!("{name} ()")
                } else {
                    let patterns = extensions
                        .iter()
                        .map(|ext| format!("*.{ext}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!("{name} ({patterns})")
                }
            })
            .collect()
    }

    fn effective_filters(options: &Options) -> (Vec<PortalFilter>, usize) {
        if !options.filters.is_empty() {
            let index = options
                .current_filter
                .as_ref()
                .and_then(|wanted| {
                    options
                        .filters
                        .iter()
                        .position(|filter| *filter == *wanted)
                        .or_else(|| {
                            options
                                .filters
                                .iter()
                                .position(|filter| filter.name == wanted.name)
                        })
                })
                .unwrap_or(0);
            (options.filters.clone(), index)
        } else if let Some(current) = &options.current_filter {
            (vec![current.clone()], 0)
        } else {
            (Vec::new(), 0)
        }
    }

    fn start_folder(options: &Options) -> String {
        if let Some(parent) = options
            .current_file
            .as_ref()
            .and_then(|file| file.parent())
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            return parent.to_string_lossy().into_owned();
        }
        if let Some(folder) = &options.current_folder {
            return folder.to_string_lossy().into_owned();
        }
        String::new()
    }

    fn suggested_name(options: &Options) -> String {
        if !options.current_name.is_empty() {
            return options.current_name.clone();
        }
        options
            .current_file
            .as_ref()
            .and_then(|file| file.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn request_payload(
        id: &str,
        mode: &str,
        title: &str,
        parent_window: &str,
        options: &Options,
        filters: &[PortalFilter],
        filter_index: usize,
    ) -> String {
        let name_filters = if mode == "folder" {
            Vec::new()
        } else {
            picker_filters(filters)
        };
        let choices: Vec<serde_json::Value> = options
            .choices
            .iter()
            .map(|choice| {
                let opts: Vec<serde_json::Value> = choice
                    .options
                    .iter()
                    .map(|(opt_id, opt_label)| {
                        serde_json::json!({
                            "id": opt_id,
                            "label": opt_label,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "id": choice.id,
                    "label": choice.label,
                    "options": opts,
                    "initial": choice.initial,
                })
            })
            .collect();
        serde_json::json!({
            "id": id,
            "mode": mode,
            "title": title,
            "parentWindow": parent_window,
            "acceptLabel": options.accept_label,
            "multiple": options.multiple && mode == "open",
            "nameFilters": name_filters,
            "currentFolder": start_folder(options),
            "currentName": if mode == "save" { suggested_name(options) } else { String::new() },
            "filterIndex": filter_index,
            "choices": choices,
        })
        .to_string()
    }

    fn file_uri(path: &Path) -> Option<String> {
        url::Url::from_file_path(path).ok().map(|url| url.to_string())
    }

    fn uri_results(
        uris: Vec<String>,
        options: &Options,
        chosen_choices: &[(String, String)],
    ) -> HashMap<String, OwnedVariant> {
        let mut results = HashMap::new();
        if let Ok(value) = OwnedVariant::try_from(Variant::from(uris)) {
            results.insert("uris".to_owned(), value);
        }
        if !options.choices.is_empty() {
            let choices: Vec<(String, String)> = options
                .choices
                .iter()
                .map(|choice| {
                    let supplied = chosen_choices
                        .iter()
                        .find(|(id, _)| id == &choice.id)
                        .map(|(_, value)| value.as_str());
                    let selected = if choice.options.is_empty() {
                        match supplied {
                            Some("true") => "true".to_owned(),
                            Some("false") => "false".to_owned(),
                            _ if choice.initial == "true" => "true".to_owned(),
                            _ => "false".to_owned(),
                        }
                    } else if let Some(value) = supplied
                        && choice.options.iter().any(|(opt_id, _)| opt_id == value)
                    {
                        value.to_owned()
                    } else if !choice.initial.is_empty() {
                        choice.initial.clone()
                    } else if let Some((first, _)) = choice.options.first() {
                        first.clone()
                    } else {
                        "false".to_owned()
                    };
                    (choice.id.clone(), selected)
                })
                .collect();
            if let Ok(value) = OwnedVariant::try_from(Variant::from(choices)) {
                results.insert("choices".to_owned(), value);
            }
        }
        results
    }

    fn split_file_name(name: &str) -> (String, String) {
        match name.rfind('.') {
            Some(dot) if dot > 0 => (name[..dot].to_owned(), name[dot..].to_owned()),
            _ => (name.to_owned(), String::new()),
        }
    }

    fn unique_save_name(folder: &Path, name: &str) -> String {
        if !folder.join(name).exists() {
            return name.to_owned();
        }
        let (stem, extension) = split_file_name(name);
        for index in 1..10_000 {
            let candidate = format!("{stem} ({index}){extension}");
            if !folder.join(&candidate).exists() {
                return candidate;
            }
        }
        name.to_owned()
    }

    fn sanitize_file_name(name: &str) -> Option<String> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return None;
        }
        let leaf = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return None;
        }
        Some(leaf.to_owned())
    }

    enum ChooserKind {
        OpenFile,
        SaveFile,
        SaveFiles,
    }

    fn build_results(
        kind: &ChooserKind,
        options: &Options,
        paths: &[String],
        chosen_choices: &[(String, String)],
    ) -> Result<HashMap<String, OwnedVariant>, String> {
        match kind {
            ChooserKind::OpenFile => {
                if paths.is_empty() {
                    return Err("the picker returned no paths".to_owned());
                }
                let mut chosen: Vec<&String> = paths.iter().collect();
                if !options.multiple {
                    chosen.truncate(1);
                }
                let mut uris = Vec::with_capacity(chosen.len());
                for path in chosen {
                    let uri = file_uri(Path::new(path))
                        .ok_or_else(|| format!("could not turn {path} into a file URI"))?;
                    uris.push(uri);
                }
                Ok(uri_results(uris, options, chosen_choices))
            }
            ChooserKind::SaveFile => {
                let path = paths
                    .first()
                    .ok_or_else(|| "the picker returned no path".to_owned())?;
                let uri = file_uri(Path::new(path))
                    .ok_or_else(|| format!("could not turn {path} into a file URI"))?;
                Ok(uri_results(vec![uri], options, chosen_choices))
            }
            ChooserKind::SaveFiles => {
                let folder = paths
                    .first()
                    .ok_or_else(|| "the picker returned no folder".to_owned())?;
                let folder = PathBuf::from(folder);
                if !folder.is_dir() {
                    return Err(format!("{} is not a folder", folder.display()));
                }
                let mut uris = Vec::with_capacity(options.files.len());
                for name in &options.files {
                    let Some(name) = sanitize_file_name(name) else {
                        return Err("the request carried an invalid file name".to_owned());
                    };
                    let unique = unique_save_name(&folder, &name);
                    let target = folder.join(unique);
                    let uri = file_uri(&target)
                        .ok_or_else(|| format!("could not turn {} into a file URI", target.display()))?;
                    uris.push(uri);
                }
                Ok(uri_results(uris, options, chosen_choices))
            }
        }
    }

    struct PortalFileChooser;

    impl PortalFileChooser {
        async fn run(
            kind: ChooserKind,
            handle: OwnedObjectPath,
            parent_window: String,
            title: String,
            options_raw: HashMap<String, OwnedVariant>,
            object_server: &ObjectServer,
        ) -> (u32, HashMap<String, OwnedVariant>) {
            let id = handle.as_str().to_owned();
            let options = parse_options(options_raw);
            let (filters, filter_index) = effective_filters(&options);
            let mode = match kind {
                ChooserKind::OpenFile if options.directory => "folder",
                ChooserKind::OpenFile => "open",
                ChooserKind::SaveFile => "save",
                ChooserKind::SaveFiles => "folder",
            };
            let payload = request_payload(
                &id,
                mode,
                &title,
                &parent_window,
                &options,
                &filters,
                filter_index,
            );

            if let Err(error) = object_server
                .at(handle.as_str(), PortalRequest { id: id.clone() })
                .await
            {
                log::warn!(
                    target: "dae::portal",
                    "could not export request {id}: {error}"
                );
                return (2, HashMap::new());
            }

            let (sender, receiver) = oneshot::channel();
            {
                let mut state = lock_state();
                state.entries.insert(
                    id.clone(),
                    Pending {
                        request: payload,
                        presented: false,
                        reply: Some(sender),
                    },
                );
                state.queue.push_back(id.clone());
            }
            let _guard = PendingGuard { id: id.clone() };
            notify_requested();

            let reply = receiver.await.unwrap_or(Reply::Cancelled);
            let _ = object_server
                .remove::<PortalRequest, _>(handle.as_str())
                .await;

            match reply {
                Reply::Cancelled => (1, HashMap::new()),
                Reply::Chosen { paths, choices } => {
                    match build_results(&kind, &options, &paths, &choices) {
                        Ok(results) => (0, results),
                        Err(message) => {
                            log::warn!(target: "dae::portal", "{message}");
                            (2, HashMap::new())
                        }
                    }
                }
            }
        }
    }

    #[interface(name = "org.freedesktop.impl.portal.FileChooser")]
    impl PortalFileChooser {
        #[zbus(out_args("response", "results"))]
        async fn open_file(
            &self,
            handle: OwnedObjectPath,
            _app_id: String,
            parent_window: String,
            title: String,
            options: HashMap<String, OwnedVariant>,
            #[zbus(object_server)] object_server: &ObjectServer,
        ) -> (u32, HashMap<String, OwnedVariant>) {
            Self::run(
                ChooserKind::OpenFile,
                handle,
                parent_window,
                title,
                options,
                object_server,
            )
            .await
        }

        #[zbus(out_args("response", "results"))]
        async fn save_file(
            &self,
            handle: OwnedObjectPath,
            _app_id: String,
            parent_window: String,
            title: String,
            options: HashMap<String, OwnedVariant>,
            #[zbus(object_server)] object_server: &ObjectServer,
        ) -> (u32, HashMap<String, OwnedVariant>) {
            Self::run(
                ChooserKind::SaveFile,
                handle,
                parent_window,
                title,
                options,
                object_server,
            )
            .await
        }

        #[zbus(out_args("response", "results"))]
        async fn save_files(
            &self,
            handle: OwnedObjectPath,
            _app_id: String,
            parent_window: String,
            title: String,
            options: HashMap<String, OwnedVariant>,
            #[zbus(object_server)] object_server: &ObjectServer,
        ) -> (u32, HashMap<String, OwnedVariant>) {
            Self::run(
                ChooserKind::SaveFiles,
                handle,
                parent_window,
                title,
                options,
                object_server,
            )
            .await
        }
    }

    /// Serves the backend interface and asks for the bus name. The connection
    /// stays alive in the static for the process lifetime; dropping it would
    /// drop the name with it.
    pub(crate) fn acquire() {
        let mut guard = CONNECTION
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if guard.is_none() {
            let connection = match zbus::block_on(Connection::session()) {
                Ok(connection) => connection,
                Err(error) => {
                    log::warn!(
                        target: "dae::portal",
                        "could not connect to the session bus: {error}"
                    );
                    return;
                }
            };
            if let Err(error) =
                zbus::block_on(connection.object_server().at(OBJECT_PATH, PortalFileChooser))
            {
                log::warn!(
                    target: "dae::portal",
                    "could not export {OBJECT_PATH}: {error}"
                );
                return;
            }
            *guard = Some(connection);
        }

        let Some(connection) = guard.as_ref() else {
            return;
        };
        match zbus::block_on(
            connection.request_name_with_flags(BUS_NAME, RequestNameFlags::ALLOW_REPLACEMENT),
        ) {
            Ok(reply) => log::info!(target: "dae::portal", "requested {BUS_NAME}: {reply:?}"),
            Err(error) => log::warn!(
                target: "dae::portal",
                "could not request {BUS_NAME}: {error}"
            ),
        }
    }

    /// Claims the backend name at startup when something actually routes
    /// FileChooser to dae: either this process was D-Bus-activated as the
    /// backend, or the user's portal config/state selects dae. This must run
    /// before QML's first portal call (the accent read): xdg-desktop-portal
    /// waits for its configured FileChooser backend during startup, so
    /// claiming the name only after the first frame would deadlock the two
    /// processes against each other.
    pub(crate) fn acquire_if_configured() {
        let activated = std::env::args().any(|arg| arg == STARTUP_FLAG);
        let configured = activated
            || load_state().is_some()
            || preferred_config_path()
                .and_then(|path| fs::read_to_string(path).ok())
                .and_then(|content| preferred_value(&content))
                .is_some_and(|value| contains_backend(&value));
        if configured {
            acquire();
        }
    }

    pub(crate) fn release() {
        cancel_all();
        let guard = CONNECTION
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(connection) = guard.as_ref() else {
            return;
        };
        match zbus::block_on(connection.release_name(BUS_NAME)) {
            Ok(released) => {
                log::debug!(target: "dae::portal", "released {BUS_NAME}: {released}")
            }
            Err(error) => log::warn!(
                target: "dae::portal",
                "could not release {BUS_NAME}: {error}"
            ),
        }
    }

    // ── Installing the backend into the user's portal configuration ─────────

    #[derive(serde::Serialize, serde::Deserialize)]
    struct SavedPreference {
        path: String,
        previous: Option<String>,
        created_file: bool,
    }

    fn data_home() -> Option<PathBuf> {
        crate::file_manager1::data_home()
    }

    fn config_home() -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("XDG_CONFIG_HOME")
            && !value.is_empty()
        {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                return Some(path);
            }
        }
        std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
    }

    fn current_desktops() -> Vec<String> {
        let raw = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        raw.split(':')
            .filter(|name| !name.is_empty())
            .filter(|name| {
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .map(|name| name.to_ascii_lowercase())
            .collect()
    }

    fn portal_file_path() -> Option<PathBuf> {
        Some(
            data_home()?
                .join("xdg-desktop-portal")
                .join("portals")
                .join(PORTAL_FILE),
        )
    }

    fn service_path() -> Option<PathBuf> {
        Some(
            data_home()?
                .join("dbus-1")
                .join("services")
                .join(SERVICE_FILE),
        )
    }

    fn preferred_config_path() -> Option<PathBuf> {
        let dir = config_home()?.join("xdg-desktop-portal");
        for desktop in current_desktops() {
            let candidate = dir.join(format!("{desktop}-portals.conf"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        Some(dir.join("portals.conf"))
    }

    fn state_path() -> Option<PathBuf> {
        dae_core::paths::config_dir()
            .ok()
            .map(|dir| dir.join(STATE_FILE))
    }

    fn load_state() -> Option<SavedPreference> {
        let path = state_path()?;
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
    }

    fn save_state(state: &SavedPreference) -> Result<(), String> {
        let path = state_path().ok_or_else(|| "no config directory for portal state".to_owned())?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        let text = serde_json::to_string(state)
            .map_err(|error| format!("could not encode portal state: {error}"))?;
        fs::write(&path, text)
            .map_err(|error| format!("could not write {}: {error}", path.display()))
    }

    fn remove_state() {
        if let Some(path) = state_path() {
            let _ = fs::remove_file(path);
        }
    }

    fn portal_file_contents() -> String {
        format!("[portal]\nDBusName={BUS_NAME}\nInterfaces={CHOOSER_INTERFACE};\n")
    }

    fn service_contents(exe: &Path) -> String {
        format!(
            "[D-BUS Service]\n\
             Name={BUS_NAME}\n\
             Exec={} {STARTUP_FLAG}\n",
            crate::file_manager1::exec_program(exe)
        )
    }

    fn write_if_changed(path: &Path, contents: &str) -> Result<bool, String> {
        if fs::read_to_string(path).ok().as_deref() == Some(contents) {
            return Ok(false);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        fs::write(path, contents)
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
        Ok(true)
    }

    /// The value of the chooser key inside `[preferred]`, if present.
    fn preferred_value(content: &str) -> Option<String> {
        let mut in_preferred = false;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_preferred = trimmed == CONFIG_SECTION;
                continue;
            }
            if !in_preferred || trimmed.starts_with('#') || trimmed.starts_with(';') {
                continue;
            }
            if let Some((key, value)) = trimmed.split_once('=')
                && key.trim() == CONFIG_KEY
            {
                return Some(value.trim().to_owned());
            }
        }
        None
    }

    /// Sets `org.freedesktop.impl.portal.FileChooser=<value>` in `[preferred]`,
    /// replacing an existing line or adding the key (and the section) where it
    /// is missing. Other sections, keys and comments are left untouched.
    fn with_chooser_value(content: &str, value: &str) -> String {
        let mut lines: Vec<String> = content.split('\n').map(str::to_owned).collect();
        let header = lines
            .iter()
            .position(|line| line.trim() == CONFIG_SECTION);
        let Some(start) = header else {
            let mut out = content.to_owned();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(CONFIG_SECTION);
            out.push('\n');
            out.push_str(&format!("{CONFIG_KEY}={value}\n"));
            return out;
        };
        let mut end = lines.len();
        for (index, line) in lines.iter().enumerate().skip(start + 1) {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                end = index;
                break;
            }
        }
        let existing = (start + 1..end).find(|&index| {
            let trimmed = lines[index].trim();
            if trimmed.starts_with('#') || trimmed.starts_with(';') {
                return false;
            }
            trimmed
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == CONFIG_KEY)
        });
        if let Some(index) = existing {
            lines[index] = format!("{CONFIG_KEY}={value}");
        } else {
            let mut insert_at = end;
            while insert_at > start + 1 && lines[insert_at - 1].trim().is_empty() {
                insert_at -= 1;
            }
            lines.insert(insert_at, format!("{CONFIG_KEY}={value}"));
        }
        lines.join("\n")
    }

    fn without_chooser_value(content: &str) -> String {
        let mut lines: Vec<String> = Vec::new();
        let mut in_preferred = false;
        for line in content.split('\n') {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_preferred = trimmed == CONFIG_SECTION;
                lines.push(line.to_owned());
                continue;
            }
            if in_preferred
                && !trimmed.starts_with('#')
                && !trimmed.starts_with(';')
                && trimmed
                    .split_once('=')
                    .is_some_and(|(key, _)| key.trim() == CONFIG_KEY)
            {
                continue;
            }
            lines.push(line.to_owned());
        }
        lines.join("\n")
    }

    fn config_is_empty(content: &str) -> bool {
        content.lines().all(|line| {
            let trimmed = line.trim();
            trimmed.is_empty()
                || trimmed == CONFIG_SECTION
                || trimmed.starts_with('#')
                || trimmed.starts_with(';')
        })
    }

    fn value_tokens(value: &str) -> impl Iterator<Item = &str> {
        value.split(';').map(str::trim).filter(|token| !token.is_empty())
    }

    fn contains_backend(value: &str) -> bool {
        value_tokens(value).any(|token| token == BACKEND_ID)
    }

    fn without_backend(value: &str) -> Option<String> {
        let kept: Vec<&str> = value_tokens(value).filter(|token| *token != BACKEND_ID).collect();
        if kept.is_empty() {
            None
        } else {
            let mut joined = kept.join(";");
            joined.push(';');
            Some(joined)
        }
    }

    fn restore_saved(state: &SavedPreference) {
        let path = PathBuf::from(&state.path);
        let Ok(existing) = fs::read_to_string(&path) else {
            return;
        };
        let Some(current) = preferred_value(&existing) else {
            return;
        };
        if !contains_backend(&current) {
            return;
        }
        let updated = match &state.previous {
            Some(previous) => with_chooser_value(&existing, previous),
            None => without_chooser_value(&existing),
        };
        if state.created_file && config_is_empty(&updated) {
            let _ = fs::remove_file(&path);
        } else if updated != existing {
            let _ = fs::write(&path, &updated);
        }
    }

    /// Stops an xdg-desktop-portal that systemd is not managing, so the next
    /// portal call activates it again with the new configuration. The bus
    /// owner's process name is checked before signalling it.
    fn terminate_unmanaged_portal() {
        let Ok(connection) = zbus::block_on(Connection::session()) else {
            return;
        };
        let Ok(reply) = zbus::block_on(connection.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixProcessID",
            &("org.freedesktop.portal.Desktop",),
        )) else {
            return;
        };
        let Ok(pid) = reply.body().deserialize::<u32>() else {
            return;
        };
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let executable = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
        let is_portal = std::str::from_utf8(executable)
            .ok()
            .and_then(|arg| Path::new(arg).file_name())
            .is_some_and(|name| name == "xdg-desktop-portal");
        if !is_portal {
            return;
        }
        // SAFETY: the pid is the current bus owner and its command line matches.
        let result = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        log::debug!(
            target: "dae::portal",
            "stopped unmanaged xdg-desktop-portal (pid {pid}): {result}"
        );
        // Wait for the bus name to drop so the next portal call cannot reach
        // the terminating process before D-Bus activates a fresh one.
        let deadline = Instant::now() + std::time::Duration::from_millis(500);
        while Instant::now() < deadline {
            let owner = zbus::block_on(connection.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &("org.freedesktop.portal.Desktop",),
            ));
            if owner.is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn restart_portal_frontend() {
        match std::process::Command::new("systemctl")
            .args(["--user", "try-restart", "xdg-desktop-portal.service"])
            .status()
        {
            Ok(status) if status.success() => {
                log::info!(target: "dae::portal", "restarted xdg-desktop-portal");
            }
            Ok(status) => {
                log::debug!(
                    target: "dae::portal",
                    "xdg-desktop-portal try-restart exited with {status}; stopping it instead"
                );
                terminate_unmanaged_portal();
            }
            Err(error) => {
                log::debug!(
                    target: "dae::portal",
                    "could not run systemctl for xdg-desktop-portal: {error}; stopping it instead"
                );
                terminate_unmanaged_portal();
            }
        }
    }

    /// Installs the user-level portal descriptor, its D-Bus activation file
    /// and the `portals.conf` preference that selects dae for FileChooser.
    /// The portal frontend is restarted only when the files it reads changed;
    /// a repeat call during startup is a no-op.
    pub(crate) fn install(exe: &Path) -> Result<(), String> {
        let mut config_changed = false;

        if let Some(path) = portal_file_path() {
            if write_if_changed(&path, &portal_file_contents())? {
                config_changed = true;
            }
        }
        if let Some(path) = service_path() {
            write_if_changed(&path, &service_contents(exe))?;
        }

        if let Some(path) = preferred_config_path() {
            let path_text = path.to_string_lossy().into_owned();

            // A previous install that selected another desktop config file
            // must be unwound before the new file records its own state.
            if let Some(existing_state) = load_state()
                && existing_state.path != path_text
            {
                restore_saved(&existing_state);
                remove_state();
            }

            let existed = path.is_file();
            let existing = fs::read_to_string(&path).unwrap_or_default();
            let current = preferred_value(&existing);
            let already_first = current
                .as_deref()
                .and_then(|value| value_tokens(value).next())
                .is_some_and(|token| token == BACKEND_ID);

            if !already_first {
                if load_state().is_none() {
                    let state = SavedPreference {
                        path: path_text.clone(),
                        previous: current.clone(),
                        created_file: !existed,
                    };
                    save_state(&state)?;
                }
                let updated = with_chooser_value(&existing, BACKEND_ID);
                if updated != existing {
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).map_err(|error| {
                            format!("could not create {}: {error}", parent.display())
                        })?;
                    }
                    fs::write(&path, &updated)
                        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
                    config_changed = true;
                }
            } else if load_state().is_none() {
                // The key already names dae (an older install kept no state):
                // remember what to restore when the default is turned off.
                let state = SavedPreference {
                    path: path_text,
                    previous: current.as_deref().and_then(without_backend),
                    created_file: !existed,
                };
                save_state(&state)?;
            }
        }

        if config_changed {
            restart_portal_frontend();
        }
        Ok(())
    }

    /// Removes the user-level portal descriptor, activation file and
    /// preference, restoring the previous `portals.conf` value.
    pub(crate) fn uninstall() -> Result<(), String> {
        let mut config_changed = false;
        let state = load_state();
        match &state {
            Some(saved) => {
                let path = PathBuf::from(&saved.path);
                if let Ok(existing) = fs::read_to_string(&path) {
                    if preferred_value(&existing).as_deref().is_some_and(contains_backend) {
                        let updated = match &saved.previous {
                            Some(previous) => with_chooser_value(&existing, previous),
                            None => without_chooser_value(&existing),
                        };
                        if saved.created_file && config_is_empty(&updated) {
                            let _ = fs::remove_file(&path);
                            config_changed = true;
                        } else if updated != existing {
                            fs::write(&path, &updated).map_err(|error| {
                                format!("could not write {}: {error}", path.display())
                            })?;
                            config_changed = true;
                        }
                    }
                }
            }
            None => {
                if let Some(path) = preferred_config_path()
                    && let Ok(existing) = fs::read_to_string(&path)
                    && preferred_value(&existing)
                        .as_deref()
                        .is_some_and(|value| contains_backend(value) && without_backend(value).is_none())
                {
                    let updated = without_chooser_value(&existing);
                    if updated != existing {
                        let _ = fs::write(&path, &updated);
                        config_changed = true;
                    }
                }
            }
        }
        if state.is_some() {
            remove_state();
        }

        if let Some(path) = portal_file_path()
            && let Ok(existing) = fs::read_to_string(&path)
            && existing.contains(BUS_NAME)
        {
            let _ = fs::remove_file(&path);
            config_changed = true;
        }
        if let Some(path) = service_path()
            && let Ok(existing) = fs::read_to_string(&path)
            && existing.contains(STARTUP_FLAG)
        {
            let _ = fs::remove_file(&path);
        }

        release();
        if config_changed {
            restart_portal_frontend();
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn filter(name: &str, tokens: &[(u32, &str)]) -> PortalFilter {
            PortalFilter {
                name: name.to_owned(),
                tokens: tokens
                    .iter()
                    .map(|(kind, pattern)| (*kind, (*pattern).to_owned()))
                    .collect(),
            }
        }

        #[test]
        fn a_preference_is_added_to_an_empty_config() {
            let updated = with_chooser_value("", BACKEND_ID);
            assert!(updated.contains("[preferred]"));
            assert!(updated.contains("org.freedesktop.impl.portal.FileChooser=dae"));
            assert_eq!(preferred_value(&updated).as_deref(), Some("dae"));
        }

        #[test]
        fn a_preference_replaces_only_its_own_key() {
            let original = "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.FileChooser=gtk;\norg.freedesktop.impl.portal.Access=gtk\n";
            let updated = with_chooser_value(original, BACKEND_ID);
            assert!(updated.contains("default=gtk"));
            assert!(updated.contains("org.freedesktop.impl.portal.Access=gtk"));
            assert_eq!(preferred_value(&updated).as_deref(), Some("dae"));
            assert!(!updated.contains("FileChooser=gtk"));
        }

        #[test]
        fn a_preference_is_inserted_before_the_next_section() {
            let original = "[preferred]\ndefault=gtk\n\n[other]\nkey=value\n";
            let updated = with_chooser_value(original, BACKEND_ID);
            let chooser = updated.find("FileChooser=dae").expect("chooser line");
            let other = updated.find("[other]").expect("other section");
            assert!(chooser < other);
            assert!(updated.contains("key=value"));
        }

        #[test]
        fn removing_the_preference_keeps_other_lines() {
            let original = "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.FileChooser=dae;\n# note\n";
            let updated = without_chooser_value(original);
            assert!(!updated.contains("FileChooser"));
            assert!(updated.contains("default=gtk"));
            assert!(updated.contains("# note"));
            assert!(config_is_empty(&without_chooser_value(
                "[preferred]\norg.freedesktop.impl.portal.FileChooser=dae;\n"
            )));
        }

        #[test]
        fn a_backend_list_drops_only_dae() {
            assert_eq!(without_backend("dae;gtk;").as_deref(), Some("gtk;"));
            assert_eq!(without_backend("dae;"), None);
            assert!(contains_backend("gtk;dae;"));
            assert!(!contains_backend("gtk;"));
        }

        #[test]
        fn portal_filters_become_picker_filters() {
            let globs = MimeGlobs::from_contents(
                "# comment\n50:image/jpeg:*.jpg\n50:image/jpeg:*.jpeg\n50:image/png:*.png\n50:application/pdf:*.pdf\n50:application/x-bad:foo.*\n",
                "application/x-pdf application/pdf\n",
            );
            let filters = vec![
                filter(
                    "Images",
                    &[(0, "*.PNG"), (0, "*.jpg"), (1, "image/jpeg")],
                ),
                filter("Everything", &[(0, "*")]),
                filter("Documents", &[(1, "application/pdf")]),
                filter("Legacy PDF", &[(1, "application/x-pdf")]),
                filter("All Images", &[(1, "image/*")]),
                filter("Unknown", &[(1, "application/x-does-not-exist")]),
            ];
            let converted = picker_filters_with_globs(&filters, &globs);
            assert_eq!(converted[0], "Images (*.png *.jpg *.jpeg)");
            assert_eq!(converted[1], "Everything ()");
            assert_eq!(converted[2], "Documents (*.pdf)");
            assert_eq!(converted[3], "Legacy PDF (*.pdf)");
            assert_eq!(converted[4], "All Images (*.jpg *.jpeg *.png)");
            assert_eq!(converted[5], "Unknown ()");
        }

        #[test]
        fn the_current_filter_index_matches_the_list() {
            let filters = vec![filter("A", &[(0, "*.a")]), filter("B", &[(0, "*.b")])];
            let options = Options {
                filters: filters.clone(),
                current_filter: Some(filters[1].clone()),
                ..Options::default()
            };
            let (_, index) = effective_filters(&options);
            assert_eq!(index, 1);

            let options = Options {
                current_filter: Some(filter("Only", &[(0, "*.txt")])),
                ..Options::default()
            };
            let (list, index) = effective_filters(&options);
            assert_eq!(index, 0);
            assert_eq!(list.len(), 1);
        }

        #[test]
        fn request_payload_carries_the_picker_options() {
            let options = Options {
                multiple: true,
                accept_label: "_Open".to_owned(),
                current_folder: Some(PathBuf::from("/tmp")),
                choices: vec![PortalChoice {
                    id: "readonly".to_owned(),
                    label: "_Read-only".to_owned(),
                    options: Vec::new(),
                    initial: "true".to_owned(),
                }],
                ..Options::default()
            };
            let filters = vec![filter("Text", &[(0, "*.txt")])];
            let payload = request_payload(
                "id-1",
                "open",
                "Open file",
                "wayland:handle-123",
                &options,
                &filters,
                0,
            );
            let value: serde_json::Value = serde_json::from_str(&payload).expect("json");
            assert_eq!(value["id"], "id-1");
            assert_eq!(value["mode"], "open");
            assert_eq!(value["parentWindow"], "wayland:handle-123");
            assert_eq!(value["multiple"], true);
            assert_eq!(value["acceptLabel"], "_Open");
            assert_eq!(value["currentFolder"], "/tmp");
            assert_eq!(value["filterIndex"], 0);
            assert_eq!(value["nameFilters"][0], "Text (*.txt)");
            assert_eq!(value["choices"][0]["id"], "readonly");
            assert_eq!(value["choices"][0]["label"], "_Read-only");
            assert_eq!(value["choices"][0]["initial"], "true");

            let folder_payload =
                request_payload("id-2", "folder", "", "", &options, &filters, 0);
            let folder: serde_json::Value =
                serde_json::from_str(&folder_payload).expect("json");
            assert_eq!(folder["mode"], "folder");
            assert_eq!(folder["multiple"], false);
            assert_eq!(folder["nameFilters"].as_array().map(Vec::len), Some(0));
        }

        #[test]
        fn save_files_picks_unique_names_without_overwriting() {
            let dir = std::env::temp_dir().join(format!(
                "dae-portal-test-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("temp dir");
            fs::write(dir.join("report.txt"), b"old").expect("seed file");
            assert_eq!(unique_save_name(&dir, "fresh.txt"), "fresh.txt");
            assert_eq!(unique_save_name(&dir, "report.txt"), "report (1).txt");
            fs::write(dir.join("report (1).txt"), b"old").expect("seed file");
            assert_eq!(unique_save_name(&dir, "report.txt"), "report (2).txt");
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn results_include_uris_and_default_choices() {
            let options = Options {
                choices: vec![
                    PortalChoice {
                        id: "encoding".to_owned(),
                        label: "Encoding".to_owned(),
                        options: vec![
                            ("utf8".to_owned(), "Unicode".to_owned()),
                            ("latin15".to_owned(), "Western".to_owned()),
                        ],
                        initial: "latin15".to_owned(),
                    },
                    PortalChoice {
                        id: "readonly".to_owned(),
                        label: "Read only".to_owned(),
                        options: Vec::new(),
                        initial: "false".to_owned(),
                    },
                ],
                ..Options::default()
            };
            let results = build_results(
                &ChooserKind::OpenFile,
                &options,
                &["/tmp/a b.txt".to_owned()],
                &[],
            )
            .expect("results");
            let uris = Vec::<String>::try_from(
                Variant::from(results.get("uris").expect("uris").try_clone().expect("clone")),
            )
            .expect("uris decode");
            assert_eq!(uris, ["file:///tmp/a%20b.txt"]);
            let choices = Vec::<(String, String)>::try_from(Variant::from(
                results.get("choices").expect("choices").try_clone().expect("clone"),
            ))
            .expect("choices decode");
            assert_eq!(
                choices,
                [
                    ("encoding".to_owned(), "latin15".to_owned()),
                    ("readonly".to_owned(), "false".to_owned()),
                ]
            );

            // Valid user overrides take precedence; invalid ones fall back.
            let overridden = build_results(
                &ChooserKind::OpenFile,
                &options,
                &["/tmp/a b.txt".to_owned()],
                &[
                    ("encoding".to_owned(), "utf8".to_owned()),
                    ("readonly".to_owned(), "true".to_owned()),
                ],
            )
            .expect("overridden results");
            let choices = Vec::<(String, String)>::try_from(Variant::from(
                overridden
                    .get("choices")
                    .expect("choices")
                    .try_clone()
                    .expect("clone"),
            ))
            .expect("choices decode");
            assert_eq!(
                choices,
                [
                    ("encoding".to_owned(), "utf8".to_owned()),
                    ("readonly".to_owned(), "true".to_owned()),
                ]
            );
        }

        #[test]
        fn save_file_requires_a_single_uri() {
            let options = Options::default();
            let results = build_results(
                &ChooserKind::SaveFile,
                &options,
                &["/tmp/out.txt".to_owned()],
                &[],
            )
            .expect("results");
            let uris = Vec::<String>::try_from(Variant::from(
                results.get("uris").expect("uris").try_clone().expect("clone"),
            ))
            .expect("uris decode");
            assert_eq!(uris, ["file:///tmp/out.txt"]);
        }

        #[test]
        fn invalid_request_handles_fail_cleanly() {
            let options = Options::default();
            assert!(build_results(&ChooserKind::OpenFile, &options, &[], &[]).is_err());
            assert!(build_results(&ChooserKind::SaveFile, &options, &[], &[]).is_err());
            assert!(sanitize_file_name("../x").is_some());
            assert_eq!(sanitize_file_name("..").as_deref(), None);
            assert_eq!(sanitize_file_name("").as_deref(), None);
        }

        fn owned<T>(value: T) -> OwnedVariant
        where
            Variant<'static>: From<T>,
        {
            OwnedVariant::try_from(Variant::from(value)).expect("variant")
        }

        fn wait_for_request() -> serde_json::Value {
            for _ in 0..250 {
                let raw = take_request();
                if !raw.is_empty() {
                    return serde_json::from_str(&raw).expect("request json");
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("no FileChooser request reached QML");
        }

        #[test]
        fn the_bus_round_trip_serves_and_cancels_requests() {
            if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
                return;
            }
            acquire();
            let connection = zbus::block_on(Connection::session()).expect("session bus");

            // OpenFile with multiple and a folder hint: answered with two picks.
            let handle = OwnedObjectPath::try_from(
                "/org/freedesktop/portal/desktop/request/dae_test/open",
            )
            .unwrap();
            let mut options = HashMap::new();
            options.insert("multiple".to_owned(), OwnedVariant::from(true));
            options.insert("accept_label".to_owned(), owned("_Open"));
            options.insert("current_folder".to_owned(), owned(b"/tmp\0".to_vec()));
            let call_connection = connection.clone();
            let call_handle = handle.clone();
            let caller = std::thread::spawn(move || {
                let reply = zbus::block_on(call_connection.call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(CHOOSER_INTERFACE),
                    "OpenFile",
                    &(call_handle, "org.example.App", "", "Open files", options),
                ))
                .expect("OpenFile call");
                reply
                    .body()
                    .deserialize::<(u32, HashMap<String, OwnedVariant>)>()
                    .expect("OpenFile reply")
            });
            let request = wait_for_request();
            assert_eq!(request["id"], handle.as_str());
            assert_eq!(request["mode"], "open");
            assert_eq!(request["multiple"], true);
            assert_eq!(request["acceptLabel"], "_Open");
            assert_eq!(request["currentFolder"], "/tmp");
            assert!(respond(
                handle.as_str(),
                r#"["/tmp/one.txt","/tmp/two.txt"]"#
            ));
            let (response, results) = caller.join().expect("caller thread");
            assert_eq!(response, 0);
            let uris = Vec::<String>::try_from(Variant::from(
                results
                    .get("uris")
                    .expect("uris")
                    .try_clone()
                    .expect("clone"),
            ))
            .expect("uris decode");
            assert_eq!(uris, ["file:///tmp/one.txt", "file:///tmp/two.txt"]);

            // SaveFile: Request.Close cancels the pending call instead.
            let handle = OwnedObjectPath::try_from(
                "/org/freedesktop/portal/desktop/request/dae_test/save",
            )
            .unwrap();
            let mut options = HashMap::new();
            options.insert("current_name".to_owned(), owned("notes.txt"));
            options.insert(
                "filters".to_owned(),
                owned(vec![(
                    "Text".to_owned(),
                    vec![(0u32, "*.txt".to_owned())],
                )]),
            );
            options.insert(
                "choices".to_owned(),
                owned(vec![(
                    "encoding".to_owned(),
                    "Encoding".to_owned(),
                    vec![("utf8".to_owned(), "Unicode".to_owned())],
                    String::new(),
                )]),
            );
            let call_connection = connection.clone();
            let call_handle = handle.clone();
            let caller = std::thread::spawn(move || {
                let reply = zbus::block_on(call_connection.call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(CHOOSER_INTERFACE),
                    "SaveFile",
                    &(call_handle, "org.example.App", "", "Save file", options),
                ))
                .expect("SaveFile call");
                reply
                    .body()
                    .deserialize::<(u32, HashMap<String, OwnedVariant>)>()
                    .expect("SaveFile reply")
            });
            let request = wait_for_request();
            assert_eq!(request["id"], handle.as_str());
            assert_eq!(request["mode"], "save");
            assert_eq!(request["currentName"], "notes.txt");
            assert_eq!(request["nameFilters"][0], "Text (*.txt)");
            assert_eq!(request["filterIndex"], 0);
            zbus::block_on(connection.call_method(
                Some(BUS_NAME),
                handle.as_str(),
                Some("org.freedesktop.impl.portal.Request"),
                "Close",
                &(),
            ))
            .expect("Close call");
            let (response, results) = caller.join().expect("caller thread");
            assert_eq!(response, 1);
            assert!(results.is_empty());
            assert_eq!(take_request(), "");

            // SaveFile answered with a path echoes filter defaults back to the app.
            let handle = OwnedObjectPath::try_from(
                "/org/freedesktop/portal/desktop/request/dae_test/saved",
            )
            .unwrap();
            let mut options = HashMap::new();
            options.insert("current_name".to_owned(), owned("notes.txt"));
            options.insert(
                "choices".to_owned(),
                owned(vec![(
                    "encoding".to_owned(),
                    "Encoding".to_owned(),
                    vec![
                        ("utf8".to_owned(), "Unicode".to_owned()),
                        ("latin15".to_owned(), "Western".to_owned()),
                    ],
                    String::new(),
                )]),
            );
            let call_connection = connection.clone();
            let call_handle = handle.clone();
            let caller = std::thread::spawn(move || {
                let reply = zbus::block_on(call_connection.call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(CHOOSER_INTERFACE),
                    "SaveFile",
                    &(call_handle, "org.example.App", "", "Save file", options),
                ))
                .expect("SaveFile call");
                reply
                    .body()
                    .deserialize::<(u32, HashMap<String, OwnedVariant>)>()
                    .expect("SaveFile reply")
            });
            let request = wait_for_request();
            assert_eq!(request["id"], handle.as_str());
            assert_eq!(request["currentName"], "notes.txt");
            assert!(respond(
                handle.as_str(),
                r#"{"paths":["/tmp/saved.txt"],"choices":[["encoding","latin15"]]}"#,
            ));
            let (response, results) = caller.join().expect("caller thread");
            assert_eq!(response, 0);
            let uris = Vec::<String>::try_from(Variant::from(
                results
                    .get("uris")
                    .expect("uris")
                    .try_clone()
                    .expect("clone"),
            ))
            .expect("uris decode");
            assert_eq!(uris, ["file:///tmp/saved.txt"]);
            let choices = Vec::<(String, String)>::try_from(Variant::from(
                results
                    .get("choices")
                    .expect("choices")
                    .try_clone()
                    .expect("clone"),
            ))
            .expect("choices decode");
            assert_eq!(
                choices,
                [("encoding".to_owned(), "latin15".to_owned())]
            );
        }
    }
}
