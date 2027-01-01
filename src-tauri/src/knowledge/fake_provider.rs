//! A provider on 127.0.0.1 that answers from a script. Tests only.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone)]
pub(crate) enum Answer {
    /// Status, extra header lines and body.
    Reply(u16, Vec<(String, String)>, String),
    /// Closes the connection without a word.
    Drop,
}

pub(crate) fn json(status: u16, body: impl Into<String>) -> Answer {
    Answer::Reply(status, vec![], body.into())
}

pub(crate) struct Fake {
    pub url: String,
    seen: Arc<Mutex<Vec<Instant>>>,
}

impl Fake {
    /// Answers in order; the last answer repeats.
    pub fn new(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        std::thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { break };
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if body.len() >= length {
                            break;
                        }
                    }
                }
                record.lock().unwrap().push(Instant::now());
                match &answers[index.min(answers.len() - 1)] {
                    Answer::Drop => {}
                    Answer::Reply(status, headers, body) => {
                        let mut head = format!("HTTP/1.1 {status} X\r\nconnection: close\r\n");
                        for (name, value) in headers {
                            head.push_str(&format!("{name}: {value}\r\n"));
                        }
                        // A stream ends when the connection does.
                        if !headers.iter().any(|(_, v)| v == "text/event-stream") {
                            head.push_str(&format!("content-length: {}\r\n", body.len()));
                        }
                        let _ = stream.write_all(format!("{head}\r\n{body}").as_bytes());
                    }
                }
            }
        });
        Self { url, seen }
    }

    pub fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    pub fn times(&self) -> Vec<Instant> {
        self.seen.lock().unwrap().clone()
    }
}
