//! One short-lived answer slot per actual sudo askpass call. A browser may
//! answer that question, never supply a command or inject password keystrokes.
use super::{write_response, Shared, Wire};
use crate::admin::{Action, MAX_PASSWORD};
use std::{
    io::{self, Read, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    time::Duration,
};
use zeroize::Zeroizing;

pub enum Answer {
    Cancel,
    Password(Zeroizing<String>),
}

struct Question {
    id: String,
    action: Action,
    retry: bool,
    tx: mpsc::SyncSender<Answer>,
}

#[derive(Default)]
pub(super) struct Approvals {
    current: Mutex<Option<Question>>,
    changed: Condvar,
    browsers: AtomicUsize,
}

pub struct Ticket {
    shared: Arc<Shared>,
    id: String,
    rx: mpsc::Receiver<Answer>,
}

impl Ticket {
    pub fn take(&self) -> Option<Answer> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let state = &self.shared.approvals;
        let mut current = state.current.lock().unwrap();
        if current.as_ref().is_some_and(|q| q.id == self.id) {
            *current = None;
            state.changed.notify_all();
        }
    }
}

impl super::RemoteView {
    pub fn has_approver(&self) -> bool {
        self.shared.approvals.browsers.load(Ordering::Acquire) > 0
    }

    pub fn offer_approval(&self, action: Action, retry: bool) -> Option<Ticket> {
        if !self.https {
            return None;
        }
        let id = super::random_hex_token().ok()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let state = &self.shared.approvals;
        *state.current.lock().unwrap() = Some(Question { id: id.clone(), action, retry, tx });
        state.changed.notify_all();
        Some(Ticket { shared: self.shared.clone(), id, rx })
    }
}

impl Approvals {
    // Copy the event before writing. A slow browser must never block the panel.
    fn event(&self, previous: &str) -> (String, String) {
        let guard = self.current.lock().unwrap();
        let (current, _) = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(10), |current| {
                current.as_ref().map_or("", |q| q.id.as_str()) == previous
            })
            .unwrap();
        let Some(q) = current.as_ref() else { return (String::new(), "null".into()) };
        let (title, verb) = q.action.labels();
        (
            q.id.clone(),
            format!(r#"{{"id":"{}","title":"{title}","verb":"{verb}","retry":{}}}"#, q.id, q.retry),
        )
    }

    fn answer(&self, id: &str, answer: Answer) -> bool {
        let mut current = self.current.lock().unwrap();
        if current.as_ref().is_none_or(|q| q.id != id) {
            return false;
        }
        let q = current.take().unwrap();
        self.changed.notify_all();
        q.tx.try_send(answer).is_ok()
    }
}

pub(super) fn events(stream: &mut Wire, shared: &Shared) -> io::Result<()> {
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
    struct Browser<'a>(&'a AtomicUsize);
    impl Drop for Browser<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Release);
        }
    }
    let _browser = Browser(&shared.approvals.browsers);
    shared.approvals.browsers.fetch_add(1, Ordering::Release);
    let mut last = String::from("-");
    while !shared.stopped.load(Ordering::Acquire) {
        let (id, event) = shared.approvals.event(&last);
        if id == last {
            stream.write_all(b": keepalive\n\n")?;
        } else {
            write!(stream, "data: {event}\n\n")?;
            last = id;
        }
        stream.flush()?;
    }
    Ok(())
}

pub(super) fn respond(
    stream: &mut Wire,
    reader: &mut impl Read,
    shared: &Shared,
    id: &str,
    length: usize,
    cancel: bool,
) -> io::Result<()> {
    if id.len() != 32 || length > MAX_PASSWORD || (length == 0) != cancel {
        return write_response(stream, "400 Bad Request", "text/plain", b"Invalid answer");
    }
    let answer = if cancel {
        Answer::Cancel
    } else {
        let mut bytes = Zeroizing::new(vec![0; length]);
        reader.read_exact(&mut bytes)?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return write_response(stream, "400 Bad Request", "text/plain", b"Invalid encoding");
        };
        if text.contains(['\n', '\r', '\0']) {
            return write_response(stream, "400 Bad Request", "text/plain", b"Invalid answer");
        }
        Answer::Password(Zeroizing::new(text.to_owned()))
    };
    if shared.stopped.load(Ordering::Acquire) || !shared.approvals.answer(id, answer) {
        return write_response(stream, "409 Conflict", "text/plain", b"Request has ended");
    }
    write_response(stream, "204 No Content", "text/plain", b"")
}
