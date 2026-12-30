// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The display memory: finds it, gives parts of it to windows, and writes pictures into it.
//!
//! The display is a virtual PCI device whose memory belongs to the Mac's side. This process maps
//! it, and the host may read any part of it at any time.
//!
//! How it works:
//! 1. [`Region::find`] looks for the device in `/sys/bus/pci/devices`, reads from its configuration
//!    where the shared memory is, and maps it.
//! 2. [`Region::alloc`] gives a window the first free stretch that is large enough, and
//!    [`Region::release`] takes it back.
//! 3. [`Region::write`] copies a finished picture to its place.
//!
//! Where it fits:
//! - `compositor.rs` holds the one [`Region`], and asks for room for two pictures for each window.
//! - The Mac's side of the device is in `crates/hv-apple`.

/// The display memory, mapped for as long as the compositor runs, and the list of its free parts.
pub struct Region {
    /// Where the mapping starts in this process.
    pub ptr: *mut u8,
    /// The size of the memory in bytes.
    pub len: u64,
    /// The free stretches as (start, length) in bytes, sorted by their start.
    free: Vec<(u64, u64)>,
}

/// The step in which memory is given out, so that each window starts on a page of the Mac's: 16 kB
/// on Apple silicon. The host insists on 4 kB at least.
const PAGE: u64 = 16 * 1024;
/// The display device's PCI vendor and device number. The vendor is virtio's, and the device number
/// is 0x1040 plus 60, the number `crates/hv-apple` gives the device.
#[cfg(target_os = "linux")]
const DEVICE: (&str, &str) = ("0x1af4", "0x107c");

impl Region {
    /// Finds the display device and maps its shared memory. Fails if there is no such device, if it
    /// names no shared memory, or if the memory cannot be mapped.
    #[cfg(target_os = "linux")]
    pub fn find() -> Result<Self, String> {
        use std::fs;
        use std::os::fd::AsRawFd;
        for entry in fs::read_dir("/sys/bus/pci/devices")
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let p = entry.path();
            let read = |f: &str| {
                fs::read_to_string(p.join(f))
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            if (read("vendor").as_str(), read("device").as_str()) != DEVICE {
                continue;
            }
            let config = fs::read(p.join("config")).map_err(|e| e.to_string())?;
            let (bar, offset, len) = shm_cap(&config).ok_or("no shared memory capability")?;
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(p.join(format!("resource{bar}")))
                .map_err(|e| e.to_string())?;
            // SAFETY: this is a new mapping at an address the system chooses, so it covers nothing
            // in use.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    offset as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err("cannot map the display memory".into());
            }
            return Ok(Self {
                ptr: ptr as *mut u8,
                len,
                free: vec![(0, len)],
            });
        }
        Err("no display device".into())
    }

    /// Returns a region of ordinary memory, for the tests. The memory is never freed.
    #[cfg(test)]
    pub fn anonymous(len: u64) -> Self {
        let memory = vec![0u64; (len / 8) as usize].leak();
        Self {
            ptr: memory.as_mut_ptr().cast(),
            len,
            free: vec![(0, len)],
        }
    }

    /// Takes the first free stretch of at least `bytes`, rounded up to whole pages, and returns
    /// where it starts. Returns `None` if no free stretch is large enough.
    pub fn alloc(&mut self, bytes: u64) -> Option<u64> {
        let need = bytes.div_ceil(PAGE) * PAGE;
        let i = self.free.iter().position(|(_, l)| *l >= need)?;
        let (start, len) = self.free[i];
        if len == need {
            self.free.remove(i);
        } else {
            self.free[i] = (start + need, len - need);
        }
        Some(start)
    }

    /// Gives back the stretch of `bytes` at `start`, and joins it with the free ones beside it.
    pub fn release(&mut self, start: u64, bytes: u64) {
        let len = bytes.div_ceil(PAGE) * PAGE;
        self.free.push((start, len));
        self.free.sort();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (s, l) in self.free.drain(..) {
            match merged.last_mut() {
                Some((ms, ml)) if *ms + *ml == s => *ml += l,
                _ => merged.push((s, l)),
            }
        }
        self.free = merged;
    }

    /// Copies `src` into the memory at `at`. Both are whole pixels of 4 bytes.
    ///
    /// The processor treats this memory as a device's, where a store at an address that is not a
    /// multiple of its size faults, and so does the instruction with which `memset` clears memory
    /// (DC ZVA). So the copy is made here in stores of 8 bytes, each at a multiple of 8.
    ///
    /// A single pixel may be left at either end, which is written as 4 bytes. It must not be
    /// rounded up to 8: a window's second picture starts right after its first, and the host may be
    /// showing one while the other is written.
    ///
    /// Panics if the pixels do not fit in the memory.
    pub fn write(&self, at: u64, src: &[u8]) {
        let end = at.checked_add(src.len() as u64);
        assert!(end.is_some_and(|end| end <= self.len));
        assert!(at.is_multiple_of(4) && src.len().is_multiple_of(4));
        // SAFETY: `at` is inside the mapping, as was just checked.
        let start = unsafe { self.ptr.add(at as usize) };
        let first = if at.is_multiple_of(8) {
            0
        } else {
            src.len().min(4)
        };
        let (head, rest) = src.split_at(first);
        let (middle, tail) = rest.split_at(rest.len() / 8 * 8);
        let pixel = |at: usize, four: &[u8]| {
            let v = u32::from_ne_bytes(four.try_into().expect("a pixel"));
            // SAFETY: the address is within `start..start + src.len()` and a multiple of 4, since
            // the mapping starts on a page. The store is volatile because the host reads the memory
            // from outside this VM.
            unsafe { start.add(at).cast::<u32>().write_volatile(v) };
        };
        if !head.is_empty() {
            pixel(0, head);
        }
        for (i, eight) in middle.chunks_exact(8).enumerate() {
            let v = u64::from_ne_bytes(eight.try_into().expect("8 bytes"));
            // SAFETY: as above, and the address is a multiple of 8.
            unsafe { start.add(first + i * 8).cast::<u64>().write_volatile(v) };
        }
        if !tail.is_empty() {
            pixel(first + middle.len(), tail);
        }
    }
}

