//! Prefer a single write per kernel log record. When the device node is
//! restricted, czctl.service sends stderr to the journal.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{mpsc, OnceLock};

fn sender() -> &'static mpsc::Sender<String> {
    static TX: OnceLock<mpsc::Sender<String>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<String>();
        let _ = std::thread::Builder::new().name("kmsg-log".into()).spawn(move || {
            let mut node = OpenOptions::new().write(true).open("/dev/kmsg").ok();
            for mut line in rx {
                line.push('\n');
                if let Some(file) = &mut node {
                    if file.write_all(line.as_bytes()).is_ok() {
                        continue;
                    }
                    node = None;
                }
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
        });
        tx
    })
}

/// Queue one log record without blocking the caller.
pub fn write_line(text: &str) {
    let _ = sender().send(text.to_owned());
}

/// Best-effort logging, including when the service is starting.
///
/// Same formatting, so converting a call is only the name.
#[macro_export]
macro_rules! logline {
    ($($arg:tt)*) => { $crate::log::write_line(&format!($($arg)*)) };
}
