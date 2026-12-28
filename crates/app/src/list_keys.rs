//! Keyboard use of the lists: a cursor row moved with the arrow keys, Home,
//! End and Page Up or Down, and keys that act on that row.
//!
//! GPUI sends a key to the focused element first, then to each element
//! around it. A list takes focus with a `FocusHandle` and names a *key
//! context* ([`CONTEXT`]); bindings for that context fire only while the
//! focus is inside the list. Each binding names an *action*, a small type
//! that the list's `on_action` handlers receive.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

actions!(
    list,
    [
        /// Move the cursor up one row.
        SelectPrev,
        /// Move the cursor down one row.
        SelectNext,
        /// Move the cursor to the first row.
        SelectFirst,
        /// Move the cursor to the last row.
        SelectLast,
        /// Move the cursor up by a screenful.
        SelectPageUp,
        /// Move the cursor down by a screenful.
        SelectPageDown,
        /// Open the cursor's row, as a click does.
        OpenRow,
        /// Check or uncheck the cursor's row.
        ToggleRow,
        /// Delete what the cursor's row shows, after the usual confirmation.
        DeleteRow,
        /// Collapse the cursor's group.
        CollapseRow,
        /// Expand the cursor's group.
        ExpandRow,
    ]
);

/// The key context of a list that has the focus.
pub const CONTEXT: &str = "TugboatList";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("home", SelectFirst, Some(CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(CONTEXT)),
        KeyBinding::new("pageup", SelectPageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", SelectPageDown, Some(CONTEXT)),
        KeyBinding::new("enter", OpenRow, Some(CONTEXT)),
        KeyBinding::new("space", ToggleRow, Some(CONTEXT)),
        KeyBinding::new("delete", DeleteRow, Some(CONTEXT)),
        KeyBinding::new("left", CollapseRow, Some(CONTEXT)),
        KeyBinding::new("right", ExpandRow, Some(CONTEXT)),
    ]);
}

/// A way to move the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Prev,
    Next,
    First,
    Last,
    PageUp,
    PageDown,
}

/// Where the cursor goes from `row` in a list of `len` rows, `page` rows to
/// a screen. With no cursor yet, moving down starts at the top and moving
/// up at the bottom. `None` when the list is empty.
pub fn moved(row: Option<usize>, motion: Motion, len: usize, page: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    let page = page.max(1);
    let row = match (row, motion) {
        (_, Motion::First) => 0,
        (_, Motion::Last) => last,
        (None, Motion::Next | Motion::PageDown) => 0,
        (None, Motion::Prev | Motion::PageUp) => last,
        (Some(row), Motion::Next) => row.saturating_add(1),
        (Some(row), Motion::Prev) => row.saturating_sub(1),
        (Some(row), Motion::PageDown) => row.saturating_add(page),
        (Some(row), Motion::PageUp) => row.saturating_sub(page),
    };
    Some(row.min(last))
}

/// The cursor row, kept on the same item when the rows change: a list
/// updates live, and rows move as containers start, stop or appear.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cursor {
    row: Option<usize>,
    /// The item at the cursor, such as a container's id.
    key: Option<String>,
}

impl Cursor {
    pub fn row(&self) -> Option<usize> {
        self.row
    }

    pub fn set(&mut self, row: usize, key: String) {
        self.row = Some(row);
        self.key = Some(key);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// After the rows change, given each row's key: move to the row with
    /// the same key, or, when its item is gone, stay at the same place,
    /// within the list, on whatever is there now. With no cursor yet, it
    /// starts on the first row.
    pub fn follow(&mut self, keys: &[&str]) {
        // A list with rows always has a cursor, at the top to begin with.
        let row = self.row.unwrap_or_default();
        let row = self
            .key
            .as_deref()
            .and_then(|key| keys.iter().position(|candidate| *candidate == key))
            .unwrap_or(row);
        match keys.len().checked_sub(1) {
            None => self.clear(),
            Some(last) => {
                let row = row.min(last);
                self.set(row, keys[row].to_owned());
            }
        }
    }
}

/// A list's focus, scroll position and cursor.
pub struct ListKeys {
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    pub cursor: Cursor,
    /// Whether the list had the focus when its page last rendered.
    focused: bool,
    /// The key of an item to put the cursor on once it is listed, such as
    /// one just created, which the watch reports a moment later.
    wanted: Option<String>,
}

impl ListKeys {
    pub fn new(cx: &mut App) -> Self {
        Self {
            // A tab stop, so Tab reaches the list after the controls above
            // it, as it does a button.
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            cursor: Cursor::default(),
            focused: false,
            wanted: None,
        }
    }

