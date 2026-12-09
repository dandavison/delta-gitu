//! A markdown file's images, drawn as sixel graphics in the file view, under the line that links
//! to them alone (`![alt](path)`), in blank rows made for them.
//!
//! The screen is text, redrawn whole on each frame, which writes over the image's cells; so each
//! frame draws each image again after the text, cut to the rows of it that are on screen.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::SystemTime;

use crate::items::{Item, RenderedRow};

/// The size of a cell in pixels, as the terminal last reported it. It is global, as the rows an
/// image takes are worked out where the terminal isn't at hand. A test terminal sets
/// [`TEST_CELL`] for every test, so tests can't use different sizes.
static CELL_PIXELS: Mutex<Option<(u16, u16)>> = Mutex::new(None);

/// The size of a test terminal's cells in pixels.
pub(crate) const TEST_CELL: (u16, u16) = (10, 20);

/// Record the size of the terminal's cells in pixels, from its size in cells and in pixels.
/// A terminal that doesn't report its size in pixels says 0.
pub(crate) fn set_cell_pixels(cells: (u16, u16), pixels: (u16, u16)) {
    let cell = (cells.0 > 0 && cells.1 > 0 && pixels.0 > 0 && pixels.1 > 0)
        .then(|| (pixels.0 / cells.0, pixels.1 / cells.1))
        .filter(|&(w, h)| w > 0 && h > 0);
    *CELL_PIXELS.lock().unwrap_or_else(|e| e.into_inner()) = cell;
}

fn cell_pixels() -> Option<(u16, u16)> {
    *CELL_PIXELS.lock().unwrap_or_else(|e| e.into_inner())
}

/// An image decoded and scaled to the cells it is drawn in.
pub(crate) struct Image {
    pixels: image::RgbaImage,
    /// The height of a cell in pixels, when the image was scaled.
    cell_height: u32,
    /// How many rows of cells it takes.
    pub(crate) rows: u16,
    /// The sixel for each run of its rows drawn, by its first row and how many.
    sixels: RefCell<HashMap<(u16, u16), Rc<String>>>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.pixels.width())
            .field("height", &self.pixels.height())
            .field("rows", &self.rows)
            .finish()
    }
}

impl Image {
    /// The sixel drawing `rows` of the image's rows of cells, from `first_row`.
    pub(crate) fn sixel(&self, first_row: u16, rows: u16) -> Result<Rc<String>, String> {
        if let Some(sixel) = self.sixels.borrow().get(&(first_row, rows)) {
            return Ok(Rc::clone(sixel));
        }
        let top = u32::from(first_row) * self.cell_height;
        let height = (u32::from(rows) * self.cell_height).min(self.pixels.height() - top);
        let width = self.pixels.width();
        let crop = image::imageops::crop_imm(&self.pixels, 0, top, width, height).to_image();
        let sixel = icy_sixel::sixel_string(
            crop.as_raw(),
            width as i32,
            height as i32,
            icy_sixel::PixelFormat::RGBA8888,
            icy_sixel::DiffusionMethod::Stucki,
            icy_sixel::MethodForLargest::Auto,
            icy_sixel::MethodForRep::Auto,
            icy_sixel::Quality::HIGH,
        )
        .map_err(|e| format!("Couldn't encode an image as sixel: {e}"))?;
        let sixel = Rc::new(sixel);
        self.sixels
            .borrow_mut()
            .insert((first_row, rows), Rc::clone(&sixel));
        Ok(sixel)
    }
}

/// One row of cells of an image, on a row of the screen made for it.
#[derive(Clone, Debug)]
pub(crate) struct ImageRow {
    pub(crate) image: Rc<Image>,
    pub(crate) row: u16,
}

/// The path of the image `line` links to, if it is a markdown image alone on its line, linking to
/// a local file: `![alt](path)`, where the path may be URL-encoded.
fn image_link(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("![")?;
    let (_alt, rest) = rest.split_once("](")?;
    let target = rest.strip_suffix(')')?;
    // A title may follow the path: `![alt](path "title")`.
    let path = target.split_whitespace().next()?;
    if path.contains("://") || path.starts_with("data:") {
        return None;
    }
    Some(percent_decoded(path))
}

fn percent_decoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = s
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

type CacheKey = (PathBuf, Option<SystemTime>, (u16, u16), u16, u16);

thread_local! {
    /// Images decoded, as the rows are built again and again: as they arrive, on each refresh,
    /// and on each resize.
    static IMAGES: RefCell<HashMap<CacheKey, Rc<Image>>> = RefCell::new(HashMap::new());
}

