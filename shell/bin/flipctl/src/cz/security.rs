//! Security: how a locked device unlocks, when it locks by itself, and a read-only
//! look at what this device leaves open.
//!
//! The lock settings are read on every turn of the loop, so they live in memory and
//! are written through to the user's prefs. The status checks start programs and
//! one of them costs a password check, so they run on a thread and are kept a while.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flipper_ui::xdg::{read_pref, write_pref};

/// What unlocks a locked device.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Unlock {
    /// Tab, Ok or Run, as before: a guard against stray presses.
    Keys,
    /// The login password. The panel stays dark and shows nothing until it is given.
    Password,
}

/// Idle times that lock, in seconds; 0 is never.
pub const AUTO_LOCK_STEPS: [u32; 5] = [0, 60, 300, 900, 1800];

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct Settings {
    unlock: Unlock,
    auto_lock: u32,
    at_boot: bool,
}

fn parse_settings(unlock: Option<String>, auto: Option<String>, boot: Option<String>) -> Settings {
    let unlock = match unlock.as_deref().map(str::trim) {
        Some("password") => Unlock::Password,
        _ => Unlock::Keys,
    };
    let auto_lock = auto
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|s| AUTO_LOCK_STEPS.contains(s))
        .unwrap_or(0);
    let at_boot = boot.is_some_and(|s| s.trim() == "on");
    Settings { unlock, auto_lock, at_boot }
}

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

fn settings() -> Settings {
    let mut held = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    *held.get_or_insert_with(|| {
        parse_settings(read_pref("lock_unlock"), read_pref("lock_auto"), read_pref("lock_boot"))
    })
}

fn change(edit: impl FnOnce(&mut Settings)) -> Settings {
    let mut next = settings();
    edit(&mut next);
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
    let unlock = if next.unlock == Unlock::Password { "password" } else { "keys" };
    let _ = write_pref("lock_unlock", &format!("{unlock}\n"));
    let _ = write_pref("lock_auto", &format!("{}\n", next.auto_lock));
    let _ = write_pref("lock_boot", if next.at_boot { "on\n" } else { "off\n" });
    next
}

pub fn unlock() -> Unlock {
    settings().unlock
}

/// Only after the password has been confirmed on the device: see `cz::unlock`.
pub fn set_unlock(unlock: Unlock) {
    change(|s| s.unlock = unlock);
    eprintln!("lock           unlock with {unlock:?}");
}

pub fn auto_lock_secs() -> u32 {
    settings().auto_lock
}

fn step_in(steps: &[u32], cur: u32, up: bool) -> u32 {
    if up {
        steps.iter().copied().find(|&s| s > cur).unwrap_or(cur)
    } else {
        steps.iter().rev().copied().find(|&s| s < cur).unwrap_or(cur)
    }
}

pub fn step_auto_lock(up: bool) -> bool {
    let cur = auto_lock_secs();
    let next = step_in(&AUTO_LOCK_STEPS, cur, up);
    if next == cur {
        return false;
    }
    change(|s| s.auto_lock = next);
    true
}

/// Ok on the row: on to the next, and from the last back to Off.
pub fn cycle_auto_lock() -> bool {
    let cur = auto_lock_secs();
    let next = step_in(&AUTO_LOCK_STEPS, cur, true);
    change(|s| s.auto_lock = if next == cur { 0 } else { next });
    true
}

pub fn auto_lock_status() -> String {
    let label = match auto_lock_secs() {
        0 => "OFF".to_string(),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    };
    format!("< {label} >")
}

pub fn auto_lock_ends() -> (bool, bool) {
    let s = auto_lock_secs();
    (s == 0, s == *AUTO_LOCK_STEPS.last().unwrap())
}

pub fn lock_at_boot() -> bool {
    settings().at_boot
}

pub fn toggle_lock_at_boot() {
    change(|s| s.at_boot = !s.at_boot);
}

pub fn lock_at_boot_status() -> String {
    if lock_at_boot() { "< ON >" } else { "< OFF >" }.into()
}

// ── The password ────────────────────────────────────────────────────────────

/// The login name of the user this runs as, from /etc/passwd.
fn user_name() -> Option<String> {
    // SAFETY: getuid cannot fail and touches no memory of ours.
    let uid = unsafe { libc::getuid() }.to_string();
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        (fields.nth(1)? == uid).then(|| name.to_string())
    })
}

