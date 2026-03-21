use std::io::{self, BufRead, Cursor};

use deflate::{DeflateError, decode_deflate_reader};

#[derive(Debug)]
pub enum GzipError {
  Eof,
  Io(io::Error),
  BadMagic,
  UnsupportedMethod(u8),
  ReservedFlags(u8),
  Utf8,
  Deflate(DeflateError),
  Crc32Mismatch { expected: u32, actual: u32 },
  IsizeMismatch { expected: u32, actual: u32 },
}

impl From<DeflateError> for GzipError {
  fn from(err: DeflateError) -> Self {
    match err {
      DeflateError::Eof => Self::Eof,
      DeflateError::Io(err) => Self::Io(err),
      other => Self::Deflate(other),
    }
  }
}

struct GzipReader<R> {
  reader: R,
}

impl<R: BufRead> GzipReader<R> {
  fn new(reader: R) -> Self {
    Self { reader }
  }

  fn get_mut(&mut self) -> &mut R {
    &mut self.reader
  }

  fn map_io_error(err: io::Error) -> GzipError {
    if err.kind() == io::ErrorKind::UnexpectedEof {
      GzipError::Eof
    } else {
      GzipError::Io(err)
    }
  }

  fn is_empty(&mut self) -> Result<bool, GzipError> {
    let buf = self.reader.fill_buf().map_err(Self::map_io_error)?;
    Ok(buf.is_empty())
  }

  fn read_u8(&mut self) -> Result<u8, GzipError> {
    let mut buf = [0u8; 1];
    self
      .reader
      .read_exact(&mut buf)
      .map_err(Self::map_io_error)?;
    Ok(buf[0])
  }

  fn read_u16_le(&mut self) -> Result<u16, GzipError> {
    let mut buf = [0u8; 2];
    self
      .reader
      .read_exact(&mut buf)
      .map_err(Self::map_io_error)?;
    Ok(u16::from_le_bytes(buf))
  }

  fn read_u32_le(&mut self) -> Result<u32, GzipError> {
    let mut buf = [0u8; 4];
    self
      .reader
      .read_exact(&mut buf)
      .map_err(Self::map_io_error)?;
    Ok(u32::from_le_bytes(buf))
  }

  fn skip_bytes(&mut self, n: usize) -> Result<(), GzipError> {
    let mut remaining = n;
    while remaining > 0 {
      let to_consume = {
        let buf = self.reader.fill_buf().map_err(Self::map_io_error)?;
        if buf.is_empty() {
          return Err(GzipError::Eof);
        }
        remaining.min(buf.len())
      };
      self.reader.consume(to_consume);
      remaining -= to_consume;
    }
    Ok(())
  }

  fn read_cstr(&mut self) -> Result<Vec<u8>, GzipError> {
    let mut out = Vec::new();
    loop {
      let (to_consume, found_nul) = {
        let buf = self.reader.fill_buf().map_err(Self::map_io_error)?;
        if buf.is_empty() {
          return Err(GzipError::Eof);
        }

        if let Some(pos) = buf.iter().position(|&b| b == 0) {
          out.extend_from_slice(&buf[..pos]);
          (pos + 1, true)
        } else {
          out.extend_from_slice(buf);
          (buf.len(), false)
        }
      };

      self.reader.consume(to_consume);

      if found_nul {
        return Ok(out);
      }
    }
  }
}

/// +---+---+---+---+---+---+---+---+---+---+
/// |ID1|ID2|CM |FLG|     MTIME     |XFL|OS | (more-->)
/// +---+---+---+---+---+---+---+---+---+---+
#[derive(Debug, Default)]
#[allow(dead_code)]
struct GzipHeader {
  mtime: u32,
  xfl: u8,
  os: u8,
  filename: Option<String>,
  comment: Option<String>,
}

impl GzipHeader {
  fn parse(reader: &mut GzipReader<impl BufRead>) -> Result<Self, GzipError> {
    let id1 = reader.read_u8()?;
    let id2 = reader.read_u8()?;
    if id1 != 0x1f || id2 != 0x8b {
      return Err(GzipError::BadMagic);
    }

    // CM = 8 denotes the "deflate"
    let cm = reader.read_u8()?;
    if cm != 8 {
      return Err(GzipError::UnsupportedMethod(cm));
    }

    let flg = reader.read_u8()?;

    // Reserved bits must be zero
    if (flg & 0b1110_0000) != 0 {
      return Err(GzipError::ReservedFlags(flg));
    }

    const FHCRC: u8 = 1 << 1;
    const FEXTRA: u8 = 1 << 2;
    const FNAME: u8 = 1 << 3;
    const FCOMMENT: u8 = 1 << 4;

    let mtime = reader.read_u32_le()?;
    let xfl = reader.read_u8()?;
    let os = reader.read_u8()?;

    let mut filename = None;
    let mut comment = None;

    if (flg & FEXTRA) != 0 {
      let xlen = reader.read_u16_le()? as usize;
      reader.skip_bytes(xlen)?;
    }

    if (flg & FNAME) != 0 {
      let bytes = reader.read_cstr()?;
      filename = Some(
        std::str::from_utf8(&bytes)
          .map_err(|_| GzipError::Utf8)?
          .to_string(),
      );
    }

    if (flg & FCOMMENT) != 0 {
      let bytes = reader.read_cstr()?;
      comment = Some(
        std::str::from_utf8(&bytes)
          .map_err(|_| GzipError::Utf8)?
          .to_string(),
      );
    }

    if (flg & FHCRC) != 0 {
      reader.skip_bytes(2)?; // skip
    }

    Ok(Self {
      mtime,
      xfl,
      os,
      filename,
      comment,
    })
  }
}