/// The place in a PCI device's configuration that says where its list of capabilities starts.
const CAPABILITIES: usize = 0x34;
/// The most capabilities that fit in the 256 bytes the list is in. A list that leads back to itself
/// ends after this many.
const MOST_CAPABILITIES: usize = 48;
/// The kind of a capability that the device's maker defines. Virtio's say in their fourth byte what
/// they describe.
const VENDOR_SPECIFIC: u8 = 0x09;
/// The fourth byte of the virtio capability that describes shared memory
/// (`VIRTIO_PCI_CAP_SHARED_MEMORY_CFG`).
const SHARED_MEMORY: u8 = 8;

/// Finds a virtio device's shared memory in its PCI configuration. Returns the number of the memory
/// window (BAR) it is in, where it starts in that window, and its length; `None` if the device
/// lists no shared memory.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn shm_cap(config: &[u8]) -> Option<(u8, u64, u64)> {
    let u32_at = |i: usize| -> Option<u64> {
        Some(u32::from_le_bytes(config.get(i..i + 4)?.try_into().ok()?) as u64)
    };
    let mut ptr = *config.get(CAPABILITIES)? as usize;
    for _ in 0..MOST_CAPABILITIES {
        if ptr == 0 {
            break;
        }
        if *config.get(ptr)? == VENDOR_SPECIFIC && *config.get(ptr + 3)? == SHARED_MEMORY {
            return Some((
                *config.get(ptr + 4)?,
                u32_at(ptr + 8)? | u32_at(ptr + 16)? << 32,
                u32_at(ptr + 12)? | u32_at(ptr + 20)? << 32,
            ));
        }
        ptr = *config.get(ptr + 1)? as usize;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads `n` bytes of the region from `at`.
    fn bytes(r: &Region, at: usize, n: usize) -> Vec<u8> {
        // SAFETY: the bytes are inside memory that is never freed, and nothing else writes to it.
        (at..at + n)
            .map(|i| unsafe { r.ptr.add(i).read() })
            .collect()
    }

    /// A picture with an odd number of pixels is written to its last pixel, and nothing after it is
    /// touched. The picture in the second slot then starts between two multiples of 8.
    #[test]
    fn slots_of_an_odd_number_of_pixels_are_written_whole_and_alone() {
        let r = Region::anonymous(64);
        let slot: Vec<u8> = (1..=12).collect();
        r.write(0, &[9; 64]);
        r.write(0, &slot);
        assert_eq!(bytes(&r, 0, 16), [&slot[..], &[9; 4]].concat());
        r.write(0, &[9; 64]);
        r.write(12, &slot);
        assert_eq!(bytes(&r, 8, 20), [&[9; 4][..], &slot, &[9; 4]].concat());
        r.write(4, &[7; 4]);
        assert_eq!(bytes(&r, 0, 12), [[9; 4], [7; 4], [9; 4]].concat());
        r.write(60, &[]);
    }

    #[test]
    #[should_panic]
    fn nothing_is_written_past_the_end() {
        Region::anonymous(64).write(56, &[1; 12]);
    }

    /// Stretches are whole pages, and two neighbours that were given back become one again.
    #[test]
    fn what_is_given_back_is_given_again_whole() {
        let mut r = Region::anonymous(4 * PAGE);
        let (a, b) = (r.alloc(PAGE + 1).unwrap(), r.alloc(1).unwrap());
        assert_eq!((a, b), (0, 2 * PAGE));
        assert_eq!(r.alloc(2 * PAGE), None);
        r.release(a, PAGE + 1);
        r.release(b, 1);
        assert_eq!(r.alloc(4 * PAGE), Some(0));
    }

    /// The capability is found after another one, and a list without it, in a circle or cut short
    /// gives `None`.
    #[test]
    fn the_shared_memory_is_found_in_the_devices_own_list() {
        let mut config = [0u8; 256];
        config[CAPABILITIES] = 0x40;
        // The first entry is another capability of virtio's. The second is the shared memory, in
        // BAR 2.
        config[0x40..0x44].copy_from_slice(&[VENDOR_SPECIFIC, 0x60, 16, 1]);
        config[0x60..0x65].copy_from_slice(&[VENDOR_SPECIFIC, 0, 24, SHARED_MEMORY, 2]);
        config[0x68] = 0x10;
        config[0x6e] = 0x40;
        config[0x74] = 1;
        assert_eq!(shm_cap(&config), Some((2, 0x10, 0x1_0040_0000)));
        // Now the second entry leads back to the first.
        config[0x60] = 0;
        config[0x61] = 0x40;
        assert_eq!(shm_cap(&config), None);
        assert_eq!(shm_cap(&config[..0x20]), None);
    }
}
