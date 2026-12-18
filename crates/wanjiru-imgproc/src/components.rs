//! Connected components of the ink of a binary image.
//!
//! Ink is a sample of 0; every other value is paper (a binary image from [`crate::threshold`] or
//! [`crate::sauvola`] has only 0 and 255). Two ink pixels are neighbours when they touch along an edge
//! ([`Connectivity::Four`]) or along an edge or a corner ([`Connectivity::Eight`]); a component is a
//! maximal set of ink pixels connected through neighbours.
//!
//! The components are numbered `1..=n` in the raster order of their first pixel (the topmost, then the
//! leftmost, pixel of each), and 0 is paper. That order is a property of the result, not of the
//! algorithm: any correct labelling that numbers its components this way gives the same label image, which
//! is what lets the tests compare it with SciPy's, OpenCV's and scikit-image's exactly.
//!
//! # How
//!
//! Two passes. The first scans in raster order and gives each ink pixel the smallest label among its
//! neighbours already seen (a new label if it has none), recording in a union-find forest (the smaller
//! label is always the root) that the labels of its other neighbours are the same component. The second
//! renumbers the roots `1..=n` in increasing order and replaces every label by its root's number, while
//! it collects the area, bounding box and first moments of each component. The first pixel of a
//! component, in raster order, has no ink neighbour already seen, so it creates the component's smallest
//! label: increasing labels are increasing first pixels.

use wanjiru_types::{ErrorKind, Result, WnjError, codes};

use crate::buffer::{Grey, Image, try_filled};

/// Which pixels touch.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Connectivity {
    /// Left, right, above and below.
    Four,
    /// The four above and the four diagonals.
    Eight,
}

/// One component.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Component {
    /// Number of pixels.
    pub area: u32,
    /// Smallest x of any pixel.
    pub x_min: u32,
    /// Smallest y of any pixel.
    pub y_min: u32,
    /// Largest x of any pixel (inclusive).
    pub x_max: u32,
    /// Largest y of any pixel (inclusive).
    pub y_max: u32,
    /// Sum of the x of all pixels (divide by `area` for the centroid).
    pub sum_x: u64,
    /// Sum of the y of all pixels.
    pub sum_y: u64,
}

impl Component {
    /// Width of the bounding box in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.x_max - self.x_min + 1
    }

    /// Height of the bounding box in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.y_max - self.y_min + 1
    }

    /// The centroid `(x, y)` in pixel indices (the centre of pixel `(i, j)` is at `(i, j)`).
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        reason = "sums below 2^56 over areas below 2^28: ratios of exact-enough doubles"
    )]
    pub fn centroid(&self) -> (f64, f64) {
        (
            self.sum_x as f64 / f64::from(self.area),
            self.sum_y as f64 / f64::from(self.area),
        )
    }
}

/// The labels of an image and the components they name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Labelling {
    width: u32,
    height: u32,
    labels: Vec<u32>,
    components: Vec<Component>,
}

impl Labelling {
    /// Width of the labelled image.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height of the labelled image.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The label of every pixel, row after row: 0 for paper, otherwise `1..=count()`.
    #[must_use]
    pub fn labels(&self) -> &[u32] {
        &self.labels
    }

    /// The label of pixel `(x, y)`. Panics outside the image.
    #[must_use]
    pub fn label_at(&self, x: u32, y: u32) -> u32 {
        assert!(
            x < self.width && y < self.height,
            "pixel ({x}, {y}) is outside the image"
        );
        self.labels[y as usize * self.width as usize + x as usize]
    }

    /// The components: `components()[l - 1]` is the one labelled `l`.
    #[must_use]
    pub fn components(&self) -> &[Component] {
        &self.components
    }

    /// How many components there are.
    #[must_use]
    pub fn count(&self) -> usize {
        self.components.len()
    }
}

fn find(parent: &mut [u32], mut label: u32) -> u32 {
    // Path halving.
    while parent[label as usize] != label {
        let grand = parent[parent[label as usize] as usize];
        parent[label as usize] = grand;
        label = grand;
    }
    label
}

