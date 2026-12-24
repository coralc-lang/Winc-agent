use std::io::{self, BufRead, BufWriter, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use serde_json::{json, Value};

#[derive(Clone)]
pub struct Outbox {
    tx: Sender<String>,
    next_id: Arc<AtomicU64>,
}

impl Outbox {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        thread::spawn(move || {
            let stdout = io::stdout();
            let mut out = BufWriter::new(stdout.lock());
            while let Ok(body) = rx.recv() {
                let header = format!("Content-Length: {}\r\n\r\n", body.len());
                if out.write_all(header.as_bytes()).is_err() {
                    break;
                }
                if out.write_all(body.as_bytes()).is_err() {
                    break;
                }
                if out.flush().is_err() {
                    break;
                }
            }
        });
        Self {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        })
        .to_string();
        let _ = self.tx.send(body);
    }

    pub fn request(&self, method: &str, params: Value) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        let _ = self.tx.send(body);
        id
    }

    pub fn respond(&self, id: Value, result: Value) {
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })
        .to_string();
        let _ = self.tx.send(body);
    }

    pub fn respond_error(&self, id: Value, code: i32, message: &str) {
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        })
        .to_string();
        let _ = self.tx.send(body);
    }
}

pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(length) = length else {
        return Ok(None);
    };
    let mut buf = vec![0u8; length];
    reader.read_exact(&mut buf)?;
    match serde_json::from_slice::<Value>(&buf) {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(Some(Value::Null)),
    }
}

pub fn read_all_limited<R: Read>(mut reader: R, limit: usize) -> String {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = limit.saturating_sub(out.len());
                if room > 0 {
                    out.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
