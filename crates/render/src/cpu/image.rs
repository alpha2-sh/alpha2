//! Pictures the CPU renderer keeps: node results and lent source pictures.

use std::ops::Range;
use std::sync::{Arc, Weak};

use super::frames::{FramePool, HalfPixel};
use super::half;
use crate::{RenderError, RenderSize};

/// A rectangle of pixels: `x..x + width` by `y..y + height`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub(crate) struct PixelBox {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl PixelBox {
    pub(crate) const EMPTY: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    pub(crate) const fn whole(size: RenderSize) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        }
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub(crate) const fn right(self) -> u32 {
        self.x + self.width
    }

    pub(crate) const fn bottom(self) -> u32 {
        self.y + self.height
    }

    pub(crate) fn pixels(self) -> usize {
        self.width as usize * self.height as usize
    }

    pub(crate) const fn contains(self, x: u32, y: u32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    /// The pixels both hold; empty when they do not meet.
    pub(crate) fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            return Self::EMPTY;
        }
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    /// The smallest box holding both; an empty box adds nothing.
    pub(crate) fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            width: self.right().max(other.right()) - x,
            height: self.bottom().max(other.bottom()) - y,
        }
    }

    /// Grown by `margin` pixels on every side, kept inside `size`.
    pub(crate) fn expand(self, margin: u32, size: RenderSize) -> Self {
        if self.is_empty() {
            return self;
        }
        let x = self.x.saturating_sub(margin);
        let y = self.y.saturating_sub(margin);
        let right = self.right().saturating_add(margin).min(size.width);
        let bottom = self.bottom().saturating_add(margin).min(size.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// Storage of a picture's premultiplied sRGB RGBA.
#[derive(Clone, Debug)]
pub(crate) enum Pixels {
    /// Half-float bits, as the `Rgba16Float` intermediate holds them.
    Half(Vec<[u16; 4]>),
    /// 8-bit codes, as an `Rgba8Unorm` texture holds them.
    Unorm8(Vec<[u8; 4]>),
}

/// A CPU picture of premultiplied sRGB RGBA, like every GPU intermediate.
///
/// Only the content rectangle is stored; everything outside is transparent, so a small label on
/// a large canvas stores only the label.
#[derive(Clone, Debug)]
pub struct CpuImage {
    size: RenderSize,
    bounds: PixelBox,
    pixels: Pixels,
    /// Where the pixel buffer goes when the picture drops.
    pool: Weak<FramePool>,
}

impl CpuImage {
    pub(crate) fn new(size: RenderSize, bounds: PixelBox, pixels: Pixels) -> Self {
        let bounds = bounds.intersect(PixelBox::whole(size));
        debug_assert_eq!(
            match &pixels {
                Pixels::Half(pixels) => pixels.len(),
                Pixels::Unorm8(pixels) => pixels.len(),
            },
            bounds.pixels()
        );
        Self {
            size,
            bounds,
            pixels,
            pool: Weak::new(),
        }
    }

    /// A picture of half-float `pixels` from [`FramePool::take`] that gives them back on drop.
    pub(crate) fn pooled(
        size: RenderSize,
        bounds: PixelBox,
        pixels: Vec<HalfPixel>,
        pool: &Arc<FramePool>,
    ) -> Self {
        let mut image = Self::new(size, bounds, Pixels::Half(pixels));
        image.pool = Arc::downgrade(pool);
        image
    }

    /// A transparent picture of `size`, which stores nothing.
    pub(crate) fn transparent(size: RenderSize) -> Self {
        Self {
            size,
            bounds: PixelBox::EMPTY,
            pixels: Pixels::Half(Vec::new()),
            pool: Weak::new(),
        }
    }

    /// A picture from packed premultiplied sRGB RGBA8, sampled like the texture
    /// [`crate::Renderer::upload_rgba8`] creates.
    ///
    /// # Errors
    /// [`RenderError::InvalidImageData`] when `rgba8` is not four bytes per pixel of `size`.
    pub fn from_premultiplied_rgba8(size: RenderSize, rgba8: &[u8]) -> Result<Self, RenderError> {
        let expected = size.width as usize * size.height as usize * 4;
        if rgba8.len() != expected {
            return Err(RenderError::InvalidImageData);
        }
        let pixels = rgba8.as_chunks::<4>().0.to_vec();
        Ok(Self::new(
            size,
            PixelBox::whole(size),
            Pixels::Unorm8(pixels),
        ))
    }

    /// The picture's dimensions.
    #[must_use]
    pub const fn size(&self) -> RenderSize {
        self.size
    }

    pub(crate) const fn bounds(&self) -> PixelBox {
        self.bounds
    }

    #[cfg(test)]
    pub(crate) const fn pixels(&self) -> &Pixels {
        &self.pixels
    }

    pub(crate) fn opaque_row(&self, y: u32, columns: Range<u32>) -> Option<OpaqueRow<'_>> {
        let bounds = self.bounds;
        let held = y >= bounds.y
            && y < bounds.bottom()
            && columns.start >= bounds.x
            && columns.end <= bounds.right();
        if !held {
            return None;
        }
        let row = (y - bounds.y) as usize * bounds.width as usize;
        let texels =
            row + (columns.start - bounds.x) as usize..row + (columns.end - bounds.x) as usize;
        match &self.pixels {
            Pixels::Half(pixels) => {
                let row = &pixels[texels];
                let (most, least_alpha) =
                    row.iter().fold((0, half::ONE), |(most, least), pixel| {
                        let largest = pixel.iter().fold(most, |most, bits| most.max(*bits));
                        (largest, pixel[3].min(least))
                    });
                (most <= half::ONE && least_alpha == half::ONE).then_some(OpaqueRow::Half(row))
            }
            Pixels::Unorm8(pixels) => {
                let row = &pixels[texels];
                let least_alpha = row.iter().fold(255, |least, pixel| pixel[3].min(least));
                (least_alpha == 255).then_some(OpaqueRow::Unorm8(row))
            }
        }
    }

    /// Bytes the picture holds.
    #[must_use]
    pub fn retained_bytes(&self) -> u64 {
        match &self.pixels {
            Pixels::Half(pixels) => pixels.capacity() as u64 * 8,
            Pixels::Unorm8(pixels) => pixels.len() as u64 * 4,
        }
    }

    pub(crate) fn largest_magnitude(&self) -> f32 {
        match &self.pixels {
            Pixels::Half(pixels) => {
                let bits = pixels.as_flattened().iter().map(|bits| bits & 0x7fff);
                half::load(bits.max().unwrap_or(0))
            }
            Pixels::Unorm8(_) => 1.0,
        }
    }

    pub(crate) fn kept_within(
        self: &Arc<Self>,
        keep: PixelBox,
        pool: &Arc<FramePool>,
    ) -> Arc<Self> {
        let bounds = self.bounds.intersect(keep);
        if bounds == self.bounds {
            return Arc::clone(self);
        }
        if bounds.is_empty() {
            return Arc::new(Self::transparent(self.size));
        }
        let rows = (0..bounds.height as usize).map(|row| {
            let start = (bounds.y - self.bounds.y) as usize + row;
            start * self.bounds.width as usize + (bounds.x - self.bounds.x) as usize
        });
        let width = bounds.width as usize;
        Arc::new(match &self.pixels {
            Pixels::Half(pixels) => {
                let mut kept = pool.take(bounds.pixels());
                for (line, start) in kept.chunks_mut(width).zip(rows) {
                    line.copy_from_slice(&pixels[start..start + width]);
                }
                Self::pooled(self.size, bounds, kept, pool)
            }
            Pixels::Unorm8(pixels) => {
                let kept = rows.flat_map(|start| pixels[start..start + width].iter().copied());
                Self::new(self.size, bounds, Pixels::Unorm8(kept.collect()))
            }
        })
    }

    /// Packed RGBA8 rounded to nearest, as [`crate::Renderer::read_rgba8`] reads a texture.
    #[must_use]
    pub fn read_rgba8(&self) -> Vec<u8> {
        let width = self.size.width as usize;
        let mut bytes = vec![0_u8; width * self.size.height as usize * 4];
        let bounds = self.bounds;
        for row in 0..bounds.height as usize {
            let start = ((bounds.y as usize + row) * width + bounds.x as usize) * 4;
            let out = &mut bytes[start..start + bounds.width as usize * 4];
            match &self.pixels {
                Pixels::Half(pixels) => {
                    let line = &pixels[row * bounds.width as usize..][..bounds.width as usize];
                    for (pixel, out) in line.iter().zip(out.as_chunks_mut::<4>().0) {
                        *out = half::load4(*pixel).map(half::unorm8);
                    }
                }
                Pixels::Unorm8(pixels) => {
                    let line = &pixels[row * bounds.width as usize..][..bounds.width as usize];
                    out.copy_from_slice(line.as_flattened());
                }
            }
        }
        bytes
    }

    /// Every pixel's stored half-float bits, row by row; zero outside the content.
    #[cfg(test)]
    pub(crate) fn stored_bits(&self) -> Vec<[u16; 4]> {
        let mut bits = Vec::with_capacity(self.size.width as usize * self.size.height as usize);
        for y in 0..self.size.height {
            for x in 0..self.size.width {
                bits.push(half::store4(self.texel(x, y)));
            }
        }
        bits
    }

    /// [`Texels::texel`] of this picture.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub(crate) fn texel(&self, x: u32, y: u32) -> [f32; 4] {
        self.texels().texel(x, y)
    }

    /// The picture's storage resolved for sampling, to make once and sample many times.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub(crate) fn texels(&self) -> Texels<'_> {
        Texels {
            storage: match &self.pixels {
                Pixels::Half(pixels) => Storage::Half(pixels, half::table()),
                Pixels::Unorm8(pixels) => Storage::Unorm8(pixels),
            },
            bounds: self.bounds,
            whole: self.bounds == PixelBox::whole(self.size),
            last: [
                i64::from(self.size.width) - 1,
                i64::from(self.size.height) - 1,
            ],
            #[allow(clippy::cast_precision_loss)]
            size: [self.size.width as f32, self.size.height as f32],
        }
    }

    /// Pixels `x0..x0 + out.len()` of row `y` into `out`; transparent outside the content.
    pub(crate) fn decode_row(&self, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let bounds = self.bounds;
        if y < bounds.y || y >= bounds.bottom() {
            out.fill([0.0; 4]);
            return;
        }
        let row = (y - bounds.y) as usize * bounds.width as usize;
        let start = x0.max(bounds.x);
        #[allow(clippy::cast_possible_truncation)]
        let end = (x0 + out.len() as u32).min(bounds.right());
        out.fill([0.0; 4]);
        if start >= end {
            return;
        }
        let target = &mut out[(start - x0) as usize..(end - x0) as usize];
        let source = row + (start - bounds.x) as usize..row + (end - bounds.x) as usize;
        match &self.pixels {
            Pixels::Half(pixels) => half::load_row(&pixels[source], target),
            Pixels::Unorm8(pixels) => {
                for (pixel, codes) in target.iter_mut().zip(&pixels[source]) {
                    *pixel = codes.map(half::unorm8_value);
                }
            }
        }
    }

    /// As [`Self::decode_row`] from any column, repeating the edge texels.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )]
    pub(crate) fn decode_row_repeated(&self, y: u32, column: i64, out: &mut [[f32; 4]]) {
        let length = out.len() as i64;
        let left = (-column).clamp(0, length);
        let right = (i64::from(self.size.width) - column).clamp(left, length);
        let (left, right) = (left as usize, right as usize);
        self.decode_row(y, column.max(0) as u32, &mut out[left..right]);
        out[..left].fill(self.texel(0, y));
        out[right..].fill(self.texel(self.size.width - 1, y));
    }

    /// [`Texels::texel_clamped`] of this picture.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub(crate) fn texel_clamped(&self, x: i64, y: i64) -> [f32; 4] {
        self.texels().texel_clamped(x, y)
    }

    /// [`Texels::sample`] of this picture.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub(crate) fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        self.texels().sample(u, v)
    }
}

