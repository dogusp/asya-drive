//! The calls of `cldapi.dll`, found while the program runs: Windows before 10, version 1709 has none, and a program that names
//! it in its list of libraries does not even start there.
#![allow(
    unsafe_code,
    reason = "a library is loaded, and its calls are found by their names"
)]

use std::{ffi::c_void, io, mem, ptr, sync::OnceLock};

use windows_sys::{
    Win32::{
        Foundation::{HANDLE, RtlNtStatusToDosError},
        Storage::CloudFilters::{
            CF_CALLBACK_REGISTRATION, CF_CONNECT_FLAGS, CF_CONNECTION_KEY, CF_CONVERT_FLAGS,
            CF_CREATE_FLAGS, CF_DEHYDRATE_FLAGS, CF_FILE_RANGE, CF_FS_METADATA, CF_HYDRATE_FLAGS,
            CF_IN_SYNC_STATE, CF_OPERATION_INFO, CF_OPERATION_PARAMETERS, CF_PIN_STATE,
            CF_PLACEHOLDER_CREATE_INFO, CF_PLACEHOLDER_INFO_CLASS, CF_REGISTER_FLAGS,
            CF_REVERT_FLAGS, CF_SET_IN_SYNC_FLAGS, CF_SET_PIN_FLAGS, CF_SYNC_POLICIES,
            CF_SYNC_REGISTRATION, CF_SYNC_ROOT_INFO_CLASS, CF_UPDATE_FLAGS,
        },
        System::{
            IO::OVERLAPPED,
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    },
    core::{HRESULT, PCWSTR, w},
};

/// The calls with their types, as `windows-sys` declares them.
macro_rules! calls {
    ($($field:ident: $name:literal, ($($argument:ty),* $(,)?);)*) => {
        /// The calls. All of them are there since Windows 10, version 1709.
        pub(super) struct Api {
            $(pub(super) $field: unsafe extern "system" fn($($argument),*) -> HRESULT,)*
        }

        impl Api {
            fn load() -> Option<Self> {
                // SAFETY: a name with its end, and Windows' own folder is the only one that is searched. The library is never
                // let go, so what is found in it stays.
                let library = unsafe {
                    LoadLibraryExW(w!("cldapi.dll"), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32)
                };
                if library.is_null() {
                    return None;
                }
                Some(Self {
                    $($field: {
                        // SAFETY: the library is loaded, and the name has its end.
                        let found = unsafe {
                            GetProcAddress(library, concat!($name, "\0").as_ptr())
                        }?;
                        // SAFETY: the call of this name has these arguments and answers with an `HRESULT` (`cfapi.h`).
                        unsafe {
                            mem::transmute::<
                                unsafe extern "system" fn() -> isize,
                                unsafe extern "system" fn($($argument),*) -> HRESULT,
                            >(found)
                        }
                    },)*
                })
            }
        }
    };
}

calls! {
    connect: "CfConnectSyncRoot", (
        PCWSTR,
        *const CF_CALLBACK_REGISTRATION,
        *const c_void,
        CF_CONNECT_FLAGS,
        *mut CF_CONNECTION_KEY,
    );
    convert: "CfConvertToPlaceholder", (
        HANDLE,
        *const c_void,
        u32,
        CF_CONVERT_FLAGS,
        *mut i64,
        *mut OVERLAPPED,
    );
    create: "CfCreatePlaceholders", (
        PCWSTR,
        *mut CF_PLACEHOLDER_CREATE_INFO,
        u32,
        CF_CREATE_FLAGS,
        *mut u32,
    );
    dehydrate: "CfDehydratePlaceholder", (HANDLE, i64, i64, CF_DEHYDRATE_FLAGS, *mut OVERLAPPED);
    disconnect: "CfDisconnectSyncRoot", (CF_CONNECTION_KEY);
    execute: "CfExecute", (*const CF_OPERATION_INFO, *mut CF_OPERATION_PARAMETERS);
    hydrate: "CfHydratePlaceholder", (HANDLE, i64, i64, CF_HYDRATE_FLAGS, *mut OVERLAPPED);
    info: "CfGetPlaceholderInfo", (
        HANDLE,
        CF_PLACEHOLDER_INFO_CLASS,
        *mut c_void,
        u32,
        *mut u32,
    );
    progress: "CfReportProviderProgress", (CF_CONNECTION_KEY, i64, i64, i64);
    register: "CfRegisterSyncRoot", (
        PCWSTR,
        *const CF_SYNC_REGISTRATION,
        *const CF_SYNC_POLICIES,
        CF_REGISTER_FLAGS,
    );
    revert: "CfRevertPlaceholder", (HANDLE, CF_REVERT_FLAGS, *mut OVERLAPPED);
    root_info: "CfGetSyncRootInfoByPath", (
        PCWSTR,
        CF_SYNC_ROOT_INFO_CLASS,
        *mut c_void,
        u32,
        *mut u32,
    );
    set_in_sync: "CfSetInSyncState", (
        HANDLE,
        CF_IN_SYNC_STATE,
        CF_SET_IN_SYNC_FLAGS,
        *mut i64,
    );
    set_pin: "CfSetPinState", (HANDLE, CF_PIN_STATE, CF_SET_PIN_FLAGS, *mut OVERLAPPED);
    unregister: "CfUnregisterSyncRoot", (PCWSTR);
    update: "CfUpdatePlaceholder", (
        HANDLE,
        *const CF_FS_METADATA,
        *const c_void,
        u32,
        *const CF_FILE_RANGE,
        u32,
        CF_UPDATE_FLAGS,
        *mut i64,
        *mut OVERLAPPED,
    );
}

/// The calls, or `Unsupported` where this Windows has none.
pub(super) fn api() -> io::Result<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(Api::load)
        .as_ref()
        .ok_or_else(|| io::ErrorKind::Unsupported.into())
}

/// `FACILITY_NT_BIT`: the rest is a status of the kernel.
const OF_THE_KERNEL: u32 = 0x1000_0000;
/// `FACILITY_WIN32` with the bit of an error.
const OF_WINDOWS: u32 = 0x8007_0000;

/// Turns what these calls answer into an error with Windows' ordinary number.
pub(super) fn check(answer: HRESULT) -> io::Result<()> {
    if answer >= 0 {
        return Ok(());
    }
    let answer = answer.cast_unsigned();
    let code = if answer & 0xFFFF_0000 == OF_WINDOWS {
        answer & 0xFFFF
    } else if answer & OF_THE_KERNEL != 0 {
        // SAFETY: it only looks the number up.
        unsafe { RtlNtStatusToDosError((answer & !OF_THE_KERNEL).cast_signed()) }
    } else {
        return Err(io::Error::other(format!("Windows answered {answer:#010x}")));
    };
    Err(io::Error::from_raw_os_error(code.cast_signed()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_an_error_with_windows_number() {
        assert!(check(0).is_ok());
        assert!(check(1).is_ok());
        // HRESULT_FROM_WIN32(ERROR_CLOUD_FILE_NOT_IN_SYNC), as the trial saw it
        let error = check(0x8007_0179_u32.cast_signed()).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(377));
        // HRESULT_FROM_NT(STATUS_CLOUD_FILE_NOT_IN_SYNC)
        let error = check(0xD000_CF08_u32.cast_signed()).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(377));
        // E_FAIL
        let error = check(0x8000_4005_u32.cast_signed()).unwrap_err();
        assert_eq!(error.raw_os_error(), None);
        assert!(error.to_string().contains("0x80004005"));
    }

    #[test]
    fn this_windows_has_all_of_them() {
        assert!(api().is_ok());
    }
}
