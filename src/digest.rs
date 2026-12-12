// SPDX-License-Identifier: MPL-2.0
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut result, "{byte:02x}").expect("write to String");
    }
    result
}
pub(crate) fn bytes(value: &[u8]) -> String {
    hex(&Sha256::digest(value))
}