pub(crate) enum OpaqueRow<'a> {
    Half(&'a [[u16; 4]]),
    Unorm8(&'a [[u8; 4]]),
}

impl OpaqueRow<'_> {
    pub(crate) fn copy_to(&self, out: &mut [[u16; 4]]) {
        match self {
            Self::Half(row) => out.copy_from_slice(row),
            Self::Unorm8(row) => {
                for (out, pixel) in out.iter_mut().zip(*row) {
                    *out = half::store4_nearest(pixel.map(half::unorm8_value));
                }
            }
        }
    }
}

/// A picture's stored pixels, borrowed.
#[derive(Clone, Copy)]
enum Storage<'a> {
    Half(&'a [[u16; 4]], &'static [f32; 65_536]),
    Unorm8(&'a [[u8; 4]]),
}

/// A [`CpuImage`] resolved for sampling: its storage, half-float table and bounds, read once.
#[derive(Clone, Copy)]
pub(crate) struct Texels<'a> {
    storage: Storage<'a>,
    bounds: PixelBox,
    /// The content covers the whole picture, so no texel needs the bounds test.
    whole: bool,
    last: [i64; 2],
    size: [f32; 2],
}

// The per-sample helpers must inline into the kernels' loops, which are generic over closures.
#[allow(clippy::inline_always)]
impl Texels<'_> {
    /// Pixel at `(x, y)` inside the picture; transparent outside the content.
    #[inline(always)]
    pub(crate) fn texel(&self, x: u32, y: u32) -> [f32; 4] {
        let bounds = self.bounds;
        if !self.whole && !bounds.contains(x, y) {
            return [0.0; 4];
        }
        debug_assert!(bounds.contains(x, y), "({x}, {y}) is inside the picture");
        let index = (y - bounds.y) as usize * bounds.width as usize + (x - bounds.x) as usize;
        match self.storage {
            Storage::Half(pixels, table) => pixels[index].map(|bits| table[usize::from(bits)]),
            Storage::Unorm8(pixels) => pixels[index].map(half::unorm8_value),
        }
    }

    /// Pixel at `(x, y)` with clamp-to-edge addressing.
    #[inline(always)]
    pub(crate) fn texel_clamped(&self, x: i64, y: i64) -> [f32; 4] {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        self.texel(
            x.clamp(0, self.last[0]) as u32,
            y.clamp(0, self.last[1]) as u32,
        )
    }

    /// Bilinear sample at normalized `(u, v)`, clamped to the edge, as `textureSampleLevel` at 0.
    #[inline(always)]
    pub(crate) fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        // Every position outside [-1, size] reads the edge texel, so clamping changes no sample
        // and keeps the integer neighbours below in range.
        let x = (u * self.size[0] - 0.5).clamp(-1.0, self.size[0]);
        let y = (v * self.size[1] - 0.5).clamp(-1.0, self.size[1]);
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        #[allow(clippy::cast_possible_truncation)]
        let (ix, iy) = (x0 as i64, y0 as i64);
        let t00 = self.texel_clamped(ix, iy);
        let t10 = self.texel_clamped(ix + 1, iy);
        let t01 = self.texel_clamped(ix, iy + 1);
        let t11 = self.texel_clamped(ix + 1, iy + 1);
        let mut out = [0.0; 4];
        for channel in 0..4 {
            let top = t00[channel] + (t10[channel] - t00[channel]) * fx;
            let bottom = t01[channel] + (t11[channel] - t01[channel]) * fx;
            out[channel] = top + (bottom - top) * fy;
        }
        out
    }
}

impl Drop for CpuImage {
    fn drop(&mut self) {
        if let Pixels::Half(pixels) = &mut self.pixels
            && let Some(pool) = self.pool.upgrade()
        {
            pool.give_back(std::mem::take(pixels));
        }
    }
}
