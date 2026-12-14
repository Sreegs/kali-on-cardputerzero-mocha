//! A dropdown on a menu row: a framed list of the row's values, opened from a
//! row that shows the value in use and carries the drill-in bar.
//!
//! The list is our own `MenuDrop` (ui/menu_drop.slint) rather than upstream's
//! `DropPicker`, whose chip grows out of a `DropLine`: the shell's list rows show
//! their value as plain status, and the popup is one framed panel over that value.

use flipper_ui::font::tw;
use flipper_ui::theme::{count, metric, PANEL_H};
use flipper_ui::ui::{MenuDropItem, Root};

/// What the dropdown chooses. Each has its own options, and its own way of taking
/// one: the caller acts on [`Open::pick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Settings > Security > Unlock With.
    Unlock,
    /// Settings > Security > SSH.
    Ssh,
    /// Settings > Security > sudo.
    Sudo,
}

/// What each SSH entry sets, in the order of [`Choice::options`].
pub const SSH_AT: [super::security::Ssh; 3] =
    [super::security::Ssh::Password, super::security::Ssh::Keys, super::security::Ssh::Off];
/// Whether each sudo entry needs no password, in the order of [`Choice::options`].
pub const SUDO_OPEN_AT: [bool; 2] = [true, false];

impl Choice {
    pub fn options(self) -> &'static [&'static str] {
        match self {
            // As the lock screen puts it.
            Choice::Unlock => &["TAB or ENTER", "Password"],
            // As the Security status puts it.
            Choice::Ssh => &["Password login", "Keys only", "OFF"],
            Choice::Sudo => &["No password", "Asks password"],
        }
    }

    /// The option in use now. `None` while the device is still being looked at:
    /// SSH and sudo are found on a thread, and found again after each change.
    pub fn current(self) -> Option<usize> {
        use super::security::audit;
        match self {
            Choice::Unlock => Some(match super::security::unlock() {
                super::security::Unlock::Keys => 0,
                super::security::Unlock::Password => 1,
            }),
            Choice::Ssh => {
                audit().and_then(|a| a.ssh).and_then(|ssh| SSH_AT.iter().position(|&at| at == ssh))
            }
            Choice::Sudo => audit()
                .and_then(|a| a.sudo_open)
                .and_then(|open| SUDO_OPEN_AT.iter().position(|&at| at == open)),
        }
    }

    /// The row's value, as its chip shows it.
    pub fn status(self) -> String {
        self.current().map_or("Checking", |at| self.options()[at]).to_string()
    }
}

/// An open dropdown, on the menu row it was opened from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub choice: Choice,
    /// The row, in the menu's own numbering.
    pub row: usize,
    /// The option the selector is on.
    pub at: usize,
    /// The option in use when it opened: what it shows as in use, and what a pick
    /// is a change from. A look at the device that comes in while it is open
    /// changes neither.
    pub was: usize,
}

impl Open {
    /// `None` while the option in use is not known yet: nothing can be picked
    /// against it.
    pub fn new(choice: Choice, row: usize) -> Option<Self> {
        let was = choice.current()?;
        Some(Self { choice, row, at: was, was })
    }

    /// Up and down move the selector, and stop at the ends: two options are not
    /// worth wrapping around, and a stop says where the list ends.
    pub fn step(&mut self, down: bool) -> bool {
        let last = self.choice.options().len() - 1;
        let to = if down { (self.at + 1).min(last) } else { self.at.saturating_sub(1) };
        let moved = to != self.at;
        self.at = to;
        moved
    }

    /// The option chosen, or `None` when it is the one already in use.
    pub fn pick(&self) -> Option<usize> {
        (self.at != self.was).then_some(self.at)
    }
}

/// Where an open dropdown's frame goes on the panel, and its row's selector, which
/// the wash leaves clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub row_x: i32,
    pub row_y: i32,
    pub row_w: i32,
    pub row_h: i32,
}

/// How tall a dropdown of `n` options is.
pub fn height(n: usize) -> i32 {
    n as i32 * metric::MENU_DROP_ITEM_H + 2 * metric::MENU_DROP_PAD
}

