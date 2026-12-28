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

pub(crate) fn copy(
    mut input: impl std::io::Read,
    mut output: impl std::io::Write,
) -> std::io::Result<(String, i64)> {
    let mut digest = Sha256::new();
    let mut bytes = 0i64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        bytes = bytes
            .checked_add(n as i64)
            .ok_or_else(|| std::io::Error::other("File size exceeds addressable storage"))?;
        digest.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
    }
    Ok((hex(&digest.finalize()), bytes))
}
pub(crate) fn file(path: &std::path::Path) -> std::io::Result<(String, i64)> {
    copy(std::fs::File::open(path)?, std::io::sink())
}
