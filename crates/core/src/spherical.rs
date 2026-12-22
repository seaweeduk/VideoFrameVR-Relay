//! How a video file's picture wraps around the viewer, read from the first bytes of the
//! file: the Spherical Video V2 metadata in MP4 (`st3d`, `sv3d`) and WebM (`StereoMode`,
//! `Projection`), including the projection meshes YouTube writes. Only shapes the headset
//! draws exactly are reported; anything else is left to the headset to work out.

use std::f32::consts::{FRAC_PI_2, PI};
use std::io::Read;

use crate::model::{Projection, Shape, Stereo};

/// What the header at the start of a file says, when it names a shape the headset draws.
pub(crate) fn shape(head: &[u8]) -> Option<Shape> {
    let found = if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        matroska(head)
    } else {
        mp4(head)
    };
    Some(Shape {
        projection: found.projection?,
        stereo: found.stereo?,
    })
}

struct Found {
    projection: Option<Projection>,
    /// Mono when the file says nothing; none for an arrangement the headset doesn't draw.
    stereo: Option<Stereo>,
}

impl Default for Found {
    fn default() -> Self {
        Found {
            projection: None,
            stereo: Some(Stereo::Mono),
        }
    }
}

/// Deeper than any real header nests what this reads: a hostile one stops here.
const MOST_DEPTH: u8 = 10;

fn mp4(head: &[u8]) -> Found {
    let mut found = Found::default();
    visit_boxes(head, &mut found, 0);
    found
}

fn visit_boxes(data: &[u8], found: &mut Found, depth: u8) {
    if depth > MOST_DEPTH {
        return;
    }
    for (kind, body) in boxes(data) {
        match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"sv3d" | b"proj" => {
                visit_boxes(body, found, depth + 1);
            }
            // Each entry of a video track is a visual sample entry: 78 bytes, then boxes.
            b"stsd" => {
                for (_, entry) in boxes(body.get(8..).unwrap_or_default()) {
                    visit_boxes(entry.get(78..).unwrap_or_default(), found, depth + 1);
                }
            }
            b"st3d" => {
                found.stereo = match body.get(4) {
                    Some(0) => Some(Stereo::Mono),
                    Some(1) => Some(Stereo::TopBottom),
                    Some(2) => Some(Stereo::SideBySide),
                    _ => None,
                };
            }
            // YouTube names its mesh box `ytmp`; the specification's is `mshp`.
            b"ytmp" | b"mshp" => found.projection = mesh(body),
            b"equi" => found.projection = equirect(body),
            _ => {}
        }
    }
}

/// The boxes in `data`, each cut short where `data` ends.
fn boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
        let kind: [u8; 4] = data.get(4..8)?.try_into().ok()?;
        let (start, end) = match size {
            0 => (8, data.len()),
            1 => (
                16,
                usize::try_from(u64::from_be_bytes(data.get(8..16)?.try_into().ok()?)).ok()?,
            ),
            size => (8, size as usize),
        };
        if end < start {
            return None;
        }
        let body = data.get(start..end.min(data.len()))?;
        data = data.get(end..).unwrap_or_default();
        Some((kind, body))
    })
}

const SEGMENT: u32 = 0x1853_8067;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const VIDEO: u32 = 0xE0;
const STEREO_MODE: u32 = 0x53B8;
const PROJECTION: u32 = 0x7670;
const PROJECTION_TYPE: u32 = 0x7671;
const PROJECTION_PRIVATE: u32 = 0x7672;

fn matroska(head: &[u8]) -> Found {
    let mut found = Found::default();
    visit_elements(head, &mut found, 0);
    found
}