    /// Make a new `ListKeys`, and render `T` again whenever the focus moves
    /// into or out of its list, so the cursor appears and disappears.
    pub fn watched<T: 'static>(window: &mut Window, cx: &mut Context<T>) -> Self {
        let keys = Self::new(cx);
        cx.on_focus_in(&keys.focus, window, |_, _, cx| cx.notify())
            .detach();
        cx.on_focus_out(&keys.focus, window, |_, _, _, cx| cx.notify())
            .detach();
        keys
    }

    /// Put the cursor on the item with `key` when it next appears in the
    /// rows given to `follow`. A newer call replaces an older one.
    pub fn select_when_listed(&mut self, key: String) {
        self.wanted = Some(key);
    }

    /// After the rows change, given each row's key: the cursor follows its
    /// item (`Cursor::follow`), or moves to the item asked for with
    /// `select_when_listed` once it is there, scrolled into view.
    pub fn follow(&mut self, keys: &[&str]) {
        let wanted = self
            .wanted
            .as_deref()
            .and_then(|wanted| keys.iter().position(|key| *key == wanted));
        match wanted {
            Some(row) => {
                self.wanted = None;
                self.cursor.set(row, keys[row].to_owned());
                self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            }
            None => self.cursor.follow(keys),
        }
    }

    /// Note whether the list has the focus. Call it as the page renders:
    /// the rows are drawn later, when GPUI cannot yet tell.
    pub fn update_focus(&mut self, window: &Window, cx: &App) {
        self.focused = self.focus.contains_focused(window, cx);
    }

    /// Rows that fit in the list's height, for Page Up and Page Down.
    fn page(&self) -> usize {
        let state = self.scroll.0.borrow();
        let height = state.base_handle.bounds().size.height;
        let row = state
            .last_item_size
            .map(|size| size.item.height)
            .unwrap_or_default();
        if row <= px(0.) {
            return 10;
        }
        ((height / row).floor() as usize).max(1)
    }

    /// Move the cursor, scrolling its row into view. Returns the new row.
    pub fn step(&mut self, motion: Motion, len: usize) -> Option<usize> {
        let row = moved(self.cursor.row(), motion, len, self.page())?;
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        Some(row)
    }

    /// Whether the cursor should be drawn: only while the list has the
    /// focus, so it does not linger after mouse use elsewhere.
    pub fn shows_cursor(&self, row: usize) -> bool {
        self.focused && self.cursor.row() == Some(row)
    }
}

/// A row as drawn with the cursor on it, or as it is: highlighted, with a
/// bar at the left edge in the theme's active-row colour, drawn over the row so
/// the columns do not shift.
pub fn mark_row(row: AnyElement, cursor: bool, cx: &App) -> AnyElement {
    if !cursor {
        return row;
    }
    let theme = cx.theme();
    div()
        .relative()
        .w_full()
        .bg(theme.list_active)
        .child(row)
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(3.))
                .bg(theme.list_active_border),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Cursor, Motion, moved};

    #[test]
    fn moves_within_the_list() {
        assert_eq!(moved(None, Motion::Next, 0, 10), None);
        assert_eq!(moved(None, Motion::Next, 5, 10), Some(0));
        assert_eq!(moved(None, Motion::Prev, 5, 10), Some(4));
        assert_eq!(moved(Some(0), Motion::Prev, 5, 10), Some(0));
        assert_eq!(moved(Some(4), Motion::Next, 5, 10), Some(4));
        assert_eq!(moved(Some(2), Motion::PageDown, 50, 10), Some(12));
        assert_eq!(moved(Some(45), Motion::PageDown, 50, 10), Some(49));
        assert_eq!(moved(Some(5), Motion::PageUp, 50, 10), Some(0));
        assert_eq!(moved(Some(7), Motion::First, 50, 10), Some(0));
        assert_eq!(moved(Some(7), Motion::Last, 50, 10), Some(49));
        // A list taller than its rows gives a page of at least one.
        assert_eq!(moved(Some(1), Motion::PageDown, 5, 0), Some(2));
        // A cursor past the end, from a list that shrank, comes back.
        assert_eq!(moved(Some(9), Motion::Prev, 5, 10), Some(4));
    }

    #[test]
    fn the_cursor_follows_its_item() {
        let mut cursor = Cursor::default();
        cursor.set(1, "b".to_owned());
        cursor.follow(&["c", "a", "b"]);
        assert_eq!(cursor.row(), Some(2));

        // Gone: the same place, within the list, on the item now there,
        // which it then follows.
        cursor.follow(&["c", "a"]);
        assert_eq!(cursor.row(), Some(1));
        cursor.follow(&["a", "x", "c"]);
        assert_eq!(cursor.row(), Some(0));
        cursor.follow(&[]);
        assert_eq!(cursor.row(), None);

        // Rows give a cursor on the first.
        let mut fresh = Cursor::default();
        fresh.follow(&["a", "b"]);
        assert_eq!(fresh.row(), Some(0));
    }
}