/// Whether `secret` is this user's login password. It is cleared either way.
///
/// `unix_chkpwd` is the setgid helper pam_unix itself uses: it reads the shadow
/// file for the calling user only, so no root and no PAM stack is needed here. The
/// password goes over a pipe, never in argv or the environment.
pub fn check_password(secret: &mut String) -> bool {
    use std::io::Write;
    let ok = (|| {
        if secret.is_empty() || secret.len() > flipper_ui::admin::MAX_PASSWORD {
            return false;
        }
        let Some(user) = user_name() else { return false };
        let helper = ["/usr/sbin/unix_chkpwd", "/sbin/unix_chkpwd"]
            .into_iter()
            .find(|p| Path::new(p).exists());
        let Some(helper) = helper else { return false };
        let Ok(mut child) = Command::new(helper)
            .args([user.as_str(), "nonull"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(secret.as_bytes());
            let _ = pipe.write_all(&[0]);
        }
        child.wait().is_ok_and(|s| s.success())
    })();
    flipper_ui::admin::clear(secret);
    ok
}

// ── Wrong passwords ─────────────────────────────────────────────────────────

/// Wrong passwords before any wait.
const FREE_TRIES: u32 = 5;
/// The first wait, doubled for each wrong password after it.
const FIRST_WAIT: u64 = 30;
/// The longest wait.
const LONGEST_WAIT: u64 = 30 * 60;

/// Wrong passwords in a row, and when the last one was, in seconds since the epoch.
/// Kept on disk, so a reboot does not buy more guesses.
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
struct Tries {
    wrong: u32,
    last: u64,
}

impl Tries {
    fn parse(text: &str) -> Self {
        let mut it = text.split_whitespace().map(|w| w.parse::<u64>().ok());
        match (it.next().flatten(), it.next().flatten()) {
            (Some(wrong), Some(last)) => Self { wrong: wrong.min(1000) as u32, last },
            _ => Self::default(),
        }
    }

    fn wait(self) -> u64 {
        if self.wrong < FREE_TRIES {
            return 0;
        }
        let doublings = (self.wrong - FREE_TRIES).min(10);
        (FIRST_WAIT << doublings).min(LONGEST_WAIT)
    }

    /// Seconds still to wait at `now`. A clock that has gone back past the last
    /// try waits no longer than one full wait from now.
    fn left(self, now: u64) -> u64 {
        let wait = self.wait();
        let until = self.last.saturating_add(wait);
        until.saturating_sub(now).min(wait)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn tries() -> Tries {
    read_pref("lock_tries").map(|t| Tries::parse(&t)).unwrap_or_default()
}

/// Seconds before the next password may be tried.
pub fn wait_secs() -> u64 {
    tries().left(unix_now())
}

pub fn note_wrong() {
    let t = tries();
    let next = Tries { wrong: t.wrong.saturating_add(1), last: unix_now() };
    let _ = write_pref("lock_tries", &format!("{} {}\n", next.wrong, next.last));
    eprintln!("lock           wrong password ({} in a row)", next.wrong);
}

pub fn note_right() {
    if tries().wrong > 0 {
        let _ = write_pref("lock_tries", "0 0\n");
    }
}

// ── Status ──────────────────────────────────────────────────────────────────

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Ssh {
    Off,
    /// Running, and it takes passwords.
    Password,
    /// Running, keys only.
    Keys,
}

/// What a look at the device found. `None` is a check that could not tell.
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub struct Audit {
    pub default_password: Option<bool>,
    pub sudo_open: Option<bool>,
    pub ssh: Option<Ssh>,
}

/// One row of the status part of the Security menu.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Item {
    Password,
    Sudo,
    Ssh,
    WebKvm,
    Usb,
}

/// How long a look is good for. Each one is a failed login in the auth log once the
/// password has been changed, so not every time the menu is drawn.
const AUDIT_FRESH: Duration = Duration::from_secs(30);

struct Held {
    audit: Option<Audit>,
    at: Option<Instant>,
    running: bool,
}

static AUDIT: Mutex<Held> = Mutex::new(Held { audit: None, at: None, running: false });
static AUDIT_DONE: AtomicU64 = AtomicU64::new(0);

/// Counts finished looks, so the menu can be drawn again when one comes in.
pub fn audit_generation() -> u64 {
    AUDIT_DONE.load(Ordering::Relaxed)
}

/// The last look, and a new one started on a thread when that one is old.
pub fn audit() -> Option<Audit> {
    let mut held = AUDIT.lock().unwrap_or_else(|e| e.into_inner());
    let stale = held.at.is_none_or(|at| at.elapsed() >= AUDIT_FRESH);
    if stale && !held.running {
        held.running = true;
        std::thread::spawn(|| {
            let found = look();
            let mut held = AUDIT.lock().unwrap_or_else(|e| e.into_inner());
            held.audit = Some(found);
            held.at = Some(Instant::now());
            held.running = false;
            AUDIT_DONE.fetch_add(1, Ordering::Relaxed);
        });
    }
    held.audit
}

fn look() -> Audit {
    let mut kali = String::from("kali");
    let default_password =
        Some(user_name().as_deref() == Some("kali") && check_password(&mut kali));
    // Exactly the question: may this user run anything as root without a password.
    let sudo_open = Command::new("/usr/bin/sudo")
        .args(["-n", "--", "/usr/bin/true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .map(|s| s.success());
    Audit { default_password, sudo_open, ssh: Some(ssh_state()) }
}

fn ssh_state() -> Ssh {
    let running = ["ssh", "sshd"].iter().any(|unit| {
        Command::new("systemctl")
            .args(["is-active", "--quiet", unit])
            .status()
            .is_ok_and(|s| s.success())
    });
    if !running {
        return Ssh::Off;
    }
    match sshd_setting(Path::new("/etc/ssh/sshd_config"), "passwordauthentication", 0) {
        Some(v) if v.eq_ignore_ascii_case("no") => Ssh::Keys,
        _ => Ssh::Password,
    }
}

/// The first value sshd would take for `key`, following `Include` in place as sshd
/// does. A `Match` block ends the search: what follows it depends on who connects.
fn sshd_setting(path: &Path, key: &str, depth: u32) -> Option<String> {
    if depth > 4 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    first_setting(&text, key, &mut |pattern| {
        include_paths(pattern).into_iter().find_map(|p| sshd_setting(&p, key, depth + 1))
    })
}

fn first_setting(
    text: &str,
    key: &str,
    include: &mut dyn FnMut(&str) -> Option<String>,
) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words =
            line.split(|c: char| c.is_whitespace() || c == '=').filter(|w| !w.is_empty());
        let Some(word) = words.next() else { continue };
        let word = word.to_ascii_lowercase();
        if word == "match" {
            return None;
        }
        if word == "include" {
            for pattern in words {
                if let Some(found) = include(pattern) {
                    return Some(found);
                }
            }
            continue;
        }
        if word == key {
            return words.next().map(str::to_string);
        }
    }
    None
}

/// The files an `Include` names: a path, or `dir/*.suffix`, sorted as sshd sorts them.
fn include_paths(pattern: &str) -> Vec<std::path::PathBuf> {
    let pattern =
        if pattern.starts_with('/') { pattern.to_string() } else { format!("/etc/ssh/{pattern}") };
    let path = Path::new(&pattern);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let Some(suffix) = name.strip_prefix('*') else { return vec![path.to_path_buf()] };
    let Some(dir) = path.parent() else { return Vec::new() };
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .map(|it| {
            it.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(suffix))
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// What a status row says.
pub fn item_status(item: Item) -> String {
    use flipper_ui::leds::cz;
    let audit = match item {
        Item::Password | Item::Sudo | Item::Ssh => audit(),
        _ => None,
    };
    let checking = || "Checking".to_string();
    match item {
        Item::Password => match audit.and_then(|a| a.default_password) {
            Some(true) => "Default".into(),
            Some(false) => "Changed".into(),
            None => checking(),
        },
        Item::Sudo => match audit.and_then(|a| a.sudo_open) {
            Some(true) => "No password".into(),
            Some(false) => "Asks password".into(),
            None => checking(),
        },
        Item::Ssh => match audit.and_then(|a| a.ssh) {
            Some(Ssh::Off) => "OFF".into(),
            Some(Ssh::Password) => "Password login".into(),
            Some(Ssh::Keys) => "Keys only".into(),
            None => checking(),
        },
        Item::WebKvm => match cz::web_kvm_status() {
            "OFF" | "OFF (Stealth)" => "OFF".into(),
            mode => format!("{} + PIN", super::menus::kvm_summary(mode)),
        },
        Item::Usb => match cz::usb_gadget_mode() {
            "off" => "OFF".into(),
            "mtp" => "MTP + serial".into(),
            mode => mode.to_uppercase(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_to_todays_behaviour() {
        let s = parse_settings(None, None, None);
        assert_eq!(s, Settings { unlock: Unlock::Keys, auto_lock: 0, at_boot: false });
        let s = parse_settings(Some("password\n".into()), Some("300\n".into()), Some("on".into()));
        assert_eq!(s, Settings { unlock: Unlock::Password, auto_lock: 300, at_boot: true });
        // A time the menu cannot show is no time at all.
        assert_eq!(parse_settings(None, Some("17".into()), None).auto_lock, 0);
        assert_eq!(parse_settings(Some("PASSWORD".into()), None, None).unlock, Unlock::Keys);
    }

    #[test]
    fn auto_lock_steps_stop_at_the_ends() {
        assert_eq!(step_in(&AUTO_LOCK_STEPS, 0, false), 0);
        assert_eq!(step_in(&AUTO_LOCK_STEPS, 0, true), 60);
        assert_eq!(step_in(&AUTO_LOCK_STEPS, 900, true), 1800);
        assert_eq!(step_in(&AUTO_LOCK_STEPS, 1800, true), 1800);
        assert_eq!(step_in(&AUTO_LOCK_STEPS, 300, false), 60);
    }

    #[test]
    fn waits_start_after_five_and_double_to_half_an_hour() {
        let at = |wrong| Tries { wrong, last: 1000 };
        assert_eq!(at(4).left(1000), 0);
        assert_eq!(at(5).left(1000), 30);
        assert_eq!(at(5).left(1020), 10);
        assert_eq!(at(5).left(1030), 0);
        assert_eq!(at(6).left(1000), 60);
        assert_eq!(at(9).left(1000), 480);
        assert_eq!(at(20).left(1000), LONGEST_WAIT);
        // A clock set back does not lock anyone out for years.
        assert_eq!(at(5).left(0), 30);
    }

    #[test]
    fn tries_survive_a_round_trip_and_junk_reads_as_none() {
        assert_eq!(Tries::parse("7 1700000000\n"), Tries { wrong: 7, last: 1_700_000_000 });
        assert_eq!(Tries::parse("seven"), Tries::default());
        assert_eq!(Tries::parse(""), Tries::default());
    }

    #[test]
    fn sshd_takes_the_first_value_and_follows_includes_in_place() {
        let mut none = |_: &str| None;
        let text =
            "# PasswordAuthentication no\nPasswordAuthentication yes\nPasswordAuthentication no\n";
        assert_eq!(
            first_setting(text, "passwordauthentication", &mut none).as_deref(),
            Some("yes")
        );
        let text = "Include /etc/ssh/sshd_config.d/*.conf\nPasswordAuthentication yes\n";
        let mut dropin = |_: &str| Some("no".to_string());
        assert_eq!(
            first_setting(text, "passwordauthentication", &mut dropin).as_deref(),
            Some("no")
        );
        assert_eq!(
            first_setting(text, "passwordauthentication", &mut none).as_deref(),
            Some("yes")
        );
        let text = "Match User guest\n  PasswordAuthentication no\n";
        assert_eq!(first_setting(text, "passwordauthentication", &mut none), None);
        let text = "passwordauthentication=no";
        assert_eq!(first_setting(text, "passwordauthentication", &mut none).as_deref(), Some("no"));
    }

    #[test]
    fn an_empty_or_oversize_password_is_never_checked() {
        let mut empty = String::new();
        assert!(!check_password(&mut empty));
        let mut long = "x".repeat(flipper_ui::admin::MAX_PASSWORD + 1);
        assert!(!check_password(&mut long));
        assert!(long.is_empty(), "cleared after the check");
    }
}