/// Record that labels `a` and `b` are one component: the smaller root becomes the root of both.
fn union(parent: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra < rb {
        parent[rb as usize] = ra;
    } else if rb < ra {
        parent[ra as usize] = rb;
    }
}

fn too_many() -> WnjError {
    WnjError::new(
        codes::IMAGE_SIZE,
        ErrorKind::ResourceLimit,
        "cannot allocate the labels of the components",
    )
}

/// Label the connected components of the ink (the samples equal to 0).
///
/// Fails only if memory for the labels cannot be had (`WNJ-E1008`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "the number of labels is at most the number of pixels, below 2^28"
)]
pub fn label_components(img: &Image<Grey>, connectivity: Connectivity) -> Result<Labelling> {
    let (width, height) = (img.width() as usize, img.height() as usize);
    let eight = connectivity == Connectivity::Eight;
    let mut labels = try_filled(width * height, 0_u32)?;
    // parent[l] is the parent of provisional label l; label 0 is paper.
    let mut parent: Vec<u32> = Vec::new();
    parent.try_reserve(1024).map_err(|_| too_many())?;
    parent.push(0);

    for y in 0..height {
        let samples = img.row(y as u32);
        let (above_rows, current_rows) = labels.split_at_mut(y * width);
        let current = &mut current_rows[..width];
        let above: &[u32] = if y > 0 {
            &above_rows[(y - 1) * width..]
        } else {
            &[]
        };
        for x in 0..width {
            if samples[x] != 0 {
                continue;
            }
            // The neighbours already seen.
            let west = if x > 0 { current[x - 1] } else { 0 };
            let (north, north_west, north_east) = if y > 0 {
                (
                    above[x],
                    if eight && x > 0 { above[x - 1] } else { 0 },
                    if eight && x + 1 < width {
                        above[x + 1]
                    } else {
                        0
                    },
                )
            } else {
                (0, 0, 0)
            };
            let neighbours = [west, north_west, north, north_east];
            let smallest = neighbours.iter().copied().filter(|&l| l != 0).min();
            current[x] = match smallest {
                None => {
                    parent.try_reserve(1).map_err(|_| too_many())?;
                    let label = parent.len() as u32;
                    parent.push(label);
                    label
                }
                Some(label) => {
                    for &other in &neighbours {
                        if other != 0 && other != label {
                            union(&mut parent, label, other);
                        }
                    }
                    label
                }
            };
        }
    }

    // Renumber the roots 1..=n in increasing order; every other label takes its parent's number. The
    // parent of a label is smaller than the label, so it has its number by the time it is needed.
    let mut count = 0_u32;
    for label in 1..parent.len() {
        let p = parent[label] as usize;
        parent[label] = if p == label {
            count += 1;
            count
        } else {
            parent[p]
        };
    }

    let mut components = Vec::new();
    components
        .try_reserve_exact(count as usize)
        .map_err(|_| too_many())?;
    components.resize(
        count as usize,
        Component {
            area: 0,
            x_min: u32::MAX,
            y_min: u32::MAX,
            x_max: 0,
            y_max: 0,
            sum_x: 0,
            sum_y: 0,
        },
    );
    for (y, row) in labels.chunks_exact_mut(width).enumerate() {
        for (x, slot) in row.iter_mut().enumerate() {
            if *slot == 0 {
                continue;
            }
            let number = parent[*slot as usize];
            *slot = number;
            let c = &mut components[number as usize - 1];
            let (x, y) = (x as u32, y as u32);
            c.area += 1;
            c.x_min = c.x_min.min(x);
            c.x_max = c.x_max.max(x);
            c.y_min = c.y_min.min(y);
            c.y_max = c.y_max.max(y);
            c.sum_x += u64::from(x);
            c.sum_y += u64::from(y);
        }
    }
    Ok(Labelling {
        width: img.width(),
        height: img.height(),
        labels,
        components,
    })
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::naive_bytecount,
    reason = "tests use small pictures and compare exact floating-point results on purpose"
)]
mod tests {
    use super::*;

    fn from_art(art: &[&str]) -> Image<Grey> {
        let (h, w) = (art.len() as u32, art[0].len() as u32);
        let data = art
            .iter()
            .flat_map(|r| r.bytes().map(|c| if c == b'#' { 0 } else { 255 }))
            .collect();
        Image::from_raw(w, h, data).unwrap()
    }

