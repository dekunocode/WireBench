pub mod serial;
pub mod tcp;
pub mod visa;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CommMode {
    #[default]
    Serial,
    Tcp,
    Visa,
}

impl CommMode {
    pub const ALL: [Self; 3] = [Self::Serial, Self::Tcp, Self::Visa];

    pub fn label(self) -> &'static str {
        match self {
            Self::Serial => "Serial",
            Self::Tcp => "TCP",
            Self::Visa => "VISA",
        }
    }
}

#[derive(Debug, Clone)]
pub enum TransportEvent {
    Data(Vec<u8>),
    Error(String),
    Disconnected(String),
}
