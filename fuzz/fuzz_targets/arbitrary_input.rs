#![no_main]

use gzip_decoder::decode_gzip_bytes;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
  let _ = decode_gzip_bytes(data);
});