/// The image at `path`, scaled down to fit `cols` by `rows` cells of `cell` pixels.
fn load(path: &Path, cell: (u16, u16), cols: u16, rows: u16) -> Result<Rc<Image>, String> {
    let modified = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(|e| e.to_string())?;
    let key = (path.to_owned(), Some(modified), cell, cols, rows);
    if let Some(image) = IMAGES.with(|images| images.borrow().get(&key).cloned()) {
        return Ok(image);
    }
    let decoded = image::open(path).map_err(|e| e.to_string())?.to_rgba8();
    let (cell_w, cell_h) = (u32::from(cell.0), u32::from(cell.1));
    let (max_w, max_h) = (u32::from(cols) * cell_w, u32::from(rows) * cell_h);
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return Err("the image is empty".to_owned());
    }
    let scale = (max_w as f64 / w as f64)
        .min(max_h as f64 / h as f64)
        .min(1.0);
    let pixels = if scale < 1.0 {
        let (w, h) = (
            ((w as f64 * scale) as u32).max(1),
            ((h as f64 * scale) as u32).max(1),
        );
        image::imageops::resize(&decoded, w, h, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let image = Rc::new(Image {
        rows: pixels.height().div_ceil(cell_h) as u16,
        cell_height: cell_h,
        pixels,
        sixels: RefCell::new(HashMap::new()),
    });
    IMAGES.with(|images| {
        let mut images = images.borrow_mut();
        // Old sizes pile up as the terminal is resized.
        if images.len() > 64 {
            images.clear();
        }
        images.insert(key, Rc::clone(&image));
    });
    Ok(image)
}

/// `items`, a markdown file drawn whole from `text`, with blank rows for each image alone on its
/// line below the line (and below the rest of the line, drawn on rows nested under it), or a row
/// saying why the image can't be drawn. An image's path is relative to `dir`. It fits in `size`
/// cells.
pub(crate) fn with_images(
    items: Vec<Item>,
    text: &str,
    dir: &Path,
    size: (u16, u16),
    config: &crate::config::Config,
) -> crate::Res<Vec<Item>> {
    let lines: Vec<&str> = text.lines().collect();
    let images: HashMap<usize, String> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| Some((i, image_link(line.strip_prefix(' ')?)?)))
        .collect();
    if images.is_empty() {
        return Ok(items);
    }
    let Some(cell) = cell_pixels() else {
        return Err(crate::error::Error::LocalPr(
            "inline-images = sixel needs a terminal that reports its size in pixels".to_owned(),
        ));
    };
    let cols = size.0.saturating_sub(2).max(1);
    let max_height = &config.general.inline_image_max_height;
    let percent = max_height
        .strip_suffix('%')
        .and_then(|n| n.trim().parse::<u32>().ok())
        .filter(|&n| (1..=100).contains(&n))
        .ok_or_else(|| {
            crate::error::Error::LocalPr(format!(
                "inline-image-max-height: '{max_height}' is not a percentage from 1% to 100%"
            ))
        })?;
    let rows = ((u32::from(size.1) * percent / 100) as u16)
        .min(size.1.saturating_sub(2))
        .max(1);

    let mut out = Vec::with_capacity(items.len());
    // The rows to put after the line being drawn, and its depth.
    let mut pending: Option<(Vec<Item>, usize)> = None;
    for item in items {
        if let Some((_, depth)) = &pending
            && item.depth <= *depth
        {
            out.extend(pending.take().unwrap().0);
        }
        if let crate::item_data::ItemData::HunkLine { line_i, .. } = &item.data
            && let Some(link) = images.get(line_i)
        {
            let depth = item.depth;
            let below = match load(&dir.join(link), cell, cols, rows) {
                Ok(image) => (0..image.rows)
                    .map(|row| Item {
                        id: item.id,
                        depth: depth + 1,
                        unselectable: true,
                        rendered: Some(Rc::new(RenderedRow::new())),
                        image: Some(ImageRow {
                            image: Rc::clone(&image),
                            row,
                        }),
                        ..Default::default()
                    })
                    .collect(),
                Err(e) => vec![Item {
                    id: item.id,
                    depth: depth + 1,
                    ..crate::items::error_row(config, format!("{link}: {e}"))
                }],
            };
            out.push(item);
            pending = Some((below, depth));
            continue;
        }
        out.push(item);
    }
    if let Some((below, _)) = pending {
        out.extend(below);
    }
    Ok(out)
}

/// Where an image is drawn on screen: its top left cell, and which of its rows.
#[derive(Clone)]
pub(crate) struct Placement {
    pub(crate) image: Rc<Image>,
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) first_row: u16,
    pub(crate) rows: u16,
}

impl PartialEq for Placement {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.image, &other.image)
            && (self.x, self.y, self.first_row, self.rows)
                == (other.x, other.y, other.first_row, other.rows)
    }
}

/// Where the images among `rows`, rows of the screen by how far from its top, are drawn,
/// stopping above row `bottom`.
pub(crate) fn placements<'a>(
    rows: impl Iterator<Item = (u16, Option<&'a ImageRow>)>,
    bottom: u16,
) -> Vec<Placement> {
    let mut placements: Vec<Placement> = vec![];
    for (y, row) in rows {
        if y >= bottom {
            break;
        }
        let Some(row) = row else {
            continue;
        };
        if let Some(last) = placements.last_mut()
            && Rc::ptr_eq(&last.image, &row.image)
            && last.y + last.rows == y
            && last.first_row + last.rows == row.row
        {
            last.rows += 1;
            continue;
        }
        placements.push(Placement {
            image: Rc::clone(&row.image),
            x: 1,
            y,
            first_row: row.row,
            rows: 1,
        });
    }
    placements
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_link_is_an_image_alone_on_its_line_with_a_local_path() {
        assert_eq!(image_link("![a](x/y.png)"), Some("x/y.png".to_owned()));
        assert_eq!(
            image_link("  ![a b](x%20y.png)  "),
            Some("x y.png".to_owned())
        );
        assert_eq!(
            image_link("![a](x.png \"title\")"),
            Some("x.png".to_owned())
        );
        assert_eq!(image_link("see ![a](x.png)"), None);
        assert_eq!(image_link("![a](x.png) and more"), None);
        assert_eq!(image_link("![a](https://example.com/x.png)"), None);
        assert_eq!(image_link("[a](x.png)"), None);
    }
}
