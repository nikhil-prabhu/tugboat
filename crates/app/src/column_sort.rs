//! Which column a table is sorted by, and which way.

use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnSort<C> {
    pub column: C,
    pub descending: bool,
}

impl<C: Copy + PartialEq> ColumnSort<C> {
    pub fn ascending(column: C) -> Self {
        Self {
            column,
            descending: false,
        }
    }

    /// After a click on a header: the same column turns around; another
    /// starts in its natural direction, such as largest or newest first.
    pub fn clicked(self, column: C, starts_descending: bool) -> Self {
        if column == self.column {
            Self {
                column,
                descending: !self.descending,
            }
        } else {
            Self {
                column,
                descending: starts_descending,
            }
        }
    }

    /// `ordering`, turned around when descending.
    pub fn directed(self, ordering: Ordering) -> Ordering {
        if self.descending {
            ordering.reverse()
        } else {
            ordering
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_turns_the_column_or_picks_another() {
        let sort = ColumnSort::ascending('a');
        assert!(sort.clicked('a', false).descending);
        assert!(sort.clicked('b', true).descending);
        assert!(!sort.clicked('b', false).descending);
        assert_eq!(sort.clicked('b', false).column, 'b');
        assert_eq!(
            sort.clicked('a', false).directed(Ordering::Less),
            Ordering::Greater
        );
    }
}
