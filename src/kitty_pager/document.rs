use crate::terminal::CellSize;

/// A pre-transmitted Kitty graphics protocol image.
#[derive(Clone)]
pub struct KittyImage {
    /// Unique image ID used for caching and re-placement.
    pub id: u32,
    /// Raw RGBA8 pixel data (row-major).
    pub rgba_data: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    /// If `Some(n)`, scale the image to exactly n terminal columns.
    /// `None` lets the terminal display at natural pixel size.
    pub display_cols: Option<u16>,
}

impl KittyImage {
    /// How many terminal rows the image takes.
    ///
    /// With `display_cols` set the terminal scales the image to that many
    /// columns, preserving its aspect ratio, so its height in pixels on screen
    /// differs from its own.
    pub fn rows(&self, cell: CellSize) -> u32 {
        let height = match self.display_cols {
            Some(cols) => {
                let on_screen = u64::from(self.pixel_height) * scaled_width(cols, cell);
                (on_screen / u64::from(self.pixel_width.max(1))) as u32
            }
            None => self.pixel_height,
        };
        height.div_ceil(cell.height()).max(1)
    }

    /// How many of the image's own pixels, from top to bottom, `rows` terminal
    /// rows of it show.
    pub fn source_height(&self, rows: u32, cell: CellSize) -> u32 {
        match self.display_cols {
            Some(cols) => {
                let on_screen = u64::from(rows) * u64::from(cell.height());
                (on_screen * u64::from(self.pixel_width) / scaled_width(cols, cell)) as u32
            }
            None => rows * cell.height(),
        }
    }

    /// How many terminal columns the image takes.
    pub fn cols(&self, cell: CellSize) -> u16 {
        self.display_cols.unwrap_or_else(|| (self.pixel_width / cell.width()).max(1) as u16)
    }
}

/// Width in pixels on screen of an image scaled to `cols` columns.
fn scaled_width(cols: u16, cell: CellSize) -> u64 {
    u64::from(cols.max(1)) * u64::from(cell.width())
}

/// A single item in a pageable document.
pub enum DocItem {
    /// ANSI-formatted text (may contain newlines and escape sequences).
    Text(String),
    /// An inline image.
    Image(KittyImage),
}

/// A document that can be displayed by the Kitty pager.
pub struct KittyDocument {
    pub items: Vec<DocItem>,
}
