//! The platform's own search index, used as an *additional* candidate source
//! for the name search.
//!
//! This module never replaces the recursive walk: the walk keeps cancellation,
//! tag filtering and remote-root rules, and the index only contributes paths
//! that already exist and whose file name matches the query. That split is
//! deliberate — index semantics differ per platform (Windows Search matches
//! content, tracker/baloo match full text), while dae's search box means "the
//! name contains this". The post-filter in `fs::search` enforces that meaning,
//! so a content hit whose name does not match is discarded rather than shown
//! as a result the walk would never have produced.
//!
//! Availability is probed once per process and cached:
//!
//! * **Windows** — `ISearchQueryHelper` + the `Search.CollatorDSO` OLE DB
//!   provider. Both are reachable from an unpackaged Win32 process; an MSIX
//!   build may see a different catalog view, which the probe reports as
//!   unavailable rather than as an empty result.
//! * **Linux** — `tracker3` or `baloosearch` on `PATH`. No daemon of our own:
//!   the desktop index already owns the crawler.
//! * **macOS** — not implemented (no artifact ships).
//!
//! Failure is never an error the user sees: the walk's results are the answer,
//! and the index only ever adds to them. The caller skips this module entirely
//! when dae's own file index already covers every requested root, so the warm
//! path starts no helper process at all.

use std::sync::LazyLock;

use crate::error::FileSystemError;

/// Which index answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    WindowsSearch,
    Tracker3,
    Baloo,
}

impl Backend {
    /// Short name for logs and the "results came from" note.
    pub fn name(self) -> &'static str {
        match self {
            Backend::WindowsSearch => "windows-search",
            Backend::Tracker3 => "tracker3",
            Backend::Baloo => "baloo",
        }
    }
}

/// The index this machine can use, probed once.
pub fn backend() -> Option<Backend> {
    static BACKEND: LazyLock<Option<Backend>> = LazyLock::new(probe);
    *BACKEND
}