fn visit_elements(data: &[u8], found: &mut Found, depth: u8) {
    if depth > MOST_DEPTH {
        return;
    }
    for (id, body) in elements(data) {
        match id {
            SEGMENT | TRACKS | TRACK_ENTRY | VIDEO => visit_elements(body, found, depth + 1),
            // Left eye first only: the headset has no right-first layouts.
            STEREO_MODE => {
                found.stereo = match unsigned(body) {
                    0 => Some(Stereo::Mono),
                    1 => Some(Stereo::SideBySide),
                    3 => Some(Stereo::TopBottom),
                    _ => None,
                };
            }
            PROJECTION => {
                let mut kind = 0;
                let mut private: &[u8] = &[];
                for (id, body) in elements(body) {
                    match id {
                        PROJECTION_TYPE => kind = unsigned(body),
                        PROJECTION_PRIVATE => private = body,
                        _ => {}
                    }
                }
                found.projection = match kind {
                    1 if private.is_empty() => Some(Projection::Sphere),
                    1 => equirect(private),
                    3 => mesh(private),
                    _ => None,
                };
            }
            _ => {}
        }
    }
}

/// The EBML elements in `data`: an unknown size, or one past the end, runs to its end.
fn elements(mut data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, id_len) = varint(data, true)?;
        let (size, size_len) = varint(data.get(id_len..)?, false)?;
        let start = id_len + size_len;
        let end = size
            .and_then(|s| start.checked_add(s))
            .unwrap_or(data.len());
        let body = data.get(start..end.min(data.len()))?;
        data = data.get(end..).unwrap_or_default();
        Some((u32::try_from(id?).ok()?, body))
    })
}

/// An EBML variable-length number and its length. An ID keeps its length marker; a size
/// loses it, and all ones means unknown (none).
fn varint(data: &[u8], keep_marker: bool) -> Option<(Option<usize>, usize)> {
    let first = *data.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let bytes = data.get(..len)?;
    let marker = 0x80u8 >> (len - 1);
    let mut value = u64::from(if keep_marker { first } else { first & !marker });
    let mut all_ones = !keep_marker && first & (marker - 1) == marker - 1;
    for &b in &bytes[1..] {
        value = (value << 8) | u64::from(b);
        all_ones &= b == 0xFF;
    }
    Some((
        (!all_ones).then(|| usize::try_from(value).ok()).flatten(),
        len,
    ))
}

fn unsigned(body: &[u8]) -> u64 {
    body.iter().take(8).fold(0, |v, &b| (v << 8) | u64::from(b))
}

/// An equirectangular box (after its version and flags, four 0.32 fixed-point bounds cut
/// from the top, bottom, left and right): the whole sphere, or its front half.
fn equirect(body: &[u8]) -> Option<Projection> {
    let bound = |i: usize| -> Option<u32> {
        Some(u32::from_be_bytes(
            body.get(4 + 4 * i..8 + 4 * i)?.try_into().ok()?,
        ))
    };
    const QUARTER: u32 = 0x4000_0000;
    match [bound(0)?, bound(1)?, bound(2)?, bound(3)?] {
        [0, 0, 0, 0] => Some(Projection::Sphere),
        [0, 0, QUARTER, QUARTER] => Some(Projection::Dome),
        _ => None,
    }
}

/// A mesh box (after its version and flags, a checksum and the encoding): the first mesh,
/// when its texture matches a projection the headset draws.
fn mesh(body: &[u8]) -> Option<Projection> {
    let encoding = body.get(8..12)?;
    let data = body.get(12..)?;
    let data = match encoding {
        b"raw " => data.to_vec(),
        b"dfl8" => {
            let mut out = Vec::new();
            flate2::read::DeflateDecoder::new(data)
                .take(1 << 20)
                .read_to_end(&mut out)
                .ok()?;
            out
        }
        _ => return None,
    };
    let (_, first) = boxes(&data).find(|(kind, _)| kind == b"mesh")?;
    classify(&vertices(first)?)
}

/// A vertex: its direction from the viewer (x right, y up, forward is -z) and its point
/// in the picture (u right, v up).
type Vertex = [f32; 5];

