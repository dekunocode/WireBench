use std::collections::VecDeque;

use super::{VisaBackend, VisaDllStatus, VisaError, VisaSession};

pub const MOCK_DMM_RESOURCE: &str = "TCPIP0::127.0.0.1::inst0::INSTR";
pub const MOCK_SCOPE_RESOURCE: &str = "USB0::0x2A8D::0x0101::MY57210001::0::INSTR";
pub const MOCK_TIMEOUT_RESOURCE: &str = "MOCK::TIMEOUT::INSTR";
pub const MOCK_ERROR_RESOURCE: &str = "MOCK::ERROR::INSTR";

#[derive(Debug, Default)]
pub struct MockVisaBackend;

impl MockVisaBackend {
    pub fn new() -> Self {
        Self
    }
}

impl VisaBackend for MockVisaBackend {
    fn status(&self) -> VisaDllStatus {
        VisaDllStatus::Mock
    }

    fn find_resources(&self) -> Result<Vec<String>, VisaError> {
        Ok(vec![
            MOCK_DMM_RESOURCE.into(),
            MOCK_SCOPE_RESOURCE.into(),
            MOCK_TIMEOUT_RESOURCE.into(),
            MOCK_ERROR_RESOURCE.into(),
        ])
    }

    fn open(&self, resource: &str, timeout_ms: u32) -> Result<Box<dyn VisaSession>, VisaError> {
        let resource = resource.trim();
        if resource.is_empty() {
            return Err(VisaError::InvalidResource("VISA resource is empty.".into()));
        }
        Ok(Box::new(MockVisaSession {
            resource: resource.to_string(),
            timeout_ms,
            queue: VecDeque::new(),
            meas_counter: 0,
            last_error: "+0,\"No error\"".into(),
        }))
    }
}

struct MockVisaSession {
    resource: String,
    timeout_ms: u32,
    queue: VecDeque<Vec<u8>>,
    meas_counter: u32,
    last_error: String,
}

impl VisaSession for MockVisaSession {
    fn resource(&self) -> &str {
        &self.resource
    }

    fn set_timeout_ms(&mut self, timeout_ms: u32) -> Result<(), VisaError> {
        self.timeout_ms = timeout_ms;
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, VisaError> {
        if self.resource == MOCK_ERROR_RESOURCE {
            return Err(VisaError::Io(
                "Simulated instrument bus fault [0xBFFF003A]".into(),
            ));
        }

        let cmd = String::from_utf8_lossy(data).trim().to_string();
        if self.resource == MOCK_TIMEOUT_RESOURCE {
            // Accepts command silently so subsequent read triggers VisaError::Timeout.
            return Ok(data.len());
        }

        let upper = cmd.to_ascii_uppercase();
        if upper == "*IDN?" {
            let idn = if self.resource == MOCK_SCOPE_RESOURCE {
                "Keysight Technologies,DSOX1204G,CN59120042,01.20.2026\n"
            } else {
                "Keysight Technologies,34461A,MY57210001,A.02.17-02.40\n"
            };
            self.queue.push_back(idn.as_bytes().to_vec());
        } else if upper == "*RST" {
            self.meas_counter = 0;
            self.last_error = "+0,\"No error\"".into();
        } else if upper == "*CLS" {
            self.last_error = "+0,\"No error\"".into();
        } else if upper == "*OPC?" {
            self.queue.push_back(b"1\n".to_vec());
        } else if upper == "SYST:ERR?" || upper == "SYSTEM:ERROR?" {
            let resp = format!("{}\n", self.last_error);
            self.last_error = "+0,\"No error\"".into();
            self.queue.push_back(resp.into_bytes());
        } else if upper.starts_with("MEAS:VOLT") {
            self.meas_counter += 1;
            let val = 3.3000 + (self.meas_counter % 5) as f64 * 0.0012;
            self.queue
                .push_back(format!("+{val:.6}E+00\n").into_bytes());
        } else if upper.starts_with("MEAS:CURR") {
            self.meas_counter += 1;
            let val = 0.1250 + (self.meas_counter % 4) as f64 * 0.0005;
            self.queue
                .push_back(format!("+{val:.6}E+00\n").into_bytes());
        } else if upper.contains('?') {
            self.last_error = format!("-113,\"Undefined header: {cmd}\"");
            self.queue.push_back(format!("MOCK_REPLY:{cmd}\n").into_bytes());
        }

        Ok(data.len())
    }

    fn read(&mut self) -> Result<Vec<u8>, VisaError> {
        if self.resource == MOCK_ERROR_RESOURCE {
            return Err(VisaError::Io(
                "Simulated read error on MOCK::ERROR::INSTR".into(),
            ));
        }
        if self.resource == MOCK_TIMEOUT_RESOURCE {
            return Err(VisaError::Timeout);
        }
        self.queue.pop_front().ok_or(VisaError::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::parse_idn_display_name;

    #[test]
    fn mock_visa_lists_resources_and_handles_idn_query() {
        let backend = MockVisaBackend::new();
        assert_eq!(backend.status(), VisaDllStatus::Mock);
        let resources = backend.find_resources().unwrap();
        assert!(resources.contains(&MOCK_DMM_RESOURCE.to_string()));
        assert!(resources.contains(&MOCK_TIMEOUT_RESOURCE.to_string()));

        let mut session = backend.open(MOCK_DMM_RESOURCE, 2000).unwrap();
        // Connect does NOT auto-produce data: reading immediately times out.
        assert_eq!(session.read(), Err(VisaError::Timeout));

        session.write(b"*IDN?\n").unwrap();
        let resp = String::from_utf8(session.read().unwrap()).unwrap();
        assert_eq!(
            parse_idn_display_name(&resp),
            Some("Keysight Technologies 34461A".into())
        );

        // Non-query command does not enqueue a response.
        session.write(b"*RST\n").unwrap();
        assert_eq!(session.read(), Err(VisaError::Timeout));

        session.write(b"SYST:ERR?\n").unwrap();
        assert_eq!(
            String::from_utf8(session.read().unwrap()).unwrap().trim(),
            "+0,\"No error\""
        );
    }

    #[test]
    fn mock_visa_simulates_timeout_and_error() {
        let backend = MockVisaBackend::new();

        let mut tmo = backend.open(MOCK_TIMEOUT_RESOURCE, 500).unwrap();
        tmo.write(b"*IDN?\n").unwrap();
        assert_eq!(tmo.read(), Err(VisaError::Timeout));

        let mut err = backend.open(MOCK_ERROR_RESOURCE, 500).unwrap();
        assert!(matches!(err.write(b"*IDN?\n"), Err(VisaError::Io(_))));
        assert!(matches!(err.read(), Err(VisaError::Io(_))));
    }
}