fn probe() -> Option<Backend> {
    #[cfg(windows)]
    {
        return windows_search::probe().then_some(Backend::WindowsSearch);
    }
    #[cfg(target_os = "linux")]
    {
        if command_available("tracker3") {
            return Some(Backend::Tracker3);
        }
        if command_available("baloosearch") {
            return Some(Backend::Baloo);
        }
        return None;
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// One indexed path and the metadata the index published with it.
///
/// Windows Search returns `System.Size`, `System.DateModified` and
/// `System.FileAttributes` in the same row, so the merge does not have to
/// stat every candidate again. An index that only names paths — tracker and
/// baloo — leaves the metadata empty and the caller falls back to a stat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexHit {
    pub path: String,
    pub size: Option<u64>,
    /// Modification time in Unix milliseconds.
    pub modified_ms: Option<u64>,
    /// `FILE_ATTRIBUTE_*` bits.
    pub attributes: Option<u32>,
}

impl IndexHit {
    #[cfg(target_os = "linux")]
    fn from_path(path: String) -> Self {
        Self {
            path,
            size: None,
            modified_ms: None,
            attributes: None,
        }
    }
}

/// Paths the index associates with `text`. Blocking; callers already run the
/// search on a blocking thread. An unavailable index or a failed query is an
/// empty contribution, not an error the search has to surface.
///
/// `conditions` is the AQS property filter built by
/// [`crate::fs::search_query::SearchQuery::os_index_conditions`]; backends that
/// cannot push it down ignore it.
pub fn query(text: &str, conditions: &str, limit: usize) -> Vec<IndexHit> {
    #[cfg(test)]
    QUERY_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    match try_query(text, conditions, limit) {
        Ok(hits) => hits,
        Err(error) => {
            log::debug!(target: "dae::search", "index query failed: {error}");
            Vec::new()
        }
    }
}

/// The same query with its failure kept, for diagnostics and tests. Production
/// callers use [`query`], which logs instead of failing the search.
pub fn try_query(
    text: &str,
    conditions: &str,
    limit: usize,
) -> Result<Vec<IndexHit>, FileSystemError> {
    let Some(backend) = backend() else {
        return Ok(Vec::new());
    };
    let answer = match backend {
        #[cfg(windows)]
        Backend::WindowsSearch => windows_search::query(text, conditions, limit),
        #[cfg(target_os = "linux")]
        Backend::Tracker3 => linux_search::run(
            "tracker3",
            &["search", "--limit", &limit.to_string(), text],
            limit,
        )
        .map(|paths| paths.into_iter().map(IndexHit::from_path).collect()),
        #[cfg(target_os = "linux")]
        Backend::Baloo => {
            linux_search::run("baloosearch", &["-l", &limit.to_string(), text], limit)
                .map(|paths| paths.into_iter().map(IndexHit::from_path).collect())
        }
        #[allow(unreachable_patterns)]
        _ => Ok(Vec::new()),
    };
    answer
}

/// Counts production `query` calls in tests, so a search test can prove the
/// covered-root fast path does not spawn a desktop index helper.
#[cfg(test)]
static QUERY_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn query_calls() -> usize {
    QUERY_CALLS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `program` resolves through `PATH`, with the Windows executable
/// extensions tried as well. Spawning it is the caller's decision; this only
/// answers "is it installed".
#[cfg(target_os = "linux")]
fn command_available(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let extensions: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    std::env::split_paths(&path).any(|directory| {
        extensions.iter().any(|extension| {
            let candidate = directory.join(format!("{program}{extension}"));
            candidate.is_file()
        })
    })
}

/// Turns one line of index output into an absolute path.
///
/// tracker prints `file://` URIs, baloo prints paths; both are accepted, and a
/// line that is neither (banners, counts) is ignored. Percent escapes are
/// decoded because tracker escapes spaces and CJK.
#[cfg(any(target_os = "linux", test))]
use std::path::Path;

#[cfg(any(target_os = "linux", test))]
fn line_to_path(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let decoded = match line.strip_prefix("file://") {
        Some(rest) => percent_decode(rest),
        None => line.to_owned(),
    };
    let path = if cfg!(windows) {
        // A `file:///C:/…` URI keeps a leading slash after the authority strip.
        decoded
            .strip_prefix('/')
            .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
            .unwrap_or(&decoded)
            .to_owned()
    } else {
        decoded
    };
    Path::new(&path).is_absolute().then_some(path)
}

/// `%XX` escapes, byte-wise, then UTF-8. Invalid escapes are kept verbatim:
/// the worst case is a path that does not exist, which the caller stats away.
#[cfg(any(windows, target_os = "linux", test))]
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(any(windows, target_os = "linux", test))]
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `file:` URLs from the Search provider to a Win32 path.
///
/// The provider answers `System.ItemUrl` as `file:C:/Users/...` (and sometimes
/// with a `//` authority); `System.ItemPathDisplay` is *not* used because it
/// localises well-known directories ("Users" becomes the display language's
/// word), which no longer names anything on disk.
#[cfg(any(windows, test))]
fn file_url_to_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file:")?;
    let rest = rest
        .strip_prefix("///")
        .or_else(|| rest.strip_prefix("//"))
        .unwrap_or(rest);
    let path = percent_decode(rest);
    (!path.is_empty()).then_some(path)
}

