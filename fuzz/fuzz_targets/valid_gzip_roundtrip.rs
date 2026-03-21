#![no_main]

use flate2::{write::GzEncoder, Compression};
use libfuzzer_sys::fuzz_target;
use std::io::Write;

use gzip_decoder::decode_gzip_bytes;

fuzz_target!(|data: &[u8]| {
  let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
  encoder.write_all(data).unwrap();
  let gz = encoder.finish().unwrap();

  let decoded = decode_gzip_bytes(&gz).unwrap();

  assert_eq!(decoded, data);
});
