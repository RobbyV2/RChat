#![cfg(windows)]
//! Win32 calls needed by the CLI. Handles stay borrowed during every
//! check. The caller never supplies a SID, security descriptor or raw pointer.
use std::{
    ffi::{CStr, c_void},
    fs::File,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null_mut,
};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{HANDLE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER,
        Authorization::{
            ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorA,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation, IsValidAcl,
        OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        GetDiskFreeSpaceExW, GetFileInformationByHandle,
    },
    System::{
        Diagnostics::Debug::{GetErrorMode, SEM_NOGPFAULTERRORBOX, SetErrorMode},
        ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags},
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

struct Allocation(*mut c_void);
impl Drop for Allocation {
    fn drop(&mut self) {
        // SAFETY: Only successful Win32 calls returning LocalAlloc storage
        // construct this guard. No reference to that storage escapes it.
        unsafe { LocalFree(self.0) };
    }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn require(allowed: bool) -> io::Result<()> {
    allowed
        .then_some(())
        .ok_or(io::ErrorKind::PermissionDenied.into())
}

// SAFETY: sid must point at a SID in a live token or security descriptor.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    require(!sid.is_null())?;
    let mut text = null_mut();
    // SAFETY: sid is valid by contract. A successful conversion allocates an
    // ASCII NUL-terminated SID string which is copied before LocalFree.
    unsafe {
        check(ConvertSidToStringSidA(sid, &mut text))?;
        let _storage = Allocation(text.cast());
        Ok(CStr::from_ptr(text.cast()).to_string_lossy().into_owned())
    }
}

fn user(process: HANDLE) -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: process is either the current process or a live OwnedHandle.
    // OpenProcessToken transfers one real handle on success.
    let token = unsafe {
        check(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        OwnedHandle::from_raw_handle(token)
    };
    // TokenUser writes a TOKEN_USER followed by the SID to which it points.
    // Keep both aligned and stationary until the SID has been copied.
    #[repr(C)]
    struct Buffer {
        header: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut buffer = Buffer {
        header: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut used = 0;
    // SAFETY: the output length describes the complete writable buffer.
    unsafe {
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut buffer).cast(),
            size_of::<Buffer>() as u32,
            &mut used,
        ))?;
        sid_text(buffer.header.User.Sid)
    }
}

pub fn current_sid() -> io::Result<String> {
    // SAFETY: GetCurrentProcess has no preconditions. Its pseudo-handle is borrowed.
    user(unsafe { GetCurrentProcess() })
}

fn same_user(pid: u32) -> io::Result<()> {
    require(pid != 0)?;
    // SAFETY: OpenProcess returns null on failure or one owned handle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this is the sole owner of the newly opened process handle.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    require(user(process.as_raw_handle())? == current_sid()?)
}

pub fn check_client(pipe: &NamedPipeServer) -> io::Result<()> {
    let mut pid = 0;
    // SAFETY: pipe is a live server end and pid is writable.
    check(unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) })?;
    same_user(pid)
}

pub fn check_server(pipe: &NamedPipeClient, expected_pid: u32) -> io::Result<()> {
    let mut pid = 0;
    // SAFETY: pipe is a live client end and pid is writable.
    check(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) })?;
    require(pid == expected_pid)?;
    same_user(pid)
}

/// Protect each instance at creation, before any client can connect.
pub fn create_pipe(address: &Path, first: bool) -> io::Result<NamedPipeServer> {
    // Protected DACL, one allow ACE for the current token user only.
    let sddl = format!("D:P(A;;GA;;;{})\0", current_sid()?);
    let mut descriptor = null_mut();
    // SAFETY: sddl is ASCII and NUL-terminated. The descriptor and its
    // SECURITY_ATTRIBUTES live through the synchronous CreateNamedPipe call.
    unsafe {
        check(ConvertStringSecurityDescriptorToSecurityDescriptorA(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ))?;
        let _storage = Allocation(descriptor);
        let mut security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(address, (&raw mut security).cast())
    }
}

/// Check the open object, including the ACL that a newly created file actually
/// inherited. Only the current user, LocalSystem and Administrators may read it.
pub fn check_private(file: &File, directory: bool) -> io::Result<()> {
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is borrowed throughout and info is a valid output.
    check(unsafe { GetFileInformationByHandle(handle, &mut info) })?;
    require(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory
            && (directory || info.nNumberOfLinks == 1),
    )?;
    let user = current_sid()?;
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: all requested outputs have writable storage. Owner and ACL are
    // borrowed from the returned descriptor until the guard releases it.
    let error = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let _storage = Allocation(descriptor);
    // SAFETY: after validating the ACL, GetAce returns an entry in this
    // descriptor. Only a standard allow ACE has its SidStart interpreted.
    unsafe {
        require(sid_text(owner)? == user && !acl.is_null() && IsValidAcl(acl) != 0)?;
        for index in 0..(*acl).AceCount {
            let mut entry = null_mut();
            check(GetAce(acl, u32::from(index), &mut entry))?;
            let header = *entry.cast::<ACE_HEADER>();
            match u32::from(header.AceType) {
                ACCESS_DENIED_ACE_TYPE => continue,
                ACCESS_ALLOWED_ACE_TYPE => {
                    // A SID starts with an 8-byte header, including its
                    // sub-authority count, followed by that many DWORDs.
                    let offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
                    let available = usize::from(header.AceSize).saturating_sub(offset);
                    require(available >= 8)?;
                    let sid = entry.cast::<u8>().add(offset);
                    require(available >= 8 + 4 * usize::from(*sid.add(1)))?;
                    let principal = sid_text(sid.cast())?;
                    require(
                        principal == user
                            || matches!(principal.as_str(), "S-1-5-18" | "S-1-5-32-544"),
                    )?;
                }
                _ => return Err(io::ErrorKind::PermissionDenied.into()),
            }
        }
    }
    Ok(())
}

/// Space available to the current account, including any volume quota.
pub fn free_bytes(directory: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;

    // Rust returns an extended-length Windows path here, including the
    // verbatim prefix needed by the raw Win32 call for long directory names.
    let mut path: Vec<_> = directory
        .canonicalize()?
        .as_os_str()
        .encode_wide()
        .collect();
    if path.is_empty() || path.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    path.push(0);
    let mut available = 0;
    // SAFETY: path is NUL-terminated and lives through the call. The first
    // output points to a u64 and the unused outputs are optional.
    check(unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, null_mut(), null_mut()) })?;
    Ok(available)
}

pub fn restrict_crash_reports() -> io::Result<()> {
    // SAFETY: only the current process is affected. Never change a persistent
    // Windows Error Reporting policy or the machine-wide exclusion list.
    let hr = unsafe {
        SetErrorMode(GetErrorMode() | SEM_NOGPFAULTERRORBOX);
        WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP)
    };
    if hr < 0 {
        return Err(io::Error::from_raw_os_error(hr));
    }
    Ok(())
}

pub fn resident_kib() -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: counters is the indicated size and the process handle is borrowed.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some(counters.WorkingSetSize as u64 / 1024)
}
