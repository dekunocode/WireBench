pub mod mock;
pub mod native;

use std::fmt;
use std::path::PathBuf;

pub const VISA_TIMEOUT_OPTIONS: [u32; 5] = [500, 1000, 2000, 5000, 10000];
pub const VISA_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisaDllStatus {
    Loaded {
        path: PathBuf,
        source: String,
    },
    NotFound {
        searched: Vec<PathBuf>,
        last_error: String,
    },
    Mock,
}

impl VisaDllStatus {
    pub fn short_label(&self) -> String {
        match self {
            Self::Loaded { path, .. } => format!(
                "DLL Ready ({})",
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("visa64.dll")
            ),
            Self::NotFound { .. } => "No VISA DLL".into(),
            Self::Mock => "Mock Backend".into(),
        }
    }

    pub fn detail_text(&self) -> String {
        match self {
            Self::Loaded { path, source } => format!("{source}: {}", path.display()),
            Self::NotFound {
                searched,
                last_error,
            } => format!(
                "VISA DLL not found ({} paths checked). {last_error}",
                searched.len()
            ),
            Self::Mock => "Built-in SCPI instrument simulator (no VISA DLL needed)".into(),
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Loaded { .. } | Self::Mock)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisaError {
    DriverMissing(String),
    Timeout,
    InvalidResource(String),
    Io(String),
}

impl fmt::Display for VisaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DriverMissing(msg) => write!(f, "VISA driver unavailable: {msg}"),
            Self::Timeout => write!(f, "VISA read timed out (no response)"),
            Self::InvalidResource(msg) => write!(f, "Invalid VISA resource: {msg}"),
            Self::Io(msg) => write!(f, "VISA I/O error: {msg}"),
        }
    }
}

pub trait VisaSession: Send {
    fn resource(&self) -> &str;
    fn set_timeout_ms(&mut self, timeout_ms: u32) -> Result<(), VisaError>;
    fn write(&mut self, data: &[u8]) -> Result<usize, VisaError>;
    fn read(&mut self) -> Result<Vec<u8>, VisaError>;
}

pub trait VisaBackend: Send + Sync {
    fn status(&self) -> VisaDllStatus;
    fn find_resources(&self) -> Result<Vec<String>, VisaError>;
    fn open(&self, resource: &str, timeout_ms: u32) -> Result<Box<dyn VisaSession>, VisaError>;
}

pub fn create_visa_backend(use_mock: bool, custom_dll_path: &str) -> Box<dyn VisaBackend> {
    if use_mock {
        Box::new(mock::MockVisaBackend::new())
    } else {
        Box::new(native::NativeVisaBackend::discover(custom_dll_path))
    }
}