    fn random(width: u32, height: u32, seed: u32, ink_per_256: u32) -> Image<Grey> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(11);
        let data = (0..width * height)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                if (state >> 8) % 256 < ink_per_256 {
                    0
                } else {
                    255
                }
            })
            .collect();
        Image::from_raw(width, height, data).unwrap()
    }

    /// Labels by flood fill, numbered in raster order of the first pixel.
    fn flood(img: &Image<Grey>, connectivity: Connectivity) -> Vec<u32> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let mut labels = vec![0_u32; w * h];
        let mut next = 0;
        for start in 0..w * h {
            if img.as_raw()[start] != 0 || labels[start] != 0 {
                continue;
            }
            next += 1;
            let mut stack = vec![start];
            labels[start] = next;
            while let Some(i) = stack.pop() {
                let (x, y) = ((i % w) as isize, (i / w) as isize);
                for dy in -1_isize..=1 {
                    for dx in -1_isize..=1 {
                        if (dx == 0 && dy == 0)
                            || (connectivity == Connectivity::Four && dx != 0 && dy != 0)
                        {
                            continue;
                        }
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                            continue;
                        }
                        let j = ny as usize * w + nx as usize;
                        if img.as_raw()[j] == 0 && labels[j] == 0 {
                            labels[j] = next;
                            stack.push(j);
                        }
                    }
                }
            }
        }
        labels
    }

    #[test]
    fn a_picture_by_hand() {
        let img = from_art(&["##..#.#", "#...#..", "..#....", "...#.##", ".#...#."]);
        let four = label_components(&img, Connectivity::Four).unwrap();
        assert_eq!(four.count(), 7, "{:?}", four.labels());
        let eight = label_components(&img, Connectivity::Eight).unwrap();
        assert_eq!(eight.labels(), flood(&img, Connectivity::Eight));
        assert_eq!(four.labels(), flood(&img, Connectivity::Four));
        // Eight: {(0,0),(1,0),(0,1)}, {(4,0),(4,1)}, {(6,0)}, {(2,2),(3,3)}, {(5,3),(6,3),(5,4)}, {(1,4)}.
        assert_eq!(eight.count(), 6);
        let first = eight.components()[0];
        assert_eq!(
            (
                first.area,
                first.x_min,
                first.y_min,
                first.x_max,
                first.y_max
            ),
            (3, 0, 0, 1, 1)
        );
        assert_eq!(eight.label_at(0, 0), 1);
        assert_eq!(eight.label_at(4, 1), 2);
        assert_eq!(eight.label_at(2, 2), 4);
        assert_eq!(eight.label_at(3, 3), 4);
        assert_eq!(eight.label_at(1, 4), 6);
    }

    #[test]
    fn labels_equal_a_flood_fill_on_random_images() {
        let mut compared = 0;
        for (i, &(w, h)) in [
            (1, 1),
            (1, 20),
            (20, 1),
            (9, 7),
            (33, 31),
            (100, 50),
            (64, 64),
        ]
        .iter()
        .enumerate()
        {
            for density in [4, 32, 96, 128, 160, 224, 256] {
                let img = random(w, h, i as u32 * 13 + density, density);
                for connectivity in [Connectivity::Four, Connectivity::Eight] {
                    let got = label_components(&img, connectivity).unwrap();
                    assert_eq!(
                        got.labels(),
                        &flood(&img, connectivity)[..],
                        "{w}x{h} density {density} {connectivity:?}"
                    );
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, 98);
    }

    #[test]
    fn statistics_agree_with_the_labels() {
        let img = random(80, 60, 5, 110);
        for connectivity in [Connectivity::Four, Connectivity::Eight] {
            let result = label_components(&img, connectivity).unwrap();
            let ink = img.as_raw().iter().filter(|&&v| v == 0).count() as u64;
            assert_eq!(
                result
                    .components()
                    .iter()
                    .map(|c| u64::from(c.area))
                    .sum::<u64>(),
                ink
            );
            for (i, c) in result.components().iter().enumerate() {
                let label = i as u32 + 1;
                let (mut area, mut sx, mut sy) = (0_u32, 0_u64, 0_u64);
                let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
                for y in 0..60 {
                    for x in 0..80 {
                        if result.label_at(x, y) == label {
                            area += 1;
                            sx += u64::from(x);
                            sy += u64::from(y);
                            x0 = x0.min(x);
                            x1 = x1.max(x);
                            y0 = y0.min(y);
                            y1 = y1.max(y);
                        }
                    }
                }
                assert_eq!(
                    (c.area, c.sum_x, c.sum_y, c.x_min, c.y_min, c.x_max, c.y_max),
                    (area, sx, sy, x0, y0, x1, y1)
                );
                assert_eq!((c.width(), c.height()), (x1 - x0 + 1, y1 - y0 + 1));
                let (cx, cy) = c.centroid();
                assert!(
                    cx >= f64::from(x0)
                        && cx <= f64::from(x1)
                        && cy >= f64::from(y0)
                        && cy <= f64::from(y1)
                );
            }
        }
    }

    #[test]
    fn the_extremes() {
        let black = Image::<Grey>::filled(30, 20, 0).unwrap();
        let white = Image::<Grey>::filled(30, 20, 255).unwrap();
        for connectivity in [Connectivity::Four, Connectivity::Eight] {
            let b = label_components(&black, connectivity).unwrap();
            assert_eq!(b.count(), 1);
            assert!(b.labels().iter().all(|&l| l == 1));
            assert_eq!(b.components()[0].area, 600);
            let w = label_components(&white, connectivity).unwrap();
            assert_eq!(w.count(), 0);
            assert!(w.labels().iter().all(|&l| l == 0));
        }
        // A checkerboard: every ink pixel alone with four neighbours, one component with eight.
        let data = (0..16 * 16)
            .map(|i| if (i % 16 + i / 16) % 2 == 0 { 0 } else { 255 })
            .collect();
        let board = Image::<Grey>::from_raw(16, 16, data).unwrap();
        assert_eq!(
            label_components(&board, Connectivity::Four)
                .unwrap()
                .count(),
            128
        );
        assert_eq!(
            label_components(&board, Connectivity::Eight)
                .unwrap()
                .count(),
            1
        );
        // Any value but 0 is paper.
        let grey = Image::<Grey>::from_raw(3, 1, vec![0, 1, 0]).unwrap();
        assert_eq!(
            label_components(&grey, Connectivity::Four).unwrap().count(),
            2
        );
    }

    #[test]
    fn a_spiral_is_one_component_however_it_is_visited() {
        // A long spiral whose labels merge late: the union-find has to join many provisional labels.
        let n = 41_usize;
        let mut data = vec![255_u8; n * n];
        let (mut x, mut y) = (0_i32, 0_i32);
        let (mut dx, mut dy) = (1_i32, 0_i32);
        let mut seen = vec![false; n * n];
        for _ in 0..n * n {
            data[y as usize * n + x as usize] = 0;
            seen[y as usize * n + x as usize] = true;
            let (nx, ny) = (x + dx, y + dy);
            let blocked = nx < 0
                || ny < 0
                || nx >= n as i32
                || ny >= n as i32
                || seen[ny as usize * n + nx as usize];
            // Leave a one-pixel wall between turns of the spiral.
            let ahead = (nx + dx, ny + dy);
            let wall = ahead.0 >= 0
                && ahead.1 >= 0
                && ahead.0 < n as i32
                && ahead.1 < n as i32
                && seen[ahead.1 as usize * n + ahead.0 as usize];
            if blocked || wall {
                (dx, dy) = (-dy, dx);
                let (tx, ty) = (x + dx, y + dy);
                if tx < 0
                    || ty < 0
                    || tx >= n as i32
                    || ty >= n as i32
                    || seen[ty as usize * n + tx as usize]
                {
                    break;
                }
            }
            x += dx;
            y += dy;
        }
        let img = Image::<Grey>::from_raw(n as u32, n as u32, data).unwrap();
        let got = label_components(&img, Connectivity::Four).unwrap();
        assert_eq!(got.labels(), &flood(&img, Connectivity::Four)[..]);
        assert_eq!(got.count(), 1);
    }
}
