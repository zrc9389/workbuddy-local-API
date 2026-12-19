//! 宽松解析标准 16 字节 UUID（兼容 v1/v3/v4/v5 及机场常见自定义 32 位十六进制 UUID）。

use std::io;

pub fn parse_uuid(s: &str) -> io::Result<Vec<u8>> {
    let hex: String = s.trim().chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid UUID length: {s}"),
        ));
    }
    let mut out = Vec::with_capacity(16);
    for i in (0..32).step_by(2) {
        let byte = u8::from_str_radix(&hex[i..i + 2], 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid UUID hex: {s}")))?;
        out.push(byte);
    }
    Ok(out)
}
