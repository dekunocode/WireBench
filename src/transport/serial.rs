use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use async_channel::Sender;
use serde::{Deserialize, Serialize};
use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};

use super::TransportEvent;

pub const BAUD_RATES: [u32; 11] = [
    1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600,
];
pub const DATA_BITS_OPTIONS: [u8; 4] = [5, 6, 7, 8];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SerialParity {
    #[default]
    None,
    Odd,
    Even,
}

impl SerialParity {
    pub const ALL: [Self; 3] = [Self::None, Self::Odd, Self::Even];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Odd => "Odd",
            Self::Even => "Even",
        }
    }

    fn to_serialport(self) -> Parity {
        match self {
            Self::None => Parity::None,
            Self::Odd => Parity::Odd,
            Self::Even => Parity::Even,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SerialStopBits {
    #[default]
    One,
    Two,
}

impl SerialStopBits {
    pub const ALL: [Self; 2] = [Self::One, Self::Two];

    pub fn label(self) -> &'static str {
        match self {
            Self::One => "1",
            Self::Two => "2",
        }
    }

    fn to_serialport(self) -> StopBits {
        match self {
            Self::One => StopBits::One,
            Self::Two => StopBits::Two,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SerialFlowControl {
    #[default]
    None,
    Software,
    Hardware,
}

impl SerialFlowControl {
    pub const ALL: [Self; 3] = [Self::None, Self::Software, Self::Hardware];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Software => "XON/XOFF",
            Self::Hardware => "RTS/CTS",
        }
    }

    fn to_serialport(self) -> FlowControl {
        match self {
            Self::None => FlowControl::None,
            Self::Software => FlowControl::Software,
            Self::Hardware => FlowControl::Hardware,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SerialPortEntry {
    pub port_name: String,
    pub display_name: String,
}

#[derive(Debug, Clone)]
pub struct SerialConfig {
    pub port_name: String,
    pub baud_rate: u32,
    pub parity: SerialParity,
    pub data_bits: u8,
    pub stop_bits: SerialStopBits,
    pub flow_control: SerialFlowControl,
    pub dtr_enable: bool,
    pub rts_enable: bool,
}

pub fn list_serial_ports() -> Vec<SerialPortEntry> {
    let friendly_map = query_windows_com_friendly_names();
    let mut ports: Vec<SerialPortEntry> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|info| {
            let key = info.port_name.to_ascii_uppercase();
            let usb_product = match info.port_type {
                serialport::SerialPortType::UsbPort(usb) => usb.product,
                _ => None,
            };
            let desc = friendly_map.get(&key).cloned().or(usb_product);
            let display_name = match desc {
                Some(d) if !d.is_empty() => format!("{} — {}", info.port_name, d),
                _ => info.port_name.clone(),
            };
            SerialPortEntry {
                port_name: info.port_name,
                display_name,
            }
        })
        .collect();

    ports.sort_by(|a, b| {
        port_sort_key(&a.port_name)
            .cmp(&port_sort_key(&b.port_name))
            .then_with(|| a.port_name.cmp(&b.port_name))
    });
    ports
}

fn port_sort_key(port_name: &str) -> u32 {
    let digits: String = port_name
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse::<u32>().unwrap_or(u32::MAX)
}

#[cfg(windows)]
fn query_windows_com_friendly_names() -> HashMap<String, String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_PRESENT, SP_DEVINFO_DATA, SPDRP_FRIENDLYNAME, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
    };
    use windows::core::GUID;

    // GUID_DEVCLASS_PORTS = {4d36e978-e325-11ce-bfc1-08002be10318}
    const GUID_DEVCLASS_PORTS: GUID = GUID::from_u128(0x4d36e978_e325_11ce_bfc1_08002be10318);

    let mut result = HashMap::new();
    let Ok(dev_info) =
        (unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_PORTS), None, None, DIGCF_PRESENT) })
    else {
        return result;
    };

    let mut index = 0u32;
    let mut buf = vec![0u8; 512];
    loop {
        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(dev_info, index, &mut dev_data) }.is_err() {
            break;
        }
        index += 1;

        let mut required = 0u32;
        let ok = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                dev_info,
                &dev_data,
                SPDRP_FRIENDLYNAME,
                None,
                Some(&mut buf),
                Some(&mut required),
            )
        };
        if ok.is_ok() && required >= 2 {
            let u16_len = (required as usize / 2).min(buf.len() / 2);
            let wide: Vec<u16> = buf[..u16_len * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .take_while(|&w| w != 0)
                .collect();
            let caption = String::from_utf16_lossy(&wide);
            if let Some((com, label)) = parse_friendly_com_caption(&caption) {
                result.insert(com, label);
            }
        }
    }

    let _ = unsafe { SetupDiDestroyDeviceInfoList(dev_info) };
    result
}

