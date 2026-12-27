//! The terminal panel's tabs as plain data: which tab a container's
//! Terminal button focuses, which tab is active after one closes, and what
//! each tab says. No GPUI here, so it can be tested on its own.

/// How a tab's shell ended, once it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnd {
    /// The shell exited, with its code when Docker knows it.
    Exited(Option<i32>),
    /// The shell could not start, or failed; the message says why.
    Failed(String),
}

/// Identifies a tab for as long as it is open; indices shift when tabs close.
pub type TabId = u64;

#[derive(Debug)]
pub struct TabEntry<T> {
    pub id: TabId,
    pub container_id: String,
    pub container_name: String,
    /// Which shell in this container it is: 1 for the first one opened.
    pub number: usize,
    pub ended: Option<SessionEnd>,
    /// The container was deleted while the tab was open.
    pub deleted: bool,
    pub payload: T,
}

impl<T> TabEntry<T> {
    pub fn is_live(&self) -> bool {
        self.ended.is_none() && !self.deleted
    }

    /// The tab's title: the container's name, numbered from the second
    /// shell in the same container on.
    pub fn title(&self) -> String {
        match self.number {
            1 => self.container_name.clone(),
            n => format!("{} ({n})", self.container_name),
        }
    }

    /// A word on how the shell ended, for the tab, if it has.
    pub fn note(&self) -> Option<String> {
        if self.deleted {
            return Some("deleted".to_owned());
        }
        match &self.ended {
            None => None,
            Some(SessionEnd::Exited(Some(code))) => Some(format!("exited {code}")),
            Some(SessionEnd::Exited(None)) => Some("ended".to_owned()),
            Some(SessionEnd::Failed(_)) => Some("failed".to_owned()),
        }
    }
}

/// The open tabs, in order, and the active one.
#[derive(Debug)]
pub struct TabList<T> {
    tabs: Vec<TabEntry<T>>,
    active: Option<TabId>,
    next_id: TabId,
}

impl<T> Default for TabList<T> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
            next_id: 1,
        }
    }
}

impl<T> TabList<T> {
    pub fn tabs(&self) -> &[TabEntry<T>] {
        &self.tabs
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn active(&self) -> Option<&TabEntry<T>> {
        let active = self.active?;
        self.tabs.iter().find(|tab| tab.id == active)
    }

    pub fn get(&self, id: TabId) -> Option<&TabEntry<T>> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    #[cfg(test)]
    pub fn get_mut(&mut self, id: TabId) -> Option<&mut TabEntry<T>> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut TabEntry<T>> {
        self.tabs.iter_mut()
    }

    /// The tab a container's Terminal button should show: its newest live
    /// shell, if it has one.
    pub fn live_for(&self, container_id: &str) -> Option<TabId> {
        self.tabs
            .iter()
            .rev()
            .find(|tab| tab.container_id == container_id && tab.is_live())
            .map(|tab| tab.id)
    }

    /// Add a tab after the others and make it active.
    pub fn open(&mut self, container_id: &str, container_name: &str, payload: T) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        // Number past the highest open shell of this container, so two
        // tabs never share a title.
        let number = self
            .tabs
            .iter()
            .filter(|tab| tab.container_id == container_id)
            .map(|tab| tab.number)
            .max()
            .map_or(1, |highest| highest + 1);
        self.tabs.push(TabEntry {
            id,
            container_id: container_id.to_owned(),
            container_name: container_name.to_owned(),
            number,
            ended: None,
            deleted: false,
            payload,
        });
        self.active = Some(id);
        id
    }

    /// Make `id` the active tab, if it is open.
    pub fn activate(&mut self, id: TabId) {
        if self.get(id).is_some() {
            self.active = Some(id);
        }
    }

    /// Close `id` and return its entry. Closing the active tab activates
    /// the one after it, or before it when it was the last.
    pub fn close(&mut self, id: TabId) -> Option<TabEntry<T>> {
        let ix = self.tabs.iter().position(|tab| tab.id == id)?;
        let entry = self.tabs.remove(ix);
        if self.active == Some(id) {
            let next = self.tabs.get(ix).or_else(|| self.tabs.last());
            self.active = next.map(|tab| tab.id);
        }
        Some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionEnd, TabList};

    #[test]
    fn the_terminal_button_finds_the_newest_live_shell() {
        let mut tabs = TabList::default();
        let first = tabs.open("a", "web", ());
        let second = tabs.open("a", "web", ());
        tabs.open("b", "db", ());
        assert_eq!(tabs.live_for("a"), Some(second));

        tabs.get_mut(second).expect("tab").ended = Some(SessionEnd::Exited(Some(0)));
        assert_eq!(tabs.live_for("a"), Some(first));
        tabs.get_mut(first).expect("tab").deleted = true;
        assert_eq!(tabs.live_for("a"), None);
        assert_eq!(tabs.live_for("c"), None);
    }

    #[test]
    fn closing_the_active_tab_activates_its_neighbour() {
        let mut tabs = TabList::default();
        let a = tabs.open("a", "a", ());
        let b = tabs.open("b", "b", ());
        let c = tabs.open("c", "c", ());

        tabs.activate(b);
        tabs.close(b);
        assert_eq!(tabs.active().map(|t| t.id), Some(c), "the one after");
        tabs.close(c);
        assert_eq!(tabs.active().map(|t| t.id), Some(a), "the one before");

        let d = tabs.open("d", "d", ());
        tabs.activate(a);
        tabs.close(d);
        assert_eq!(tabs.active().map(|t| t.id), Some(a), "unchanged");
        tabs.close(a);
        assert!(tabs.active().is_none());
        assert!(tabs.is_empty());
    }

    #[test]
    fn tabs_are_titled_and_noted() {
        let mut tabs = TabList::default();
        let first = tabs.open("a", "web", ());
        let second = tabs.open("a", "web", ());
        assert_eq!(tabs.get(first).expect("tab").title(), "web");
        assert_eq!(tabs.get(second).expect("tab").title(), "web (2)");

        // Numbers are not reused while a higher one is open.
        tabs.close(first);
        let third = tabs.open("a", "web", ());
        assert_eq!(tabs.get(third).expect("tab").title(), "web (3)");

        let tab = tabs.get_mut(third).expect("tab");
        assert_eq!(tab.note(), None);
        tab.ended = Some(SessionEnd::Exited(Some(130)));
        assert_eq!(tab.note().as_deref(), Some("exited 130"));
        tab.deleted = true;
        assert_eq!(tab.note().as_deref(), Some("deleted"));
    }
}
