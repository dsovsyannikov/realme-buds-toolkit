//! Serial port enumeration with Bluetooth SPP detection.
//!
//! The `serialport` crate returns plain COM names on Windows ("COM4"); the
//! Device Manager friendly name ("Standard Serial over Bluetooth link (COM4)")
//! is fetched here via the device setup API so BT SPP ports can be
//! auto-suggested (the brief's "name contains 'Serial over Bluetooth'" rule).

use std::collections::HashMap;

use serialport::{available_ports, SerialPortType};

pub struct PortEntry {
    /// Value to open: "COM4" on Windows, "/dev/rfcomm0" on Linux.
    pub port: String,
    /// Friendly display name.
    pub display: String,
    pub bluetooth: bool,
}

/// All serial ports, BT SPP ports first, then alphabetical by port name.
pub fn list_ports() -> Vec<PortEntry> {
    let mut ports: Vec<PortEntry> = match available_ports() {
        Ok(list) => list
            .into_iter()
            .map(|p| PortEntry {
                port: p.port_name.clone(),
                display: p.port_name,
                bluetooth: matches!(p.port_type, SerialPortType::BluetoothPort),
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    #[cfg(windows)]
    enrich_friendly_names(&mut ports);
    ports.sort_by(|a, b| {
        b.bluetooth
            .cmp(&a.bluetooth)
            .then_with(|| a.port.to_lowercase().cmp(&b.port.to_lowercase()))
    });
    ports
}

#[cfg(windows)]
fn enrich_friendly_names(ports: &mut [PortEntry]) {
    let map = friendly_names_windows();
    for p in ports.iter_mut() {
        if let Some(f) = map.get(&p.port) {
            p.display = f.clone();
            let fl = f.to_lowercase();
            if fl.contains("serial over bluetooth") || fl.contains("bluetooth") {
                p.bluetooth = true;
            }
        }
    }
}

#[cfg(windows)]
fn wstr(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn utf16_to_string(v: &[u16]) -> String {
    String::from_utf16_lossy(v).trim_end_matches('\0').to_string()
}

#[cfg(windows)]
fn utf16_buf_to_string(buf: &[u8], byte_len: usize) -> String {
    if byte_len % 2 != 0 || byte_len / 2 * 2 > buf.len() {
        return String::new();
    }
    let n = byte_len / 2;
    // SAFETY: buf is a local zeroed buffer of at least byte_len bytes; the
    // slice stays within it and lives as long as the returned String.
    let v = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u16, n) };
    utf16_to_string(v)
}

/// COM name -> Device Manager friendly name, via the "Ports" device class.
#[cfg(windows)]
fn friendly_names_windows() -> HashMap<String, String> {
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiClassGuidsFromNameW, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
        SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey,
        DIREG_DEV, DIGCF_PRESENT, SPDRP_FRIENDLYNAME, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegQueryValueExW, KEY_READ};

    let mut map = HashMap::new();
    // SAFETY: all pointers are local, valid for the duration of each call;
    // buffers are sized and zeroed; handles are checked before use and closed.
    unsafe {
        let class = wstr("Ports");
        let mut guids = [GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] }; 4];
        let mut required = 0u32;
        if SetupDiClassGuidsFromNameW(class.as_ptr(), guids.as_mut_ptr(), 4, &mut required) == 0
            || required == 0
        {
            return map;
        }
        let n = (required as usize).min(guids.len());
        for gi in 0..n {
            let hdi = SetupDiGetClassDevsW(
                &guids[gi],
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT,
            );
            if hdi == -1 {
                continue;
            }
            let mut idx = 0u32;
            loop {
                let mut di = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                    ClassGuid: guids[gi],
                    DevInst: 0,
                    Reserved: 0,
                };
                if SetupDiEnumDeviceInfo(hdi, idx, &mut di) == 0 {
                    break;
                }
                idx += 1;
                // friendly name (REG_SZ, UTF-16, null-terminated)
                let mut buf = [0u8; 1024];
                let mut rtype = 0u32;
                if SetupDiGetDeviceRegistryPropertyW(
                    hdi,
                    &di,
                    SPDRP_FRIENDLYNAME,
                    &mut rtype,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    std::ptr::null_mut(),
                ) != 0
                {
                    // decode the whole buffer; trailing NUL padding is trimmed
                    let friendly = utf16_buf_to_string(&buf, buf.len());
                    // COM port name from the device's own registry key
                    let hkey = SetupDiOpenDevRegKey(hdi, &di, 1, 0, DIREG_DEV, KEY_READ);
                    if !hkey.is_null() {
                        let mut com = [0u16; 64];
                        let mut len = (com.len() * 2) as u32;
                        let mut vt = 0u32;
                        let name = wstr("PortName");
                        if RegQueryValueExW(
                            hkey,
                            name.as_ptr(),
                            std::ptr::null(),
                            &mut vt,
                            com.as_mut_ptr() as *mut u8,
                            &mut len,
                        ) == 0
                        {
                            let chars = (len as usize / 2).min(com.len());
                            let com_name = utf16_to_string(&com[..chars]);
                            if !com_name.is_empty() && !friendly.is_empty() {
                                map.insert(com_name, friendly);
                            }
                        }
                        RegCloseKey(hkey);
                    }
                }
            }
            SetupDiDestroyDeviceInfoList(hdi);
        }
    }
    map
}