#[cfg(not(windows))]
fn query_windows_com_friendly_names() -> HashMap<String, String> {
    HashMap::new()
}

fn parse_friendly_com_caption(caption: &str) -> Option<(String, String)> {
    let start = caption.rfind("(COM")?;
    let rest = &caption[start + 1..];
    let end = rest.find(')')?;
    let com = &rest[..end];
    if com.len() > 3 && com[3..].bytes().all(|b| b.is_ascii_digit()) {
        let mut label = String::new();
        label.push_str(caption[..start].trim());
        let trailing = caption[start + 1 + end + 1..].trim();
        if !trailing.is_empty() {
            if !label.is_empty() {
                label.push(' ');
            }
            label.push_str(trailing);
        }
        return Some((com.to_ascii_uppercase(), label));
    }
    None
}

pub struct SerialConnection {
    writer: Arc<Mutex<Box<dyn SerialPort>>>,
    events: Sender<TransportEvent>,
    stop: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
}

impl SerialConnection {
    pub fn open(config: &SerialConfig, events: Sender<TransportEvent>) -> Result<Self, String> {
        if config.port_name.trim().is_empty() {
            return Err("No COM port selected.".into());
        }

        let data_bits = match config.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        };

        let mut port = serialport::new(&config.port_name, config.baud_rate)
            .parity(config.parity.to_serialport())
            .data_bits(data_bits)
            .stop_bits(config.stop_bits.to_serialport())
            .flow_control(config.flow_control.to_serialport())
            .timeout(Duration::from_millis(80))
            .open()
            .map_err(|e| format!("Failed to open {}: {e}", config.port_name))?;

        let _ = port.write_data_terminal_ready(config.dtr_enable);
        if config.flow_control != SerialFlowControl::Hardware {
            let _ = port.write_request_to_send(config.rts_enable);
        }

        let mut reader = port
            .try_clone()
            .map_err(|e| format!("Failed to clone serial handle: {e}"))?;
        let writer = Arc::new(Mutex::new(port));
        let events_close = events.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_reader = Arc::clone(&stop);
        let port_label = config.port_name.clone();

        let reader_thread = std::thread::Builder::new()
            .name(format!("serial-rx-{port_label}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop_reader.load(Ordering::Relaxed) {
                    match reader.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            if events.send_blocking(TransportEvent::Data(buf[..n].to_vec())).is_err()
                            {
                                break;
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                            ) => {}
                        Err(e) => {
                            if !stop_reader.load(Ordering::Relaxed) {
                                let _ = events.send_blocking(TransportEvent::Error(format!(
                                    "Serial read error on {port_label}: {e}"
                                )));
                                let _ = events.send_blocking(TransportEvent::Disconnected(format!(
                                    "Disconnected from {port_label}"
                                )));
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn serial reader: {e}"))?;

        Ok(Self {
            writer,
            events: events_close,
            stop,
            reader_thread: Some(reader_thread),
        })
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, String> {
        let mut port = self
            .writer
            .lock()
            .map_err(|_| "Serial port lock poisoned".to_string())?;
        port.write_all(data)
            .map_err(|e| format!("Serial write failed: {e}"))?;
        let _ = port.flush();
        Ok(data.len())
    }

    pub fn set_dtr(&self, enabled: bool) -> Result<(), String> {
        let mut port = self
            .writer
            .lock()
            .map_err(|_| "Serial port lock poisoned".to_string())?;
        port.write_data_terminal_ready(enabled)
            .map_err(|e| format!("Failed to set DTR: {e}"))
    }

    pub fn set_rts(&self, enabled: bool) -> Result<(), String> {
        let mut port = self
            .writer
            .lock()
            .map_err(|_| "Serial port lock poisoned".to_string())?;
        port.write_request_to_send(enabled)
            .map_err(|e| format!("Failed to set RTS: {e}"))
    }

    pub fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.events.close();
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SerialConnection {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_friendly_com_caption() {
        assert_eq!(
            parse_friendly_com_caption("USB Serial Port (COM12)"),
            Some(("COM12".into(), "USB Serial Port".into()))
        );
        assert_eq!(
            parse_friendly_com_caption("Silicon Labs CP210x USB to UART Bridge (COM3)"),
            Some((
                "COM3".into(),
                "Silicon Labs CP210x USB to UART Bridge".into()
            ))
        );
        assert_eq!(parse_friendly_com_caption("Generic Device"), None);
    }

    #[test]
    fn port_sort_orders_numerically() {
        let mut names = vec!["COM10", "COM2", "COM1", "COM20"];
        names.sort_by_key(|n| port_sort_key(n));
        assert_eq!(names, vec!["COM1", "COM2", "COM10", "COM20"]);
    }
}
