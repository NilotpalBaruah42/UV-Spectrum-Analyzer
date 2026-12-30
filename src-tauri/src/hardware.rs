//! Arduino serial line parser, port discovery, connection tester, and background reader thread.

use chrono::Local;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serialport::{SerialPortType, UsbPortInfo};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const ADC_KEYS: [&str; 9] = [
    "adc",
    "a0",
    "raw",
    "analog",
    "analogread",
    "value",
    "reading",
    "sensor",
    "counts",
];

pub const ARDUINO_VIDS: [u16; 5] = [0x2341, 0x2A03, 0x1A86, 0x0403, 0x10C4];
pub const STANDARD_BAUDS: [u32; 9] = [9600, 19200, 38400, 57600, 115200, 230400, 250000, 500000, 1000000];

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedReading {
    pub adc: i32,
    pub voltage: f64,
    pub voltage_reported: bool,
}

pub fn adc_to_voltage(adc: f64, vref: f64, adc_max: u32) -> f64 {
    adc / adc_max as f64 * vref
}

/// Accepts one measurement per line:
///   `612`, `2.99`, `612,2.99`, `612 2.99`, `ADC: 612, Voltage: 2.99`, `ADC=612 V=2.99 V`, `A0: 100`
pub fn parse_line(line: &str, vref: f64, adc_max: u32) -> Option<ParsedReading> {
    const NUM: &str = r"[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?";
    static LABELLED: OnceLock<Regex> = OnceLock::new();
    static PLAIN: OnceLock<Regex> = OnceLock::new();
    static NUM_RE: OnceLock<Regex> = OnceLock::new();

    let labelled = LABELLED.get_or_init(|| {
        Regex::new(&format!(
            r"([A-Za-z_][A-Za-z_0-9]*)(?:\s*\([^)]*\))?\s*[:=]\s*({NUM})"
        ))
        .unwrap()
    });
    let plain = PLAIN.get_or_init(|| {
        Regex::new(&format!(r"^\s*{NUM}(?:\s*[,;\t ]\s*{NUM})*\s*$")).unwrap()
    });
    let num_re = NUM_RE.get_or_init(|| Regex::new(NUM).unwrap());

    let s = line.trim();
    if s.is_empty() {
        return None;
    }

    let mut adc: Option<f64> = None;
    let mut volt: Option<f64> = None;

    let caps_list: Vec<_> = labelled.captures_iter(s).collect();
    if !caps_list.is_empty() {
        for cap in caps_list {
            let key = cap[1].to_lowercase();
            let val: f64 = cap[2].parse().ok()?;
            if ADC_KEYS.contains(&key.as_str()) && adc.is_none() {
                adc = Some(val);
            } else if key.starts_with('v') && volt.is_none() {
                volt = Some(val);
            }
        }
        if adc.is_none() && volt.is_none() {
            return None;
        }
    } else if plain.is_match(s) {
        let tokens: Vec<&str> = num_re.find_iter(s).map(|m| m.as_str()).collect();
        let nums: Vec<f64> = tokens.iter().filter_map(|t| t.parse().ok()).collect();
        if nums.len() != tokens.len() || nums.is_empty() {
            return None;
        }
        if nums.len() == 1 {
            if tokens[0].contains('.') || tokens[0].contains('e') || tokens[0].contains('E') {
                volt = Some(nums[0]);
            } else {
                adc = Some(nums[0]);
            }
        } else {
            adc = Some(nums[0]);
            volt = Some(nums[1]);
        }
    } else {
        return None;
    }

    let adc_val = match adc {
        Some(a) => a,
        None => {
            let v = volt?;
            (v / vref * adc_max as f64).round()
        }
    };
    if !adc_val.is_finite() || (adc_val - adc_val.round()).abs() > 1e-9 {
        return None;
    }
    let adc_i = adc_val.round() as i64;
    if adc_i < 0 || adc_i > adc_max as i64 {
        return None;
    }
    let adc_i = adc_i as i32;

    match volt {
        None => Some(ParsedReading {
            adc: adc_i,
            voltage: adc_to_voltage(adc_i as f64, vref, adc_max),
            voltage_reported: false,
        }),
        Some(v) => {
            if !v.is_finite() || v < -0.5 || v > vref * 1.2 {
                return None;
            }
            Some(ParsedReading {
                adc: adc_i,
                voltage: v,
                voltage_reported: true,
            })
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortInfo {
    pub device: String,
    pub description: String,
    pub is_arduino: bool,
    pub label: String,
}

fn is_arduino_usb(usb: &UsbPortInfo) -> (bool, String) {
    let prod = usb.product.clone().unwrap_or_default();
    let mfg = usb.manufacturer.clone().unwrap_or_default();
    let desc = if !prod.is_empty() {
        prod.clone()
    } else if !mfg.is_empty() {
        mfg.clone()
    } else {
        "USB Serial Port".to_string()
    };
    let low = format!("{} {}", desc.to_lowercase(), mfg.to_lowercase());
    let is_ard = ARDUINO_VIDS.contains(&usb.vid)
        || low.contains("arduino")
        || low.contains("ch340")
        || low.contains("usb serial")
        || low.contains("wch");
    (is_ard, desc)
}

pub fn list_serial_ports() -> Vec<PortInfo> {
    let mut result = Vec::new();
    if let Ok(ports) = serialport::available_ports() {
        for p in ports {
            let (is_ard, desc) = match &p.port_type {
                SerialPortType::UsbPort(usb) => is_arduino_usb(usb),
                SerialPortType::BluetoothPort => (false, "Bluetooth Serial Port".to_string()),
                SerialPortType::PciPort => (false, "PCI Serial Port".to_string()),
                SerialPortType::Unknown => (false, "Serial port".to_string()),
            };
            let label = format!("{} - {}", p.port_name, desc);
            result.push(PortInfo {
                device: p.port_name,
                description: desc,
                is_arduino: is_ard,
                label,
            });
        }
    }
    result.sort_by(|a, b| (!a.is_arduino).cmp(&(!b.is_arduino)).then_with(|| a.device.cmp(&b.device)));
    result
}

pub fn detect_arduino_port() -> Option<String> {
    list_serial_ports()
        .into_iter()
        .find(|p| p.is_arduino)
        .map(|p| p.device)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub message: String,
    pub lines: Vec<String>,
    pub parsed: usize,
    pub ignored: usize,
}

pub fn test_connection(
    port: &str,
    baud: u32,
    vref: f64,
    adc_max: u32,
    listen_s: f64,
    settle_s: f64,
) -> ConnectionTestResult {
    let mut out = ConnectionTestResult {
        ok: false,
        message: String::new(),
        lines: Vec::new(),
        parsed: 0,
        ignored: 0,
    };

    let mut ser = match serialport::new(port, baud)
        .timeout(Duration::from_millis(250))
        .open()
    {
        Ok(s) => s,
        Err(e) => {
            out.message = format!("Cannot open {port}: {e}");
            return out;
        }
    };

    thread::sleep(Duration::from_secs_f64(settle_s.max(0.1)));
    let _ = ser.clear(serialport::ClearBuffer::Input);

    let end = Instant::now() + Duration::from_secs_f64(listen_s.max(0.5));
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 512];

    while Instant::now() < end {
        match ser.read(&mut tmp) {
            Ok(n) if n > 0 => {
                buf.extend_from_slice(&tmp[..n]);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let raw: Vec<u8> = buf.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&raw).trim().to_string();
                    if out.lines.len() < 8 && !text.is_empty() {
                        out.lines.push(text.clone());
                    }
                    if parse_line(&text, vref, adc_max).is_some() {
                        out.parsed += 1;
                    } else if !text.is_empty() {
                        out.ignored += 1;
                    }
                }
            }
            Ok(_) => {}
            Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => {
                out.message = format!("Communication error: {e}");
                return out;
            }
        }
    }

    if out.parsed > 0 {
        out.ok = true;
        out.message = format!("OK - {} valid measurements received in {listen_s} s.", out.parsed);
    } else if !out.lines.is_empty() {
        out.message = "Data received but no line matched a supported ADC format. Check baud rate / output format.".to_string();
    } else {
        out.message = "Port opened, but no data was received. Check baud rate and that the sketch is streaming.".to_string();
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialStatus {
    pub connected: bool,
    pub busy: bool,
    pub port: String,
    pub baud: u32,
    pub user_disconnected: bool,
    pub config: serde_json::Value,
}

#[derive(Clone)]
pub struct SerialSample {
    pub t_mono: Instant,
    pub t_s: f64,
    pub adc: i32,
    pub voltage: f64,
    pub wall: chrono::DateTime<Local>,
}

pub enum SerialEvent {
    Opened { port: String, baud: u32 },
    Failed { msg: String },
    Lost { msg: String },
    NoData { silent: bool },
    RawLine { text: String },
    Sample(SerialSample),
}

struct ActiveReader {
    stop: Arc<AtomicBool>,
    tx_write: mpsc::Sender<Vec<u8>>,
    handle: Option<JoinHandle<()>>,
}

pub struct SerialManager {
    inner: Mutex<SerialInner>,
    origin: Instant,
}

struct SerialInner {
    reader: Option<ActiveReader>,
    connected: bool,
    port: String,
    baud: u32,
    user_disconnected: bool,
    config: serde_json::Value,
}

impl SerialManager {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            inner: Mutex::new(SerialInner {
                reader: None,
                connected: false,
                port: String::new(),
                baud: 0,
                user_disconnected: false,
                config: serde_json::json!({}),
            }),
        }
    }

    pub fn status(&self) -> SerialStatus {
        let g = self.inner.lock().unwrap();
        SerialStatus {
            connected: g.connected,
            busy: g.reader.is_some(),
            port: g.port.clone(),
            baud: g.baud,
            user_disconnected: g.user_disconnected,
            config: g.config.clone(),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.inner.lock().unwrap().connected
    }

    pub fn set_user_disconnected(&self, val: bool) {
        self.inner.lock().unwrap().user_disconnected = val;
    }

    pub fn connect_port<F>(
        self: &Arc<Self>,
        port: String,
        baud: u32,
        no_data_timeout: f64,
        vref: f64,
        adc_max: u32,
        init_command: String,
        on_event: F,
    ) where
        F: Fn(SerialEvent) + Send + Sync + 'static,
    {
        self.teardown_internal();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx_write, rx_write) = mpsc::channel::<Vec<u8>>();
        let cfg = serde_json::json!({
            "port": port,
            "baud_rate": baud,
            "vref": vref,
            "adc_max": adc_max,
            "no_data_timeout_s": no_data_timeout,
            "init_command": init_command,
        });

        let stop_clone = stop.clone();
        let port_clone = port.clone();
        let mgr_weak = Arc::downgrade(self);
        let origin = self.origin;
        let on_event = Arc::new(on_event);
        let cb = on_event.clone();

        let handle = thread::spawn(move || {
            let timeout_dur = Duration::from_secs_f64(no_data_timeout.max(0.5));
            let mut ser = match serialport::new(&port_clone, baud)
                .timeout(Duration::from_millis(250))
                .open()
            {
                Ok(s) => s,
                Err(e) => {
                    let msg = format!("Cannot open {port_clone}: {e}");
                    if let Some(m) = mgr_weak.upgrade() {
                        m.mark_stopped_if_matching(&stop_clone);
                    }
                    cb(SerialEvent::Failed { msg });
                    return;
                }
            };

            // Arduino Uno resets when port opens; wait for bootloader.
            let settle_end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < settle_end && !stop_clone.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(50));
            }
            if stop_clone.load(Ordering::Relaxed) {
                return;
            }
            let _ = ser.clear(serialport::ClearBuffer::Input);

            if let Some(m) = mgr_weak.upgrade() {
                m.mark_connected_if_matching(&stop_clone);
            }
            cb(SerialEvent::Opened {
                port: port_clone.clone(),
                baud,
            });

            if !init_command.is_empty() {
                let cmd = format!("{init_command}\n");
                let _ = ser.write_all(cmd.as_bytes());
            }

            let mut buf: Vec<u8> = Vec::with_capacity(1024);
            let mut tmp = [0u8; 512];
            let mut last_data = Instant::now();
            let mut silent = false;
            let mut last_raw_emit = Instant::now() - Duration::from_secs(1);

            while !stop_clone.load(Ordering::Relaxed) {
                while let Ok(bytes) = rx_write.try_recv() {
                    if let Err(e) = ser.write_all(&bytes) {
                        let msg = format!("Write failed: {e}");
                        if let Some(m) = mgr_weak.upgrade() {
                            m.mark_stopped_if_matching(&stop_clone);
                        }
                        cb(SerialEvent::Lost { msg });
                        return;
                    }
                }

                match ser.read(&mut tmp) {
                    Ok(n) if n > 0 => {
                        let now = Instant::now();
                        last_data = now;
                        if silent {
                            silent = false;
                            cb(SerialEvent::NoData { silent: false });
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            let raw: Vec<u8> = buf.drain(..=pos).collect();
                            let text = String::from_utf8_lossy(&raw)
                                .trim_matches(|c| c == '\r' || c == '\n' || c == ' ')
                                .to_string();
                            if now.duration_since(last_raw_emit) > Duration::from_millis(50) {
                                last_raw_emit = now;
                                cb(SerialEvent::RawLine { text: text.clone() });
                            }
                            if let Some(parsed) = parse_line(&text, vref, adc_max) {
                                cb(SerialEvent::Sample(SerialSample {
                                    t_mono: now,
                                    t_s: now.duration_since(origin).as_secs_f64(),
                                    adc: parsed.adc,
                                    voltage: parsed.voltage,
                                    wall: Local::now(),
                                }));
                            }
                        }
                        if buf.len() > 4096 {
                            buf.clear();
                        }
                    }
                    Ok(_) => {
                        let now = Instant::now();
                        if !silent && now.duration_since(last_data) > timeout_dur {
                            silent = true;
                            cb(SerialEvent::NoData { silent: true });
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {
                        let now = Instant::now();
                        if !silent && now.duration_since(last_data) > timeout_dur {
                            silent = true;
                            cb(SerialEvent::NoData { silent: true });
                        }
                    }
                    Err(e) => {
                        let msg = format!("Arduino disconnected: {e}");
                        if let Some(m) = mgr_weak.upgrade() {
                            m.mark_stopped_if_matching(&stop_clone);
                        }
                        cb(SerialEvent::Lost { msg });
                        return;
                    }
                }
            }
        });

        let mut g = self.inner.lock().unwrap();
        g.connected = false;
        g.user_disconnected = false;
        g.port = port;
        g.baud = baud;
        g.config = cfg;
        g.reader = Some(ActiveReader {
            stop,
            tx_write,
            handle: Some(handle),
        });
    }

    fn mark_connected_if_matching(&self, token: &Arc<AtomicBool>) {
        let mut g = self.inner.lock().unwrap();
        if let Some(r) = g.reader.as_ref() {
            if Arc::ptr_eq(&r.stop, token) {
                g.connected = true;
            }
        }
    }

    fn mark_stopped_if_matching(&self, token: &Arc<AtomicBool>) {
        let mut g = self.inner.lock().unwrap();
        if let Some(r) = g.reader.as_ref() {
            if Arc::ptr_eq(&r.stop, token) {
                g.connected = false;
                g.reader = None;
            }
        }
    }

    fn teardown_internal(&self) -> bool {
        let old = {
            let mut g = self.inner.lock().unwrap();
            g.connected = false;
            g.reader.take()
        };
        if let Some(mut ar) = old {
            ar.stop.store(true, Ordering::Relaxed);
            if let Some(h) = ar.handle.take() {
                let _ = h.join();
            }
            true
        } else {
            false
        }
    }

    pub fn disconnect(&self) -> bool {
        {
            let mut g = self.inner.lock().unwrap();
            g.user_disconnected = true;
        }
        self.teardown_internal()
    }

    #[allow(dead_code)]
    pub fn send(&self, text: &str) {
        let g = self.inner.lock().unwrap();
        if let Some(r) = g.reader.as_ref() {
            let _ = r.tx_write.send(format!("{text}\n").into_bytes());
        }
    }

    pub fn shutdown(&self) {
        self.teardown_internal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_valid_formats() {
        let cases = [
            ("612", 612, 612.0 / 1023.0 * 5.0),
            ("612,2.99", 612, 2.99),
            ("612 2.99", 612, 2.99),
            ("ADC: 612, Voltage: 2.99", 612, 2.99),
            ("ADC=612 V=2.99 V", 612, 2.99),
            ("A0: 100", 100, 100.0 / 1023.0 * 5.0),
        ];
        for (line, adc, volt) in cases {
            let p = parse_line(line, 5.0, 1023).unwrap_or_else(|| panic!("failed on {line}"));
            assert_eq!(p.adc, adc);
            assert!((p.voltage - volt).abs() < 1e-6);
        }
    }

    #[test]
    fn test_parse_invalid_formats() {
        for line in ["", "Arduino ready", "LED on", "5000", "-3", "ADC: abc"] {
            assert!(parse_line(line, 5.0, 1023).is_none(), "expected None for {line}");
        }
    }
}
