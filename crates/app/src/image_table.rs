//! The Images table: which images show, in what order, and the figures
//! above it. No GPUI state here, so it can be tested on its own.

use std::cmp::Ordering;

use tugboat_engine::Image;

/// What the search box and the switch let through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageFilter {
    /// Matched, ignoring case, against the tags and the id.
    pub query: String,
    /// Only images no container uses.
    pub unused_only: bool,
}

impl ImageFilter {
    pub fn is_active(&self) -> bool {
        !self.query.trim().is_empty() || self.unused_only
    }

    fn matches(&self, image: &Image, in_use: usize) -> bool {
        if self.unused_only && in_use > 0 {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        query.is_empty()
            || image.id.to_lowercase().contains(&query)
            || image.name().to_lowercase().contains(&query)
            || image
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(&query))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageSortColumn {
    Tag,
    Size,
    Created,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSort {
    pub column: ImageSortColumn,
    pub descending: bool,
}

impl Default for ImageSort {
    fn default() -> Self {
        Self {
            column: ImageSortColumn::Tag,
            descending: false,
        }
    }
}

impl ImageSort {
    /// After a click on a header: the same column turns around; another
    /// starts A to Z for tags, largest or newest first otherwise.
    pub fn clicked(self, column: ImageSortColumn) -> Self {
        if column == self.column {
            Self {
                column,
                descending: !self.descending,
            }
        } else {
            Self {
                column,
                descending: column != ImageSortColumn::Tag,
            }
        }
    }

    fn order(self, a: &Image, b: &Image) -> Ordering {
        let by_column = match self.column {
            // Dangling images, named `<none>`, go after the tagged ones.
            ImageSortColumn::Tag => a
                .is_dangling()
                .cmp(&b.is_dangling())
                .then_with(|| a.name().to_lowercase().cmp(&b.name().to_lowercase())),
            ImageSortColumn::Size => a.size.cmp(&b.size),
            ImageSortColumn::Created => a.created.cmp(&b.created),
        };
        let by_column = if self.descending {
            by_column.reverse()
        } else {
            by_column
        };
        by_column.then_with(|| a.id.cmp(&b.id))
    }
}

/// The rows: indices into `images` that pass `filter`, in `sort` order.
/// `in_use` gives each image's container count.
pub fn image_rows(
    images: &[Image],
    in_use: impl Fn(&Image) -> usize,
    filter: &ImageFilter,
    sort: ImageSort,
) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..images.len())
        .filter(|&ix| filter.matches(&images[ix], in_use(&images[ix])))
        .collect();
    rows.sort_by(|&a, &b| sort.order(&images[a], &images[b]));
    rows
}

/// The figures above the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageTotals {
    pub count: usize,
    pub size: u64,
    pub dangling: usize,
    pub dangling_size: u64,
}

pub fn totals(images: &[Image]) -> ImageTotals {
    let dangling = images.iter().filter(|image| image.is_dangling());
    ImageTotals {
        count: images.len(),
        size: images.iter().map(|image| image.size).sum(),
        dangling: dangling.clone().count(),
        dangling_size: dangling.map(|image| image.size).sum(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    fn image(id: &str, tags: &[&str], size: u64, created: u64) -> Image {
        Image {
            id: id.to_owned(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            digests: Vec::new(),
            size,
            created: Some(UNIX_EPOCH + Duration::from_secs(created)),
            page: None,
        }
    }

    fn images() -> Vec<Image> {
        vec![
            image("sha256:c", &["redis:7"], 30, 3),
            image("sha256:a", &[], 50, 1),
            image("sha256:b", &["Alpine:3", "alpine:latest"], 10, 2),
        ]
    }

    fn names(images: &[Image], rows: &[usize]) -> Vec<String> {
        rows.iter().map(|&ix| images[ix].name()).collect()
    }

    #[test]
    fn sorts_by_tag_size_and_age() {
        let images = images();
        let rows = |sort| image_rows(&images, |_| 0, &ImageFilter::default(), sort);
        // Dangling last, case ignored.
        assert_eq!(
            names(&images, &rows(ImageSort::default())),
            ["Alpine:3", "redis:7", "<none>"]
        );
        let largest = ImageSort::default().clicked(ImageSortColumn::Size);
        assert_eq!(
            names(&images, &rows(largest)),
            ["<none>", "redis:7", "Alpine:3"]
        );
        let newest = ImageSort::default().clicked(ImageSortColumn::Created);
        assert_eq!(
            names(&images, &rows(newest)),
            ["redis:7", "Alpine:3", "<none>"]
        );
        assert!(!newest.clicked(ImageSortColumn::Created).descending);
    }

    #[test]
    fn filters_by_text_and_use() {
        let images = images();
        let filter = ImageFilter {
            query: "LATEST".to_owned(),
            unused_only: false,
        };
        let rows = image_rows(&images, |_| 0, &filter, ImageSort::default());
        assert_eq!(names(&images, &rows), ["Alpine:3"]);

        let unused = ImageFilter {
            query: String::new(),
            unused_only: true,
        };
        let in_use = |image: &Image| usize::from(image.id == "sha256:c");
        let rows = image_rows(&images, in_use, &unused, ImageSort::default());
        assert_eq!(names(&images, &rows), ["Alpine:3", "<none>"]);
    }

    #[test]
    fn adds_up_the_totals() {
        let totals = totals(&images());
        assert_eq!(totals.count, 3);
        assert_eq!(totals.size, 90);
        assert_eq!((totals.dangling, totals.dangling_size), (1, 50));
    }
}