/// Lays `open` out over its row of a list scrolled to `scroll`, `total` rows long,
/// in a submenu (with a breadcrumb) or not. It opens on the row's value, inside the
/// row's selector and just left of the drill-in bar, which stays in view beside it;
/// moved up as far as it has to be to clear the soft buttons.
pub fn layout(open: &Open, scroll: i32, total: i32, submenu: bool) -> Layout {
    let top = if submenu { metric::SUBMENU_CONTAINER_Y } else { metric::LIST_CONTAINER_Y };
    let row_y = top + (open.row as i32 - scroll) * (metric::MENU_LINE_H + 1);
    let sel_w = if total > count::LIST_VISIBLE_ROWS {
        metric::SELECTOR_W_SCROLL
    } else {
        metric::SELECTOR_W_FULL
    };
    let sel_y = row_y + metric::SELECTOR_Y_OFFSET;
    let options = open.choice.options();
    let widest = options.iter().map(|o| tw(o)).max().unwrap_or(0);
    let w =
        (metric::MENU_DROP_TEXT_X + widest + metric::MENU_DROP_PAD_R).max(metric::MENU_DROP_MIN_W);
    let h = height(options.len());
    // The frame's shadow is a pixel below it, and has to clear the soft buttons too.
    let floor = PANEL_H as i32 - metric::BUTTON_H - 1;
    let y = (sel_y + metric::MENU_DROP_GAP + 1).min(floor - h);
    let right = metric::SELECTOR_X + sel_w - metric::CARD_CHEVRON_W - metric::MENU_DROP_GAP;
    // The selector's drop shadow is a pixel below it and to its right.
    Layout {
        x: right - w,
        y,
        w,
        h,
        row_x: metric::SELECTOR_X,
        row_y: sel_y,
        row_w: sel_w + 1,
        row_h: metric::SELECTOR_H + 1,
    }
}

/// Puts `open` on the screen, or takes the dropdown away.
pub fn show(screen: &Root, open: Option<&Open>) {
    let Some(open) = open else {
        screen.set_drop_open(false);
        return;
    };
    let submenu = !screen.get_breadcrumb().is_empty();
    let l = layout(open, screen.get_scroll(), screen.get_total(), submenu);
    let current = open.was;
    let items: Vec<MenuDropItem> = open
        .choice
        .options()
        .iter()
        .enumerate()
        .map(|(i, o)| MenuDropItem { text: (*o).into(), current: i == current })
        .collect();
    screen.set_drop_items(slint::ModelRc::new(slint::VecModel::from(items)));
    screen.set_drop_x(l.x as f32);
    screen.set_drop_y(l.y as f32);
    screen.set_drop_w(l.w as f32);
    screen.set_drop_selected(open.at as i32);
    screen.set_drop_row_x(l.row_x as f32);
    screen.set_drop_row_y(l.row_y as f32);
    screen.set_drop_row_w(l.row_w as f32);
    screen.set_drop_row_h(l.row_h as f32);
    screen.set_drop_open(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_entry_has_one_value() {
        assert_eq!(SSH_AT.len(), Choice::Ssh.options().len());
        assert_eq!(SUDO_OPEN_AT.len(), Choice::Sudo.options().len());
        assert_eq!(Choice::Ssh.options()[0], "Password login");
        assert_eq!(SSH_AT[0], super::super::security::Ssh::Password);
        assert_eq!(Choice::Sudo.options()[1], "Asks password");
        assert!(!SUDO_OPEN_AT[1]);
    }

    fn open(row: usize) -> Open {
        Open { choice: Choice::Unlock, row, at: 0, was: 0 }
    }

    #[test]
    fn the_selector_stops_at_both_ends() {
        let mut o = open(1);
        assert!(!o.step(false));
        assert!(o.step(true));
        assert_eq!(o.at, 1);
        assert!(!o.step(true));
        assert_eq!(o.at, 1);
    }

    /// It opens on the row's value, inside the selector and clear of the drill-in bar.
    #[test]
    fn it_opens_on_the_rows_value() {
        let l = layout(&open(1), 0, 9, true);
        let row_y = metric::SUBMENU_CONTAINER_Y + metric::MENU_LINE_H + 1;
        assert!(l.y >= row_y + metric::SELECTOR_Y_OFFSET && l.y < row_y + metric::MENU_LINE_H);
        let bar = metric::SELECTOR_X + metric::SELECTOR_W_SCROLL - metric::CARD_CHEVRON_W;
        assert!(l.x + l.w < bar);
        assert!(l.w >= metric::MENU_DROP_MIN_W);
    }

    /// Low in the list it moves up rather than covering the soft buttons.
    #[test]
    fn it_moves_up_clear_of_the_soft_buttons() {
        let last = count::LIST_VISIBLE_ROWS as usize - 1;
        let l = layout(&open(last), 0, 9, true);
        assert!(l.y + l.h <= PANEL_H as i32 - metric::BUTTON_H);
    }
}