/// Check rfc1952: 8. Appendix: Sample CRC Code
struct Crc32 {
  table: [u32; 256],
}

impl Crc32 {
  fn new() -> Self {
    Self {
      table: Self::make_table(),
    }
  }

  fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for (n, item) in table.iter_mut().enumerate() {
      let mut c = n as u32;
      for _k in 0..8 {
        if (c & 1) != 0 {
          c = 0xEDB88320u32 ^ (c >> 1);
        } else {
          c >>= 1;
        }
      }
      *item = c;
    }
    table
  }

  fn update(&self, crc: u32, buf: &[u8]) -> u32 {
    let mut c = crc ^ 0xFFFF_FFFFu32;
    for &b in buf {
      let idx = ((c ^ (b as u32)) & 0xFF) as usize;
      c = self.table[idx] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFFu32
  }

  fn checksum(&self, buf: &[u8]) -> u32 {
    self.update(0, buf)
  }
}

///  0   1   2   3   4   5   6   7
/// +---+---+---+---+---+---+---+---+
/// |     CRC32     |     ISIZE     |
/// +---+---+---+---+---+---+---+---+
#[derive(Debug)]
struct GzipTrailer {
  crc32: u32,
  isize: u32,
}

impl GzipTrailer {
  fn parse(reader: &mut GzipReader<impl BufRead>) -> Result<Self, GzipError> {
    let crc32 = reader.read_u32_le()?;
    let isize = reader.read_u32_le()?;
    Ok(Self { crc32, isize })
  }
}

pub fn decode_gzip(reader: impl BufRead) -> Result<Vec<u8>, GzipError> {
  let mut reader = GzipReader::new(reader);
  let crc = Crc32::new();
  let mut all_out = Vec::new();

  while !reader.is_empty()? {
    let _header = GzipHeader::parse(&mut reader)?;

    let out = decode_deflate_reader(reader.get_mut())?;

    let trailer = GzipTrailer::parse(&mut reader)?;

    let actual_crc32 = crc.checksum(&out);
    // ISIZE contains the size of the original (uncompressed) input data modulo 2^32.
    let actual_isize = (out.len() as u64 % (1u64 << 32)) as u32;

    if actual_crc32 != trailer.crc32 {
      return Err(GzipError::Crc32Mismatch {
        expected: trailer.crc32,
        actual: actual_crc32,
      });
    }

    if actual_isize != trailer.isize {
      return Err(GzipError::IsizeMismatch {
        expected: trailer.isize,
        actual: actual_isize,
      });
    }

    all_out.extend_from_slice(&out);
  }

  Ok(all_out)
}

pub fn decode_gzip_bytes(data: &[u8]) -> Result<Vec<u8>, GzipError> {
  decode_gzip(Cursor::new(data))
}

#[cfg(test)]
mod tests {
  use super::*;
  use flate2::{
    Compression,
    write::GzEncoder,
  };
  use std::io::{Cursor, Write};

  fn gzip_bytes(input: &[u8], level: Compression) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), level);
    enc.write_all(input).unwrap();
    enc.finish().unwrap()
  }

  #[test]
  fn roundtrip_empty_none() {
    let input = b"";
    let gz = gzip_bytes(input, Compression::none());
    let out = decode_gzip(Cursor::new(&gz)).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_none() {
    let input = b"hello gzip\n";
    let gz = gzip_bytes(input, Compression::none());
    let out = decode_gzip(Cursor::new(&gz)).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_fast() {
    let input = b"hello hello hello hello\n";
    let gz = gzip_bytes(input, Compression::fast());
    let out = decode_gzip(Cursor::new(&gz)).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_default() {
    let input = b"some repeating repeating repeating text...\n";
    let gz = gzip_bytes(input, Compression::default());
    let out = decode_gzip(Cursor::new(&gz)).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_best() {
    let input = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
    let gz = gzip_bytes(input, Compression::best());
    let out = decode_gzip(Cursor::new(&gz)).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_multi_member_concat() {
    let a = b"first member: hello hello hello\n";
    let b = b"second member: goodbye goodbye\n";

    let gz1 = gzip_bytes(a, Compression::default());
    let gz2 = gzip_bytes(b, Compression::best());

    let mut concat = Vec::new();
    concat.extend_from_slice(&gz1);
    concat.extend_from_slice(&gz2);

    let out = decode_gzip(Cursor::new(&concat)).unwrap();

    let mut expected = Vec::new();
    expected.extend_from_slice(a);
    expected.extend_from_slice(b);

    assert_eq!(out, expected);
  }

  #[test]
  fn roundtrip_bytes_convenience_api() {
    let input = b"hello from bytes api\n";
    let gz = gzip_bytes(input, Compression::default());
    let out = decode_gzip_bytes(&gz).unwrap();
    assert_eq!(out, input);
  }
}
