// SPDX-License-Identifier: MIT
//! Test helper: reads the entries of an archive that was never finished, by their local headers.

use std::io::Read;

use flate2::read::DeflateDecoder;

const SIGNATURE: u32 = 0x0403_4B50;
const HEADER_SIZE: usize = 30;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The (name, contents) of every complete entry at the start of `bytes`, in order, with deflated
/// entries decompressed. Stops at the first incomplete or unknown entry.
#[must_use]
pub fn local_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut at = 0;
    while u32_at(bytes, at) == Some(SIGNATURE) {
        let (Some(method), Some(size), Some(name_len), Some(extra_len)) =
            (u16_at(bytes, at + 8), u32_at(bytes, at + 22), u16_at(bytes, at + 26), u16_at(bytes, at + 28))
        else {
            break;
        };
        let (name_len, extra_len) = (usize::from(name_len), usize::from(extra_len));
        let Some(name) = bytes.get(at + HEADER_SIZE..at + HEADER_SIZE + name_len) else { break };
        let data_at = at + HEADER_SIZE + name_len + extra_len;
        let Some(payload) = u32_at(bytes, at + 18)
            .and_then(|stored| bytes.get(data_at..data_at.checked_add(usize::try_from(stored).ok()?)?))
        else {
            break;
        };
        let data = match method {
            METHOD_STORED => payload.to_vec(),
            METHOD_DEFLATED => {
                let mut data = Vec::new();
                if DeflateDecoder::new(payload).read_to_end(&mut data).is_err() || data.len() != size as usize
                {
                    break;
                }
                data
            }
            _ => break,
        };
        found.push((String::from_utf8_lossy(name).into_owned(), data));
        at = data_at + payload.len();
    }
    found
}
