//! Background-worker thread policy.
//!
//! Indexing, folder-size scans, content search and thumbnail decodes run behind
//! the interactive list. On Windows the caller marks each dedicated worker
//! thread once: CPU scheduling priority drops to below normal, EcoQoS
//! execution-speed throttling is requested through `SetThreadInformation`, and
//! I/O issued by that thread's directory walks is tagged low priority.
//!
//! `THREAD_MODE_BACKGROUND_BEGIN` is deliberately not used: on the 1M-row USN
//! sweep it also drops every file I/O the thread issues (including SQLite
//! writes) to very low priority and measured ~70 s -> ~230 s, while
//! below-normal priority + EcoQoS kept the same sweep at ~70 s. On a
//! heterogeneous machine (`GetSystemCpuSetInformation` reports more than one
//! efficiency class) the worker can additionally be pinned to the efficiency
//! cores; that binding stays opt-in via `DAE_BACKGROUND_ECORE=1` until it has
//! been verified on hybrid hardware, because none of the probes ran on one.
//!
//! Every other platform compiles this to a no-op.

use std::cell::Cell;

std::thread_local! {
    static BACKGROUND_WORK: Cell<bool> = const { Cell::new(false) };
}

/// Marks the calling thread as a background worker. Idempotent; safe to call
/// from a scope/pool closure that may run more than once on the same thread.
pub fn begin_background_work() {
    if BACKGROUND_WORK.with(|flag| flag.replace(true)) {
        return;
    }
    #[cfg(windows)]
    apply_windows_background_work();
}

#[cfg(windows)]
pub(crate) fn in_background_work() -> bool {
    BACKGROUND_WORK.with(|flag| flag.get())
}

/// Tags a file/directory handle as low I/O priority when the calling thread is
/// a background worker. Foreground callers are untouched.
#[cfg(windows)]
pub(crate) fn mark_handle_low_io_priority(handle: windows::Win32::Foundation::HANDLE) {
    use windows::Win32::Storage::FileSystem::{
        FILE_IO_PRIORITY_HINT_INFO, FileIoPriorityHintInfo, IoPriorityHintLow,
        SetFileInformationByHandle,
    };

    if !in_background_work() {
        return;
    }
    let info = FILE_IO_PRIORITY_HINT_INFO {
        PriorityHint: IoPriorityHintLow,
    };
    // SAFETY: `handle` is a live file/directory handle and `info` is the
    // correctly-sized input for `FileIoPriorityHintInfo`.
    unsafe {
        let _ = SetFileInformationByHandle(
            handle,
            FileIoPriorityHintInfo,
            (&raw const info).cast(),
            std::mem::size_of::<FILE_IO_PRIORITY_HINT_INFO>() as u32,
        );
    }
}

#[cfg(windows)]
fn apply_windows_background_work() {
    use std::mem::size_of;
    use windows::Win32::System::Threading::{
        GetCurrentThread, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        SetThreadInformation, SetThreadPriority, SetThreadSelectedCpuSets,
        THREAD_PRIORITY_BELOW_NORMAL, ThreadPowerThrottling,
    };

    let thread = unsafe { GetCurrentThread() };
    // SAFETY: the pseudo-handle names the calling thread; the state is the
    // documented input for `ThreadPowerThrottling`.
    unsafe {
        let _ = SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL);
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        };
        let _ = SetThreadInformation(
            thread,
            ThreadPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        if let Some(ids) = background_cpu_sets() {
            let _ = SetThreadSelectedCpuSets(thread, ids);
        }
    }
}

#[cfg(windows)]
fn background_cpu_sets() -> Option<&'static [u32]> {
    use std::sync::LazyLock;

    static SETS: LazyLock<Option<Vec<u32>>> = LazyLock::new(|| {
        if ecore_requested() {
            detect_ecore_sets()
        } else {
            None
        }
    });
    SETS.as_deref()
}

#[cfg(windows)]
fn ecore_requested() -> bool {
    std::env::var_os("DAE_BACKGROUND_ECORE").is_some_and(|value| {
        matches!(
            value.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// The CPU set IDs of the lowest-efficiency-class cores, or `None` on a
/// homogeneous machine (or when the API is unavailable).
#[cfg(windows)]
fn detect_ecore_sets() -> Option<Vec<u32>> {
    use std::mem::size_of;
    use std::ptr;
    use windows::Win32::System::SystemInformation::{
        CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    let process = unsafe { GetCurrentProcess() };
    let mut length = 0u32;
    // SAFETY: the first call with a null buffer and zero length asks for the
    // required size and leaves it in `length`.
    let _ = unsafe { GetSystemCpuSetInformation(None, 0, &mut length, Some(process), None) };
    if length == 0 {
        return None;
    }
    let words = (length as usize).div_ceil(size_of::<u64>());
    let mut buffer = vec![0u64; words];
    let mut returned = 0u32;
    // SAFETY: `buffer` is 8-byte aligned and at least `length` bytes long.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            Some(buffer.as_mut_ptr().cast()),
            length,
            &mut returned,
            Some(process),
            None,
        )
    };
    if !ok.as_bool() {
        return None;
    }
    let byte_len = if returned == 0 {
        words * size_of::<u64>()
    } else {
        (returned as usize).min(words * size_of::<u64>())
    };
    let base = buffer.as_ptr().cast::<u8>();
    let mut offset = 0usize;
    let mut sets: Vec<(u32, u8)> = Vec::new();
    while offset + size_of::<u32>() * 2 <= byte_len {
        // SAFETY: bounds were checked against the returned byte length and
        // the buffer is 8-byte aligned; `read_unaligned` tolerates any size.
        let info =
            unsafe { ptr::read_unaligned(base.add(offset).cast::<SYSTEM_CPU_SET_INFORMATION>()) };
        let size = info.Size as usize;
        if size == 0 || offset + size > byte_len {
            break;
        }
        if info.Type == CpuSetInformation {
            // SAFETY: the CpuSet variant is the only payload for this type.
            let cpu = unsafe { info.Anonymous.CpuSet };
            // Bit 0 of the flag union is `Parked`; a parked core cannot run.
            // Lower EfficiencyClass means more efficient (E-core); equal
            // values on every set mean this machine is homogeneous.
            let parked = unsafe { cpu.Anonymous1.AllFlags } & 1 != 0;
            if !parked {
                sets.push((cpu.Id, cpu.EfficiencyClass));
            }
        }
        offset += size;
    }
    let min = sets.iter().map(|(_, class)| *class).min()?;
    let max = sets.iter().map(|(_, class)| *class).max()?;
    if min == max {
        return None;
    }
    let ids: Vec<u32> = sets
        .into_iter()
        .filter(|(_, class)| *class == min)
        .map(|(id, _)| id)
        .collect();
    (!ids.is_empty()).then_some(ids)
}
