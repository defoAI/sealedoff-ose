// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decodes the app icons for the catalog.
//!
//! This happens inside the builder VM, so that the Mac never parses an image from the repository.
//! The files the catalog names are read from the repository's `icons-64x64.tar.gz`, each PNG is
//! decoded within limits, and the host gets exactly 64×64 RGBA pixels.
//!
//! Where it fits:
//! - Called by `catalog.rs`. `tar.rs` reads the archive.

use sealedoff_protocol::{ICON_BYTES, ICON_SIDE};
use std::collections::{HashMap, HashSet};
use std::io::Read;

/// An icon file larger than this many bytes is skipped. Real ones are far smaller: a few KB.
pub const MAX_FILE: usize = 256 * 1024;
/// An image wider or taller than this many pixels is skipped before its pixels are decoded.
pub const MAX_SIDE: u32 = 512;

/// Reads the files named in `wanted` from a gzipped tar archive, whatever directory they are in.
/// Anything that is not a plain file, or is too large, is left out.
pub fn read_archive(
    gz: impl Read,
    wanted: &HashSet<String>,
) -> std::io::Result<HashMap<String, Vec<u8>>> {
    let mut out = HashMap::new();
    crate::tar::read(gz, |name, data| {
        let base = name.rsplit('/').next().unwrap_or("");
        if data.len() <= MAX_FILE && wanted.contains(base) {
            out.insert(base.to_string(), data.to_vec());
        }
        true
    })?;
    Ok(out)
}

/// Decodes a PNG to exactly 64×64 RGBA pixels. A smaller image is centred on a clear square, and a
/// larger one is scaled down by averaging. Returns `None` for anything that cannot be decoded
/// within the limits.
pub fn decode(png_bytes: &[u8]) -> Option<Vec<u8>> {
    if png_bytes.len() > MAX_FILE {
        return None;
    }
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(png_bytes),
        png::Limits {
            bytes: (MAX_SIDE * MAX_SIDE * 8) as usize,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf).ok()?;
    let px = &buf[..frame.buffer_size()];
    let (w, h) = (frame.width as usize, frame.height as usize);
    let rgba: Vec<u8> = match frame.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => px
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::Indexed => return None, // `EXPAND` turns palettes into RGB(A), so none should arrive
    };
    if rgba.len() != w * h * 4 {
        return None;
    }
    Some(fit(&rgba, w, h))
}

/// Fits an image of `w`×`h` RGBA pixels into the 64×64 square. It is centred, and scaled down first
/// when it is larger, by averaging areas weighted by alpha.
pub fn fit(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let side = ICON_SIDE;
    if w == side && h == side {
        return rgba.to_vec();
    }
    let scale = (side as f64 / w as f64)
        .min(side as f64 / h as f64)
        .min(1.0);
    let (tw, th) = (
        ((w as f64 * scale).round() as usize).clamp(1, side),
        ((h as f64 * scale).round() as usize).clamp(1, side),
    );
    let (ox, oy) = ((side - tw) / 2, (side - th) / 2);
    let mut out = vec![0u8; ICON_BYTES];
    for ty in 0..th {
        let (sy0, sy1) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (sx0, sx1) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1));
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in sy0..sy1.min(h) {
                for sx in sx0..sx1.min(w) {
                    let p = &rgba[(sy * w + sx) * 4..][..4];
                    let al = p[3] as u64;
                    r += p[0] as u64 * al;
                    g += p[1] as u64 * al;
                    b += p[2] as u64 * al;
                    a += al;
                    n += 1;
                }
            }
            let o = ((oy + ty) * side + ox + tx) * 4;
            if let (Some(r), Some(g), Some(b)) =
                (r.checked_div(a), g.checked_div(a), b.checked_div(a))
            {
                out[o..o + 4].copy_from_slice(&[r as u8, g as u8, b as u8, (a / n) as u8]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, color: png::ColorType, px: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(px).unwrap();
        drop(wr);
        out
    }

    #[test]
    fn a_64_pixel_icon_comes_through_unchanged() {
        let px: Vec<u8> = (0..ICON_BYTES).map(|i| (i % 251) as u8).collect();
        let out = decode(&png(64, 64, png::ColorType::Rgba, &px)).unwrap();
        assert_eq!(out, px);
    }

    #[test]
    fn small_icons_are_centred_and_big_ones_scaled_down() {
        // xterm's icon in the archive is 48×48.
        let small = decode(&png(48, 48, png::ColorType::Rgb, &[200; 48 * 48 * 3])).unwrap();
        assert_eq!(small.len(), ICON_BYTES);
        assert_eq!(small[3], 0, "the corner is clear");
        assert_eq!(&small[(32 * 64 + 32) * 4..][..4], &[200, 200, 200, 255]);
        let big = decode(&png(
            128,
            128,
            png::ColorType::GrayscaleAlpha,
            &[90, 255].repeat(128 * 128),
        ))
        .unwrap();
        assert_eq!(&big[..4], &[90, 90, 90, 255], "fills the square");
    }

    #[test]
    fn what_does_not_decode_or_is_too_big_is_skipped() {
        assert_eq!(decode(b"not a png"), None);
        assert_eq!(decode(&[]), None);
        let wide = png(
            MAX_SIDE + 1,
            1,
            png::ColorType::Grayscale,
            &vec![0; MAX_SIDE as usize + 1],
        );
        assert_eq!(decode(&wide), None);
        let mut cut = png(64, 64, png::ColorType::Rgba, &[1; ICON_BYTES]);
        cut.truncate(cut.len() / 2);
        assert_eq!(decode(&cut), None);
    }

    #[test]
    fn only_wanted_plain_files_come_out_of_the_archive() {
        fn entry(name: &str, kind: u8, body: &[u8]) -> Vec<u8> {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            h[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
            h[156] = kind;
            let mut v = h.to_vec();
            v.extend_from_slice(body);
            v.resize(512 + body.len().div_ceil(512) * 512, 0);
            v
        }
        let mut tar = entry("64x64/firefox_firefox.png", b'0', b"ff");
        tar.extend(entry("gimp_gimp.png", b'0', b"gimp"));
        tar.extend(entry("link.png", b'2', b""));
        tar.extend(vec![0; 1024]);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        let gz = gz.finish().unwrap();
        let wanted: HashSet<String> = ["firefox_firefox.png", "link.png"].map(String::from).into();
        let got = read_archive(&gz[..], &wanted).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got["firefox_firefox.png"], b"ff");
    }

    #[test]
    #[ignore = "needs a downloaded archive: SEALEDOFF_ICONS=…/icons-64x64.tar.gz"]
    fn the_real_icon_archive_decodes() {
        let path = std::env::var("SEALEDOFF_ICONS").unwrap();
        let wanted: HashSet<String> = [
            "firefox_firefox.png",
            "thunderbird_thunderbird.png",
            "libreoffice-writer_libreoffice-writer.png",
            "evince_org.gnome.Evince.png",
            "foot_foot.png",
            "geany_geany.png",
        ]
        .map(String::from)
        .into();
        let files = read_archive(std::fs::File::open(path).unwrap(), &wanted).unwrap();
        assert_eq!(files.len(), wanted.len());
        for (name, bytes) in files {
            let px = decode(&bytes).unwrap_or_else(|| panic!("{name}"));
            assert!(px.chunks_exact(4).any(|p| p[3] > 0), "{name} is not blank");
        }
    }
}
