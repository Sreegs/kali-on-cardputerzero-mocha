//! The password prompt of a sealed lock, and the one that confirms the password
//! before a lock may be sealed at all.
//!
//! A sealed lock first shows the lock screen a plain lock does, "Press TAB or
//! ENTER", alone on the panel; the password field follows those keys, and Esc in it
//! goes back to the lock screen.
//!
//! Like a sudo question it has a private frame and the keyboard to itself (the
//! caller holds the grab): nothing typed reaches a terminal, an app, Web KVM or a
//! frame anybody else is shown. The field is drawn over nothing, so a locked device
//! shows no address, status or menu around it.
use super::{
    backlight::Backlight,
    direct_kbd::apply_typed_to_text_input,
    fb_handoff::PanelOut,
    lock,
    prompt::{Kind, Reveal},
    security,
};
use flipper_ui::{
    admin,
    evdev::{EvdevSource, TypedEvent},
    keyboard::TextInput,
    pixel::Gray8,
    slint_render::render_into,
    ui::{Root, Screen},
    Frame, InputSource, Rect, PANEL_H, PANEL_W,
};
use slint::{platform::software_renderer::MinimalSoftwareWindow, ModelRc, SharedString, VecModel};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// Why the password is asked for.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Purpose {
    /// To open a sealed lock.
    Unlock,
    /// To turn the password lock on: whoever does so shows they know it.
    Confirm,
}

/// With no key for this long the prompt goes away, and a sealed panel dark again.
const IDLE: Duration = Duration::from_secs(30);

/// What a sealed lock is showing.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Stage {
    /// The lock screen: the banner, its soft key, and nothing else. Lit as long as a
    /// plain lock's is for a key that does not unlock.
    Banner,
    /// The password field.
    Password,
}

impl Stage {
    fn idle(self) -> Duration {
        match self {
            Stage::Banner => lock::LOCK_AWAKE,
            Stage::Password => IDLE,
        }
    }

    fn show(self, screen: &Root) {
        match self {
            Stage::Banner => {
                let lines: Vec<SharedString> = lock::BANNER.iter().map(|l| (*l).into()).collect();
                screen.set_curtain(true);
                screen.set_modal_lines(ModelRc::new(VecModel::from(lines)));
                screen.set_modal_left("".into());
                screen.set_modal_right("Unlock".into());
            }
            Stage::Password => {
                screen.set_curtain(false);
                screen.set_modal_lines(ModelRc::default());
                screen.set_modal_left("".into());
                screen.set_modal_right("".into());
            }
        }
        screen.set_screen(Screen::TextInput);
    }
}

#[derive(Debug, PartialEq)]
enum Step {
    Edit,
    Submit,
    Cancel,
}

struct Entry {
    input: TextInput,
    reveal: Reveal,
    /// Typed into since the last wrong answer: the hint stops saying it was wrong.
    edited: bool,
}

impl Drop for Entry {
    fn drop(&mut self) {
        admin::clear(&mut self.input.text);
    }
}

impl Entry {
    fn new(purpose: Purpose) -> Self {
        let title = match purpose {
            Purpose::Unlock => "Device locked",
            Purpose::Confirm => "Password lock",
        };
        let mut input = TextInput::draft(title, "");
        // Avoid reallocating a partly typed secret.
        input.text.reserve(admin::MAX_PASSWORD + 4);
        Self { input, reveal: Reveal::Masked, edited: false }
    }

    fn key(&mut self, key: TypedEvent, kind: Kind) -> Step {
        match key {
            TypedEvent::Esc => return Step::Cancel,
            TypedEvent::Enter if kind.warning(&self.input.text).is_empty() && !kind.busy() => {
                return Step::Submit
            }
            TypedEvent::Enter | TypedEvent::F8 => return Step::Edit,
            TypedEvent::Char(c)
                if c.is_control() || self.input.text.len() > admin::MAX_PASSWORD => {}
            TypedEvent::CtrlChar('u') => {
                self.edited = true;
                admin::clear(&mut self.input.text);
                self.input.clear_line();
                self.input.text.reserve(admin::MAX_PASSWORD + 4);
            }
            _ => {
                self.edited = true;
                apply_typed_to_text_input(&mut self.input, key, false);
            }
        }
        Step::Edit
    }
}

pub struct Panel<'a> {
    pub screen: &'a Root,
    pub window: &'a MinimalSoftwareWindow,
    /// Grabbed by the caller for as long as this runs.
    pub input: &'a mut EvdevSource,
    pub sink: &'a mut PanelOut,
    pub backlight: &'a mut Backlight,
}

