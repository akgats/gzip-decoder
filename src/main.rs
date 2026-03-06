#![warn(clippy::all)]

use std::{env, fs};

fn main() {
  let path = env::args().nth(1).unwrap_or_else(|| {
    eprintln!("usage: gzip_decode <file.gz>");
    std::process::exit(2);
  });

  let data = fs::read(&path).unwrap_or_else(|e| {
    eprintln!("failed to read {path}: {e}");
    std::process::exit(2);
  });

  let out = gzip_decoder::decode_gzip(&data).unwrap_or_else(|e| {
    eprintln!("decode failed: {e:?}");
    std::process::exit(1);
  });

  print!("{}", String::from_utf8_lossy(&out));
}