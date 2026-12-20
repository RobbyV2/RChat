//! WebView2 cannot supply per-launch proxy credentials. Admit a loopback
//! connection only when its client socket belongs to this app or one of this
//! app's WebView2 processes. Rejections never fall back to an open proxy.
use std::{collections::HashMap, net::SocketAddr, process};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, INVALID_HANDLE_VALUE},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP_STATE_ESTAB, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    },
    Networking::WinSock::AF_INET,
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

pub fn webview_peer(client: SocketAddr, proxy: SocketAddr) -> bool {
    owner(client, proxy).is_some_and(|pid| pid == process::id() || is_child(pid))
}

fn owner(client: SocketAddr, proxy: SocketAddr) -> Option<u32> {
    if !client.ip().is_loopback() || client.ip() != proxy.ip() || !client.is_ipv4() {
        return None;
    }
    let mut size = 0u32;
    let mut words = Vec::<u32>::new();
    for _ in 0..3 {
        let ptr = if words.is_empty() {
            std::ptr::null_mut()
        } else {
            words.as_mut_ptr().cast()
        };
        // SAFETY: either a null size query or a writable, u32-aligned buffer of
        // at least size bytes. The API reports the number of bytes required.
        let status = unsafe {
            GetExtendedTcpTable(
                ptr,
                &mut size,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER && size <= 16 * 1024 * 1024 {
            words.resize((size as usize).div_ceil(4), 0);
            continue;
        }
        if status != 0 {
            return None;
        }
        let (&count, body) = words.split_first()?;
        let count = count as usize;
        if count > std::mem::size_of_val(body) / size_of::<MIB_TCPROW_OWNER_PID>() {
            return None;
        }
        // SAFETY: the Windows table stores a u32 count followed by that many
        // records of six u32 values. The buffer and the records share alignment.
        let rows = unsafe {
            std::slice::from_raw_parts(body.as_ptr().cast::<MIB_TCPROW_OWNER_PID>(), count)
        };
        return rows
            .iter()
            .find(|row| {
                row.dwState == MIB_TCP_STATE_ESTAB as u32
                    && row.dwLocalAddr.to_ne_bytes() == [127, 0, 0, 1]
                    && row.dwRemoteAddr.to_ne_bytes() == [127, 0, 0, 1]
                    && u16::from_be(row.dwLocalPort as u16) == client.port()
                    && u16::from_be(row.dwRemotePort as u16) == proxy.port()
            })
            .map(|row| row.dwOwningPid);
    }
    None
}

fn is_child(mut pid: u32) -> bool {
    let mut parents = HashMap::new();
    // SAFETY: the snapshot is checked for failure, passed a correctly sized
    // writable entry for each iteration, and closed once after enumeration.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot, &mut entry);
        while ok != 0 {
            let len = entry
                .szExeFile
                .iter()
                .position(|&x| x == 0)
                .unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..len])
                .eq_ignore_ascii_case("msedgewebview2.exe")
            {
                parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            }
            ok = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    for _ in 0..16 {
        let Some(&parent) = parents.get(&pid) else {
            return false;
        };
        if parent == process::id() {
            return true;
        }
        pid = parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_complete_socket_pair_selects_the_owner() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(proxy).unwrap();
        let (_stream, peer) = listener.accept().unwrap();
        assert_eq!(client.local_addr().unwrap(), peer);
        assert!(webview_peer(peer, proxy));
        assert!(!webview_peer(peer, peer));
    }
}
