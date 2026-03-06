#![no_main]

use gzip_decoder::decode_gzip;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
  let _ = decode_gzip(data);
});