#[cfg(windows)]
mod windows_search {
    use super::*;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree,
    };
    use windows::Win32::System::Search::{
        CSearchManager, DBACCESSOR_ROWDATA, DBBINDING, DBMEMOWNER_CLIENTOWNED, DBPARAMIO_NOTPARAM,
        DBPART_STATUS, DBPART_VALUE, DBSTATUS_S_OK, DBTYPE_VARIANT, HACCESSOR, IAccessor, ICommand,
        ICommandText, IDBCreateCommand, IDBCreateSession, IDBInitialize, IDataInitialize, IRowset,
        ISearchCatalogManager, ISearchManager, ISearchQueryHelper, MSDAINITIALIZE,
    };
    use windows::Win32::System::Variant::{
        PSTF_UTC, VARIANT, VT_BSTR, VT_DECIMAL, VariantClear, VariantToFileTime, VariantToUInt32,
        VariantToUInt64,
    };
    use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR};

    /// `DBGUID_DEFAULT` is not exported by the `windows` crate; the value is
    /// the one `oledb.h` defines.
    const DBGUID_DEFAULT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);

    /// The connection string MSDN documents for the Search provider. The
    /// helper can produce one too, but the documented literal is the same
    /// string and does not need the catalog round trip.
    const CONNECTION: &str =
        "provider=Search.CollatorDSO;EXTENDED PROPERTIES=\"Application=Windows\"";

    /// Initialises COM for this thread, once, and never uninitialises it.
    ///
    /// The previous per-call `CoUninitialize` was a cross-thread landmine: it
    /// tore down the process's MTA while other threads were mid-shell-call —
    /// a name search runs concurrently with icon rendering in the app, and
    /// free-threaded shell handlers live in that apartment, so the teardown
    /// was measured to crash the process (`STATUS_ACCESS_VIOLATION` under the
    /// test suite). `shell_commands` and `windows_image` already follow the
    /// keep-it-for-the-thread's-lifetime rule; the apartment dies with its
    /// (few, reused) blocking threads instead of with each query. A repeat
    /// `CoInitializeEx` on an already-initialised thread is an S_FALSE no-op,
    /// and RPC_E_CHANGED_MODE just means the caller's apartment already fits.
    fn com() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    pub(super) fn probe() -> bool {
        com();
        query_helper().is_ok()
    }

    fn query_helper() -> windows::core::Result<ISearchQueryHelper> {
        unsafe {
            let manager: ISearchManager = CoCreateInstance(
                &CSearchManager,
                None::<&windows::core::IUnknown>,
                CLSCTX_LOCAL_SERVER,
            )?;
            let catalog: ISearchCatalogManager =
                manager.GetCatalog(&HSTRING::from("SystemIndex"))?;
            catalog.GetQueryHelper()
        }
    }

    pub(super) fn query(
        text: &str,
        conditions: &str,
        limit: usize,
    ) -> Result<Vec<IndexHit>, FileSystemError> {
        com();
        let helper = query_helper().map_err(step_error("query helper"))?;
        unsafe {
            helper
                .SetQueryMaxResults(limit as i32)
                .map_err(step_error("max results"))?;
            // The matches are merged back into the walk's results, which need
            // the path; size, modification time and attributes ride along so
            // the merge does not stat every hit again.
            helper
                .SetQuerySelectColumns(&HSTRING::from(
                    "System.ItemUrl,System.Size,System.DateModified,System.FileAttributes",
                ))
                .map_err(step_error("select columns"))?;
            // AQS is the helper's input language, so the structured predicates
            // (extension, size, date) go into the user query itself and the
            // catalog applies them before returning rows.
            let aqs = if conditions.is_empty() {
                text.to_owned()
            } else {
                format!("{text} {conditions}")
            };
            let sql = helper
                .GenerateSQLFromUserQuery(&HSTRING::from(aqs))
                .map_err(step_error("generate sql"))?;
            let sql = take_pwstr(sql);
            let layout = Layout::of(&sql);
            execute_sql(&sql, limit, &layout)
        }
    }

    /// One bound rowset column.
    #[derive(Clone, Copy)]
    enum Field {
        Url,
        Size,
        Modified,
        Attributes,
    }

    /// The VARIANT binding cell: status half and value half, as the provider
    /// writes them.
    #[repr(C)]
    struct Cell {
        status: u32,
        padding: u32,
        value: VARIANT,
    }

    const MAX_COLUMNS: usize = 4;

    /// Where each wanted column sits in the rowset the helper generated.
    ///
    /// The helper owns the SELECT list and always contributes `System.ItemUrl`
    /// — in whatever position it chooses — so ordinals cannot be assumed from
    /// the request order. The generated SQL names them in rowset order; this
    /// reads that order back before binding.
    struct Layout {
        url: usize,
        size: Option<usize>,
        modified: Option<usize>,
        attributes: Option<usize>,
    }

    impl Layout {
        fn of(sql: &str) -> Self {
            let mut layout = Self {
                url: 0,
                size: None,
                modified: None,
                attributes: None,
            };
            for (position, column) in select_columns(sql).iter().enumerate() {
                match column.as_str() {
                    "system.itemurl" => layout.url = position,
                    "system.size" => layout.size = Some(position),
                    "system.datemodified" => layout.modified = Some(position),
                    "system.fileattributes" => layout.attributes = Some(position),
                    _ => {}
                }
            }
            layout
        }
    }

    /// Column names of the generated `SELECT`, in rowset order.
    fn select_columns(sql: &str) -> Vec<String> {
        let Some(start) = sql.to_ascii_uppercase().find("SELECT") else {
            return Vec::new();
        };
        let rest = &sql[start + "SELECT".len()..];
        let Some(end) = rest.to_ascii_uppercase().find(" FROM ") else {
            return Vec::new();
        };
        rest[..end]
            .split(',')
            .filter_map(|column| {
                // The helper prefixes the list with `TOP <n>`; the identifier
                // is either quoted or the last word of the chunk.
                let name = match (column.find('"'), column.rfind('"')) {
                    (Some(first), Some(last)) if last > first => &column[first + 1..last],
                    _ => column.split_whitespace().next_back()?,
                };
                let name = name.trim().to_ascii_lowercase();
                let is_column = !name.is_empty()
                    && name != "top"
                    && !name.chars().all(|character| character.is_ascii_digit());
                is_column.then_some(name)
            })
            .collect()
    }

    /// Runs the generated SELECT through the provider, reading each wanted
    /// column from its rowset ordinal until the rowset ends.
    unsafe fn execute_sql(
        sql: &str,
        limit: usize,
        layout: &Layout,
    ) -> Result<Vec<IndexHit>, FileSystemError> {
        unsafe {
            let data_init: IDataInitialize = CoCreateInstance(
                &MSDAINITIALIZE,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )
            .map_err(step_error("create data initialize"))?;

            let connection = HSTRING::from(CONNECTION);
            let mut source: Option<windows::core::IUnknown> = None;
            data_init
                .GetDataSource(
                    None::<&windows::core::IUnknown>,
                    CLSCTX_INPROC_SERVER.0,
                    PCWSTR(connection.as_ptr()),
                    &IDBInitialize::IID,
                    &mut source,
                )
                .map_err(step_error("get data source"))?;
            let source = source.ok_or_else(|| {
                FileSystemError::Internal("search: the provider returned no session".into())
            })?;

            let initialize: IDBInitialize =
                source.cast().map_err(step_error("cast data source"))?;
            initialize
                .Initialize()
                .map_err(step_error("initialize data source"))?;
            let sessions: IDBCreateSession = initialize
                .cast()
                .map_err(step_error("cast session factory"))?;
            let session = sessions
                .CreateSession(None::<&windows::core::IUnknown>, &IDBCreateCommand::IID)
                .map_err(step_error("create session"))?;
            let commands: IDBCreateCommand = session.cast().map_err(step_error("cast session"))?;
            let command = commands
                .CreateCommand(None::<&windows::core::IUnknown>, &ICommandText::IID)
                .map_err(step_error("create command"))?;
            let command: ICommandText = command.cast().map_err(step_error("cast command"))?;

            let statement = HSTRING::from(sql);
            command
                .SetCommandText(&DBGUID_DEFAULT, &statement)
                .map_err(step_error("set command text"))?;

            let mut rowset: Option<windows::core::IUnknown> = None;
            (&command as &ICommand)
                .Execute(
                    None::<&windows::core::IUnknown>,
                    &IRowset::IID,
                    None,
                    None,
                    Some(&mut rowset),
                )
                .map_err(step_error("execute"))?;
            let rowset: IRowset = rowset
                .ok_or_else(|| {
                    FileSystemError::Internal("search: the query returned no rowset".into())
                })?
                .cast()
                .map_err(step_error("cast rowset"))?;
            let accessor: IAccessor = rowset.cast().map_err(step_error("cast accessor"))?;

            // The provider hands every column back as a VARIANT (column type
            // 0xc), not as its native type, so each binding asks for that and
            // the reader unwraps the union. Binding as WSTR is rejected with
            // `DBBINDSTATUS_BADBINDINFO`.
            #[repr(C)]
            struct Row {
                cells: [Cell; MAX_COLUMNS],
            }

            // Rowset ordinals are 1-based and follow the SELECT list order the
            // helper chose, so bind each wanted column at the ordinal the
            // parsed SQL names.
            let mut fields: Vec<(usize, Field)> = vec![(layout.url, Field::Url)];
            if let Some(position) = layout.size {
                fields.push((position, Field::Size));
            }
            if let Some(position) = layout.modified {
                fields.push((position, Field::Modified));
            }
            if let Some(position) = layout.attributes {
                fields.push((position, Field::Attributes));
            }
            fields.sort_by_key(|(ordinal, _)| *ordinal);

            let cell_bytes = std::mem::size_of::<Cell>();
            let mut bindings = Vec::with_capacity(fields.len());
            for (index, (ordinal, _)) in fields.iter().enumerate() {
                let mut binding = DBBINDING::default();
                binding.iOrdinal = ordinal + 1;
                binding.obStatus = index * cell_bytes;
                binding.obValue = binding.obStatus + 8;
                binding.dwPart = (DBPART_VALUE.0 | DBPART_STATUS.0) as u32;
                binding.dwMemOwner = DBMEMOWNER_CLIENTOWNED.0 as u32;
                binding.eParamIO = DBPARAMIO_NOTPARAM.0 as u32;
                binding.cbMaxLen = std::mem::size_of::<VARIANT>();
                binding.wType = DBTYPE_VARIANT.0 as u16;
                bindings.push(binding);
            }

            let row_bytes = std::mem::size_of::<Row>();
            let mut accessor_handle = HACCESSOR(0);
            let mut bind_status = vec![0u32; fields.len()];
            if let Err(error) = accessor.CreateAccessor(
                DBACCESSOR_ROWDATA.0 as u32,
                bindings.len(),
                bindings.as_ptr(),
                row_bytes,
                &mut accessor_handle,
                Some(bind_status.as_mut_ptr()),
            ) {
                return Err(FileSystemError::Internal(format!(
                    "search index create accessor: {error} (binding status {:?})",
                    bind_status
                )));
            }

            let mut hits = Vec::new();
            let mut row = Row {
                cells: std::array::from_fn(|_| Cell {
                    status: 0,
                    padding: 0,
                    value: VARIANT::default(),
                }),
            };
            while hits.len() < limit {
                let mut obtained = 0usize;
                let mut rows: [*mut usize; 1] = [std::ptr::null_mut()];
                rowset
                    .GetNextRows(0, 1, &mut obtained, &mut rows)
                    .map_err(step_error("next rows"))?;
                if obtained == 0 {
                    break;
                }
                // The provider allocates the handle array and hands back its
                // address; the HROW is the first element. The consumer frees
                // the array (CoTaskMemFree) after releasing the rows.
                let array = rows[0];
                if array.is_null() {
                    break;
                }
                let handle = *array;
                let data = rowset.GetData(handle, accessor_handle, (&mut row as *mut Row).cast());
                let _ = rowset.ReleaseRows(
                    1,
                    &handle,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                CoTaskMemFree(Some(array.cast()));
                if let Err(error) = data {
                    log::debug!(target: "dae::search", "row read failed: {error}");
                    continue;
                }
                let mut url = String::new();
                let mut size = None;
                let mut modified_ms = None;
                let mut attributes = None;
                for (index, (_, field)) in fields.iter().enumerate() {
                    let cell = &mut row.cells[index];
                    if cell.status == DBSTATUS_S_OK.0 as u32 {
                        match field {
                            Field::Url => url = cell_url(cell).unwrap_or_default(),
                            Field::Size => size = cell_u64(cell),
                            Field::Modified => modified_ms = cell_filetime_ms(cell),
                            Field::Attributes => attributes = cell_u32(cell),
                        }
                        let _ = VariantClear(&mut cell.value as *mut VARIANT);
                    }
                }

                // The provider publishes the URL as a BSTR; anything else is
                // not a path and contributes nothing. `ItemPathDisplay` is
                // deliberately not used: it localises "Users" and friends,
                // which no longer names a file on disk.
                let path = file_url_to_path(&url).unwrap_or_default();
                if !path.is_empty() {
                    hits.push(IndexHit {
                        path,
                        size,
                        modified_ms,
                        attributes,
                    });
                }
            }
            Ok(hits)
        }
    }

    fn cell_url(cell: &Cell) -> Option<String> {
        if cell.status != DBSTATUS_S_OK.0 as u32 {
            return None;
        }
        let variant = &cell.value;
        // SAFETY: the variant's own tag decides which union member is read.
        unsafe {
            match variant.Anonymous.Anonymous.vt {
                VT_BSTR => Some(
                    (*variant.Anonymous.Anonymous.Anonymous.bstrVal)
                        .display()
                        .to_string(),
                ),
                _ => None,
            }
        }
    }

    /// A numeric column, whatever VARIANT type the provider chose: `System.Size`
    /// arrives as a DECIMAL in the version this ships against, and other
    /// catalogs may answer I8 or a string.
    fn cell_u64(cell: &Cell) -> Option<u64> {
        if cell.status != DBSTATUS_S_OK.0 as u32 {
            return None;
        }
        // SAFETY: the variant is initialised and is borrowed for the call.
        let variant = &cell.value;
        if let Ok(value) = unsafe { VariantToUInt64(variant) } {
            return Some(value);
        }
        // The Search provider answers `System.Size` as a DECIMAL, which
        // `VariantToUInt64` refuses. The 96-bit value is split into `Lo64` and
        // `Hi32` with a decimal scale in `signscale`.
        unsafe {
            if variant.Anonymous.Anonymous.vt != VT_DECIMAL {
                return None;
            }
            let decimal = &variant.Anonymous.decVal;
            let signscale = decimal.Anonymous1.signscale;
            if signscale & 0x8000 != 0 || decimal.Hi32 != 0 {
                return None;
            }
            let mut value = decimal.Anonymous2.Lo64;
            for _ in 0..(signscale & 0x7f) {
                value /= 10;
            }
            Some(value)
        }
    }

    fn cell_u32(cell: &Cell) -> Option<u32> {
        if cell.status != DBSTATUS_S_OK.0 as u32 {
            return None;
        }
        // SAFETY: the variant is initialised and is borrowed for the call.
        unsafe { VariantToUInt32(&cell.value).ok() }
    }

    /// `System.DateModified` arrives as a date-typed VARIANT in the version
    /// this ships against; `VariantToFileTime` also accepts the FILETIME form
    /// and converts either to 100 ns ticks.
    fn cell_filetime_ms(cell: &Cell) -> Option<u64> {
        if cell.status != DBSTATUS_S_OK.0 as u32 {
            return None;
        }
        // SAFETY: the variant is initialised and is borrowed for the call.
        let filetime = unsafe { VariantToFileTime(&cell.value, PSTF_UTC) }.ok()?;
        let ticks = (filetime.dwHighDateTime as u64) << 32 | filetime.dwLowDateTime as u64;
        Some(filetime_to_unix_ms(ticks))
    }

    /// 100 ns ticks between 1601-01-01 and 1970-01-01.
    const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

    fn filetime_to_unix_ms(filetime: u64) -> u64 {
        filetime
            .saturating_sub(FILETIME_UNIX_EPOCH)
            .checked_div(10_000)
            .unwrap_or(0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_helper_select_order_instead_of_assuming_it() {
            let sql = r#"SELECT TOP 100 "System.ItemUrl", "System.Size", "System.DateModified", "System.FileAttributes" FROM "SystemIndex" WHERE CONTAINS(*, 'x')"#;
            assert_eq!(
                select_columns(sql),
                vec![
                    "system.itemurl",
                    "system.size",
                    "system.datemodified",
                    "system.fileattributes",
                ]
            );

            // The helper always contributes `System.ItemUrl` itself; where it
            // lands is its choice, so ordinals are read back, never assumed.
            let appended = r#"SELECT TOP 20 "System.Size", "System.ItemUrl" FROM "SystemIndex""#;
            assert_eq!(
                select_columns(appended),
                vec!["system.size", "system.itemurl"]
            );
        }
    }

    /// Copies a `PWSTR` the provider allocated with `CoTaskMemAlloc` and frees
    /// it, so the caller never holds a COM-lifetime pointer.
    unsafe fn take_pwstr(value: PWSTR) -> String {
        unsafe {
            let text = value.to_string().unwrap_or_default();
            CoTaskMemFree(Some(value.0 as *const _));
            text
        }
    }

    fn step_error(step: &'static str) -> impl Fn(windows::core::Error) -> FileSystemError {
        move |error| FileSystemError::Internal(format!("search index {step}: {error}"))
    }
}

#[cfg(target_os = "linux")]
mod linux_search {
    use super::*;
    use std::process::Command;

    /// Runs the desktop index's CLI and keeps its path-like lines. A missing
    /// binary or a non-zero exit yields an empty contribution.
    pub(super) fn run(
        program: &str,
        args: &[&str],
        limit: usize,
    ) -> Result<Vec<String>, FileSystemError> {
        let output = Command::new(program).args(args).output()?;
        if !output.status.success() {
            return Err(FileSystemError::Io(format!(
                "{program} exited with {}",
                output.status
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut paths: Vec<String> = stdout
            .lines()
            .filter_map(line_to_path)
            .take(limit)
            .collect();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn a_file_uri_becomes_a_path() {
        let path = line_to_path("file:///home/me/a%20note.txt").expect("a URI is a hit");
        assert!(path.ends_with("home/me/a note.txt"), "{path}");
    }

    #[test]
    fn a_plain_path_is_accepted() {
        let path = if cfg!(windows) {
            "C:\\Users\\me\\a note.txt"
        } else {
            "/home/me/a note.txt"
        };
        assert_eq!(line_to_path(path).as_deref(), Some(path));
    }

    #[test]
    fn a_windows_uri_loses_its_uri_slash() {
        if !cfg!(windows) {
            return;
        }
        let path = line_to_path("file:///C:/Users/me/a.txt").expect("a URI is a hit");
        assert_eq!(path, "C:/Users/me/a.txt");
    }

    #[test]
    fn search_urls_become_windows_paths() {
        assert_eq!(
            file_url_to_path("file:C:/Users/me/a.txt").as_deref(),
            Some("C:/Users/me/a.txt")
        );
        assert_eq!(
            file_url_to_path("file:///C:/Users/me/a%20b.txt").as_deref(),
            Some("C:/Users/me/a b.txt")
        );
        assert_eq!(file_url_to_path("https://example.com"), None);
    }

    #[test]
    fn percent_escapes_decode_cjk() {
        let decoded = percent_decode("%E9%87%8D%E8%A6%81.txt");
        assert_eq!(decoded, "重要.txt");
    }

    #[test]
    fn banners_and_relative_lines_are_ignored() {
        assert_eq!(line_to_path("Results 3:"), None);
        assert_eq!(line_to_path("relative/path.txt"), None);
        assert_eq!(line_to_path(""), None);
    }
}