impl Panel<'_> {
    /// Ask for the password. True when the right one was given. `public` is the
    /// shell's own frame: drawn again after, and put on the panel unless the lock
    /// stays sealed.
    pub fn ask(&mut self, purpose: Purpose, public: &mut Vec<Gray8>) -> std::io::Result<bool> {
        let screen = self.screen;
        let before = screen.get_screen();
        let modal = (screen.get_modal_lines(), screen.get_modal_left(), screen.get_modal_right());
        let full = Rect::new(0, 0, PANEL_W, PANEL_H);
        let mut entry = Entry::new(purpose);
        self.input.set_ext_passthrough(false);
        self.input.swallow_wake_and_clear();
        let mut last_key = Instant::now();
        // Lit only once the prompt is on the panel, so nothing from before shows.
        let mut lit = false;
        let mut stage = match purpose {
            Purpose::Unlock => Stage::Banner,
            Purpose::Confirm => Stage::Password,
        };
        stage.show(screen);
        screen.set_kb_pressed_slot(-1);
        // Its own buffer, panel-sized from the start: sealed at boot, the shell may
        // not have drawn a frame yet, and the prompt can end before it draws one.
        let mut private = vec![Gray8::default(); usize::from(PANEL_W) * usize::from(PANEL_H)];
        let mut checking: Option<Receiver<bool>> = None;
        let mut retry = false;
        let mut shown_wait = u64::MAX;
        let mut dirty = true;
        let mut accepted = false;
        loop {
            let now = Instant::now();
            if self.input.take_key_activity() {
                last_key = now;
            }
            if !self.input.connected() || now.duration_since(last_key) >= stage.idle() {
                break;
            }
            let wait = if checking.is_some() { 0 } else { security::wait_secs() };
            if wait != shown_wait {
                shown_wait = wait;
                dirty = true;
            }
            if stage == Stage::Banner {
                // The keys that unlock a plain lock bring up the field; any other key
                // only keeps the lock screen lit.
                while self.input.poll_typed().is_some() {}
                let mut unlock = false;
                while let Some(ev) = self.input.poll() {
                    unlock |= ev.down && lock::unlocks(ev.key);
                }
                if unlock {
                    stage = Stage::Password;
                    stage.show(screen);
                    self.input.swallow_wake_and_clear();
                    last_key = now;
                    dirty = true;
                }
            } else if let Some(rx) = checking.as_ref() {
                // Repeated Enter while this answer is checked must not queue another.
                while self.input.poll_typed().is_some() {}
                match rx.try_recv() {
                    Err(TryRecvError::Empty) => {}
                    Ok(true) => {
                        security::note_right();
                        accepted = true;
                        break;
                    }
                    Ok(false) | Err(TryRecvError::Disconnected) => {
                        security::note_wrong();
                        checking = None;
                        retry = true;
                        entry.edited = false;
                        self.input.swallow_wake_and_clear();
                        dirty = true;
                    }
                }
            } else {
                // Navigation keys are typed keys too; only the typed queue is read.
                while self.input.poll().is_some() {}
                let kind = Kind::Unlock {
                    confirm: purpose == Purpose::Confirm,
                    retry: retry && !entry.edited,
                    wait,
                    checking: false,
                };
                let alt = self.input.take_alt(true, now);
                dirty |= entry.reveal.update(true, alt.tapped, alt.held);
                let mut step = Step::Edit;
                while let Some(key) = self.input.poll_typed() {
                    dirty = true;
                    step = entry.key(key, kind);
                    if step != Step::Edit {
                        break;
                    }
                }
                match step {
                    // Back to the lock screen, with the field emptied.
                    Step::Cancel if purpose == Purpose::Unlock => {
                        entry = Entry::new(purpose);
                        retry = false;
                        stage = Stage::Banner;
                        stage.show(screen);
                        self.input.swallow_wake_and_clear();
                        last_key = now;
                        dirty = true;
                    }
                    Step::Cancel => break,
                    Step::Submit => {
                        // A copy is checked, and cleared when it has been. The field
                        // keeps its own, so a long password with one key wrong can be
                        // put right rather than typed again; it is cleared with the
                        // entry when the prompt goes.
                        let mut secret = String::with_capacity(admin::MAX_PASSWORD + 4);
                        secret.push_str(&entry.input.text);
                        let (tx, rx) = mpsc::channel();
                        std::thread::spawn(move || {
                            let _ = tx.send(security::check_password(&mut secret));
                        });
                        checking = Some(rx);
                    }
                    Step::Edit => {}
                }
            }
            let kind = Kind::Unlock {
                confirm: purpose == Purpose::Confirm,
                retry: retry && !entry.edited,
                wait,
                checking: checking.is_some(),
            };
            let cursor = stage == Stage::Password && entry.input.cursor_visible();
            if dirty || cursor != screen.get_kb_cursor_on() {
                kind.apply(screen, &entry.input, entry.reveal, cursor);
                self.window.request_redraw();
                dirty = false;
            }
            slint::platform::update_timers_and_animations();
            if let Some(damage) = render_into(self.window, &mut private) {
                let damage = if lit { damage } else { full };
                self.sink.commit(Frame::new(&private, PANEL_W, PANEL_H), damage)?;
                if !lit {
                    self.backlight.light_for_prompt(now);
                    lit = true;
                }
            }
            self.input.wait(Duration::from_millis(16));
        }
        // An answer still being checked is dropped with its thread's channel; the
        // secret itself is cleared by `check_password` when it is done.
        drop(entry);
        private.fill(Gray8::default());
        self.input.swallow_wake_and_clear();
        screen.set_kb_text("".into());
        screen.set_kb_secret(false);
        screen.set_kb_revealed(false);
        screen.set_kb_peeking(false);
        screen.set_curtain(false);
        screen.set_screen(before);
        screen.set_modal_lines(modal.0);
        screen.set_modal_left(modal.1);
        screen.set_modal_right(modal.2);
        self.window.request_redraw();
        render_into(self.window, public);
        if accepted || purpose == Purpose::Confirm {
            // A shell that has never drawn has no frame to put back yet; its first
            // one follows.
            if public.len() == private.len() {
                self.sink.commit(Frame::new(public, PANEL_W, PANEL_H), full)?;
            }
        } else {
            // Still sealed: the panel is blanked, not left holding the prompt, and
            // goes dark.
            self.sink.commit(Frame::new(&private, PANEL_W, PANEL_H), full)?;
            self.backlight.sleep();
        }
        Ok(accepted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(wait: u64) -> Kind {
        Kind::Unlock { confirm: false, retry: false, wait, checking: false }
    }

    #[test]
    fn enter_needs_a_password_and_no_wait_and_esc_always_cancels() {
        let mut entry = Entry::new(Purpose::Unlock);
        assert_eq!(entry.key(TypedEvent::Enter, kind(0)), Step::Edit, "empty");
        for c in "kali".chars() {
            entry.key(TypedEvent::Char(c), kind(0));
        }
        assert_eq!(entry.key(TypedEvent::Enter, kind(30)), Step::Edit, "waiting");
        assert_eq!(entry.key(TypedEvent::Enter, kind(0)), Step::Submit);
        assert_eq!(entry.key(TypedEvent::Esc, kind(30)), Step::Cancel);
    }

    /// Checking an answer, or paused after too many, is not an error: Enter waits,
    /// and nothing is drawn as a warning, so the text is not shown in red.
    #[test]
    fn a_check_or_a_pause_holds_enter_without_a_warning() {
        let checking = Kind::Unlock { confirm: true, retry: false, wait: 0, checking: true };
        for k in [checking, kind(30)] {
            assert!(k.busy());
            assert_eq!(k.warning("kali"), "");
        }
        assert!(!kind(0).busy());
        let mut entry = Entry::new(Purpose::Confirm);
        for c in "kali".chars() {
            entry.key(TypedEvent::Char(c), kind(0));
        }
        assert_eq!(entry.key(TypedEvent::Enter, checking), Step::Edit);
    }

    /// A wrong answer stays in the field to be put right; once it is typed into,
    /// the hint no longer calls it wrong.
    #[test]
    fn typing_after_a_wrong_answer_counts_as_an_edit() {
        let mut entry = Entry::new(Purpose::Unlock);
        assert!(!entry.edited);
        entry.key(TypedEvent::Enter, kind(0));
        assert!(!entry.edited, "Enter is not an edit");
        entry.key(TypedEvent::Char('k'), kind(0));
        assert!(entry.edited);
    }

    #[test]
    fn the_field_takes_no_more_than_a_password_can_be() {
        let mut entry = Entry::new(Purpose::Confirm);
        for _ in 0..admin::MAX_PASSWORD + 10 {
            entry.key(TypedEvent::Char('z'), kind(0));
        }
        assert_eq!(entry.input.text.len(), admin::MAX_PASSWORD + 1);
        assert_eq!(entry.key(TypedEvent::Enter, kind(0)), Step::Edit, "too long");
        entry.key(TypedEvent::CtrlChar('u'), kind(0));
        assert!(entry.input.text.is_empty());
    }

    #[test]
    fn the_prompt_draws_nothing_of_the_shell_around_it() {
        use flipper_ui::slint_render::{render_frame, FlipperSlintPlatform};
        use slint::{ComponentHandle, Model};
        let window = FlipperSlintPlatform::install();
        let screen = crate::demo::build();
        screen.show().unwrap();
        screen.set_screen(Screen::TextInput);
        // Where the status bar would be: battery, network, the clock.
        let top = |frame: &[Gray8]| {
            let rows = &frame[..usize::from(PANEL_W) * 16];
            rows.iter().all(|p| *p == rows[0])
        };
        let input = TextInput::draft("Device locked", "secret");
        kind(0).apply(&screen, &input, Reveal::Masked, false);
        assert_eq!(screen.get_kb_text(), "******");
        assert!(top(&render_frame(&window).unwrap()), "nothing above the field");
        // The same field over the idle screen has the status bar above it.
        Kind::Text.apply(&screen, &input, Reveal::Masked, false);
        assert!(!top(&render_frame(&window).unwrap()));
        // The lock screen hides that too: the banner and its soft key, and nothing else.
        Stage::Banner.show(&screen);
        assert_eq!(screen.get_modal_lines().row_count(), lock::BANNER.len());
        assert_eq!(screen.get_modal_right(), "Unlock");
        assert!(top(&render_frame(&window).unwrap()), "nothing behind the banner");
        screen.set_curtain(false);
        assert!(!top(&render_frame(&window).unwrap()));
    }
}
