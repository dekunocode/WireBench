use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use async_channel::Sender;

use super::TransportEvent;

pub struct TcpConnection {
    stream: Arc<Mutex<TcpStream>>,
    events: Sender<TransportEvent>,
    stop: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    endpoint: String,
}

impl TcpConnection {
    pub fn connect(
        host: &str,
        port: u16,
        timeout: Duration,
        events: Sender<TransportEvent>,
    ) -> Result<Self, String> {
        let host = host.trim();
        if host.is_empty() {
            return Err("TCP host is empty.".into());
        }
        let endpoint = format!("{host}:{port}");
        let mut addrs = endpoint
            .to_socket_addrs()
            .map_err(|e| format!("Failed to resolve {endpoint}: {e}"))?;
        let addr = addrs
            .next()
            .ok_or_else(|| format!("No socket address resolved for {endpoint}"))?;

        let stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("Failed to connect to {endpoint}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let mut reader = stream
            .try_clone()
            .map_err(|e| format!("Failed to clone TCP stream: {e}"))?;
        let stream_arc = Arc::new(Mutex::new(stream));
        let events_close = events.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_reader = Arc::clone(&stop);
        let endpoint_label = endpoint.clone();

        let reader_thread = std::thread::Builder::new()
            .name("tcp-rx".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop_reader.load(Ordering::Relaxed) {
                    match reader.read(&mut buf) {
                        Ok(0) => {
                            if !stop_reader.load(Ordering::Relaxed) {
                                let _ = events.send_blocking(TransportEvent::Disconnected(
                                    format!("Remote closed connection ({endpoint_label})"),
                                ));
                            }
                            break;
                        }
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
                                    "TCP read error ({endpoint_label}): {e}"
                                )));
                                let _ = events.send_blocking(TransportEvent::Disconnected(
                                    format!("Disconnected from {endpoint_label}"),
                                ));
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn TCP reader: {e}"))?;

        Ok(Self {
            stream: stream_arc,
            events: events_close,
            stop,
            reader_thread: Some(reader_thread),
            endpoint,
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, String> {
        let mut s = self
            .stream
            .lock()
            .map_err(|_| "TCP stream lock poisoned".to_string())?;
        s.write_all(data)
            .map_err(|e| format!("TCP write failed: {e}"))?;
        let _ = s.flush();
        Ok(data.len())
    }

    pub fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.events.close();
        if let Ok(s) = self.stream.lock() {
            let _ = s.shutdown(Shutdown::Both);
        }
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TcpConnection {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn tcp_loopback_echo_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 64];
            let n = sock.read(&mut buf).unwrap();
            sock.write_all(&buf[..n]).unwrap();
        });

        let (tx, rx) = async_channel::unbounded();
        let mut conn =
            TcpConnection::connect("127.0.0.1", port, Duration::from_secs(2), tx).unwrap();
        assert_eq!(conn.write(b"*IDN?\r\n").unwrap(), 7);

        let evt = rx.recv_blocking().unwrap();
        match evt {
            TransportEvent::Data(bytes) => assert_eq!(bytes, b"*IDN?\r\n"),
            other => panic!("expected Data event, got {other:?}"),
        }

        conn.close();
        server.join().unwrap();
    }

    #[test]
    fn tcp_close_does_not_deadlock_when_bounded_channel_is_full() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let payload = [b'X'; 4096];
            for _ in 0..32 {
                if sock.write_all(&payload).is_err() {
                    break;
                }
            }
        });

        let (tx, rx) = async_channel::bounded(1);
        let mut conn =
            TcpConnection::connect("127.0.0.1", port, Duration::from_secs(2), tx).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        // Even while the receiver is still alive (e.g. still held inside a queued GPUI Task),
        // close() must synchronously close the channel so send_blocking unblocks without deadlock.
        conn.close();
        assert!(rx.is_closed());
        drop(rx);
        server.join().unwrap();
    }
}
