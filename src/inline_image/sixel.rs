//! Sixel encoding of an image whose colors are chosen once, so that any run of its rows can be
//! encoded quickly, as each frame scrolled over an image draws a different run of them.

use std::collections::HashMap;
use std::fmt::Write;

/// The index of a transparent pixel, which isn't drawn.
const TRANSPARENT: u8 = u8::MAX;

/// The most colors an image has: the index past them is [`TRANSPARENT`].
const COLORS: usize = TRANSPARENT as usize;

/// An image as palette indices.
pub(crate) struct Indexed {
    width: usize,
    height: usize,
    palette: Vec<[u8; 3]>,
    pixels: Vec<u8>,
}

/// A color with 5 bits a channel, which the palette is chosen over.
fn bucket([r, g, b]: [u8; 3]) -> usize {
    (usize::from(r >> 3) << 10) | (usize::from(g >> 3) << 5) | usize::from(b >> 3)
}

impl Indexed {
    /// `image` with up to [`COLORS`] colors: the commonest, with 5 bits a channel, each the mean
    /// of the pixels in it, and each other pixel taking the nearest of them. That suits a
    /// screenshot, with few colors; a photograph's gradients show bands, as there is no
    /// dithering. A pixel less than half opaque is transparent.
    pub(crate) fn new(image: &image::RgbaImage) -> Self {
        let opaque = |p: &image::Rgba<u8>| (p.0[3] >= 128).then_some([p.0[0], p.0[1], p.0[2]]);
        // Each bucket's count of pixels and their sums.
        let mut buckets: HashMap<usize, (u64, [u64; 3])> = HashMap::new();
        for rgb in image.pixels().filter_map(opaque) {
            let (count, sums) = buckets.entry(bucket(rgb)).or_default();
            *count += 1;
            for (sum, c) in sums.iter_mut().zip(rgb) {
                *sum += u64::from(c);
            }
        }
        let mut commonest: Vec<(usize, (u64, [u64; 3]))> = buckets.into_iter().collect();
        commonest.sort_by_key(|&(bucket, (count, _))| (std::cmp::Reverse(count), bucket));
        commonest.truncate(COLORS);
        let palette: Vec<[u8; 3]> = commonest
            .iter()
            .map(|(_, (count, sums))| sums.map(|sum| (sum / count) as u8))
            .collect();
        let mut index_of: HashMap<usize, u8> = commonest
            .iter()
            .enumerate()
            .map(|(i, &(bucket, _))| (bucket, i as u8))
            .collect();
        let pixels = image
            .pixels()
            .map(|p| match opaque(p) {
                None => TRANSPARENT,
                Some(rgb) => *index_of
                    .entry(bucket(rgb))
                    .or_insert_with(|| nearest(&palette, rgb)),
            })
            .collect();
        Indexed {
            width: image.width() as usize,
            height: image.height() as usize,
            palette,
            pixels,
        }
    }

    /// The sixel drawing rows `top` to `bottom` of pixels.
    pub(crate) fn sixel(&self, top: usize, bottom: usize) -> String {
        let bottom = bottom.min(self.height);
        let mut out = String::new();
        // P2 = 1: pixels not drawn are left as they are.
        let _ = write!(
            out,
            "\x1bP0;1;0q\"1;1;{};{}",
            self.width,
            bottom.saturating_sub(top)
        );
        for (i, [r, g, b]) in self.palette.iter().enumerate() {
            let percent = |c: &u8| u32::from(*c) * 100 / 255;
            let _ = write!(out, "#{i};2;{};{};{}", percent(r), percent(g), percent(b));
        }
        // Each color's sixels across a band of 6 rows, and the colors in the band.
        let mut sixels: Vec<Vec<u8>> = vec![vec![]; self.palette.len()];
        let mut colors: Vec<usize> = vec![];
        for band in (top..bottom).step_by(6) {
            for y in band..(band + 6).min(bottom) {
                let row = &self.pixels[y * self.width..(y + 1) * self.width];
                for (x, &index) in row.iter().enumerate() {
                    if index == TRANSPARENT {
                        continue;
                    }
                    let bits = &mut sixels[usize::from(index)];
                    if bits.is_empty() {
                        bits.resize(self.width, 0);
                        colors.push(usize::from(index));
                    }
                    bits[x] |= 1 << (y - band);
                }
            }
            for (n, &color) in colors.iter().enumerate() {
                if n > 0 {
                    out.push('$');
                }
                let _ = write!(out, "#{color}");
                runs(&mut out, &sixels[color]);
                sixels[color].clear();
            }
            colors.clear();
            out.push('-');
        }
        out.push_str("\x1b\\");
        out
    }
}

fn nearest(palette: &[[u8; 3]], rgb: [u8; 3]) -> u8 {
    let distance = |p: &[u8; 3]| -> u32 {
        p.iter()
            .zip(rgb)
            .map(|(&a, b)| (i32::from(a) - i32::from(b)).unsigned_abs().pow(2))
            .sum()
    };
    (0..palette.len())
        .min_by_key(|&i| distance(&palette[i]))
        .unwrap_or(0) as u8
}

/// Write `bits`, a row of sixels, with each run of one sixel as a count and the sixel, and
/// trailing blanks left out.
fn runs(out: &mut String, bits: &[u8]) {
    let end = bits.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let mut x = 0;
    while x < end {
        let bit = bits[x];
        let run = bits[x..end].iter().take_while(|&&b| b == bit).count();
        let c = char::from(b'?' + bit);
        if run > 3 {
            let _ = write!(out, "!{run}{c}");
        } else {
            for _ in 0..run {
                out.push(c);
            }
        }
        x += run;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sixel_has_a_color_a_band_and_runs_of_sixels() {
        // 5 by 7 pixels: red, but for a transparent top left pixel.
        let mut image = image::RgbaImage::from_pixel(5, 7, image::Rgba([255, 0, 0, 255]));
        image.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let indexed = Indexed::new(&image);

        assert_eq!(
            indexed.sixel(0, 7),
            "\x1bP0;1;0q\"1;1;5;7#0;2;100;0;0#0}!4~-#0!5@-\x1b\\"
        );
        assert_eq!(
            indexed.sixel(1, 3),
            "\x1bP0;1;0q\"1;1;5;2#0;2;100;0;0#0!5B-\x1b\\"
        );
    }

    #[test]
    fn an_image_with_more_colors_than_a_palette_takes_the_nearest() {
        // 32 levels of red by 32 of green, with 5 bits a channel.
        let image = image::RgbaImage::from_fn(64, 64, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 4) as u8, 128, 255])
        });
        let indexed = Indexed::new(&image);
        assert!(indexed.palette.len() <= COLORS);
        assert!(indexed.pixels.iter().all(|&i| i != TRANSPARENT));
    }
}