fn vertices(mesh: &[u8]) -> Option<Vec<Vertex>> {
    let mut bits = Bits { data: mesh, at: 0 };
    bits.read(1)?;
    let count = bits.read(31)? as usize;
    if count == 0 || count > mesh.len() / 4 {
        return None;
    }
    let coordinates: Vec<f32> = (0..count)
        .map(|_| bits.read(32).map(|b| f32::from_bits(b as u32)))
        .collect::<Option<_>>()?;
    bits.read(1)?;
    let vertex_count = bits.read(31)? as usize;
    let width = usize::BITS - (count * 2 - 1).leading_zeros();
    if vertex_count == 0 || vertex_count * 5 * width as usize > mesh.len() * 8 {
        return None;
    }
    let mut index = [0i64; 5];
    (0..vertex_count)
        .map(|_| {
            let mut vertex = [0.0; 5];
            for (slot, value) in index.iter_mut().zip(&mut vertex) {
                let delta = bits.read(width)?;
                // Zigzag: even numbers are positive steps, odd ones negative.
                *slot += (delta >> 1) as i64 ^ -((delta & 1) as i64);
                *value = *coordinates.get(usize::try_from(*slot).ok()?)?;
            }
            Some(vertex)
        })
        .collect()
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn read(&mut self, count: u32) -> Option<u64> {
        let mut value = 0;
        for _ in 0..count {
            let byte = self.data.get(self.at / 8)?;
            value = (value << 1) | u64::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value)
    }
}

/// YouTube's meshes put each vertex exactly where one of these projections does, give or
/// take the small inset at its picture's edges.
fn classify(vertices: &[Vertex]) -> Option<Projection> {
    const TOLERANCE: f32 = 0.005;
    let fits = |at: &dyn Fn([f32; 3]) -> Option<[f32; 2]>| {
        let mut checked = 0;
        for v in vertices {
            let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if length <= f32::EPSILON {
                return false;
            }
            let Some([u, up]) = at([v[0] / length, v[1] / length, v[2] / length]) else {
                continue;
            };
            // Written so that a NaN fails too.
            if !((u - v[3]).abs() <= TOLERANCE && (up - v[4]).abs() <= TOLERANCE) {
                return false;
            }
            checked += 1;
        }
        checked >= 8
    };
    if fits(&half_equirect) {
        Some(Projection::Dome)
    } else if fits(&|d| cubemap(d).map(|[u, down]| [u, 1.0 - down]))
        || fits(&|d| cubemap(d).map(|[u, down]| [down, u]))
    {
        // The second: each eye of a stereo video turned a quarter to a 2x3 grid.
        Some(Projection::Cubemap)
    } else {
        None
    }
}

/// Where the front half of an equirectangular sphere puts a direction; none at the poles,
/// where every column meets.
fn half_equirect([x, y, z]: [f32; 3]) -> Option<[f32; 2]> {
    if y.abs() > 0.999 {
        return None;
    }
    Some([0.5 + x.atan2(-z) / PI, 0.5 + y.asin() / PI])
}

/// Where YouTube's equi-angular cubemap puts a direction (u right, v down), as the
/// headset's `eacUv()` does: a 3x2 grid, left, front and right on top, then down, back and
/// up, the bottom row turned. None near a seam between faces, where either is right.
fn cubemap([x, y, z]: [f32; 3]) -> Option<[f32; 2]> {
    // Its axes: x right, y down, z forward.
    let (x, y, z) = (x, -y, -z);
    let mut sorted = [x.abs(), y.abs(), z.abs()];
    sorted.sort_by(f32::total_cmp);
    if sorted[2] - sorted[1] < 0.02 {
        return None;
    }
    let (face, f) = if y.abs() == sorted[2] {
        if y > 0.0 {
            (3, [-z / y, -x / y])
        } else {
            (5, [-z / y, x / y])
        }
    } else if x.abs() == sorted[2] {
        if x > 0.0 {
            (2, [-z / x, y / x])
        } else {
            (0, [-z / x, -y / x])
        }
    } else if z > 0.0 {
        (1, [x / z, y / z])
    } else {
        (4, [y / z, x / z])
    };
    let [a, b] = f.map(|c| c.atan() / FRAC_PI_2 + 0.5);
    let (column, row) = (face % 3, face / 3);
    Some([(column as f32 + a) / 3.0, (row as f32 + b) / 2.0])
}
