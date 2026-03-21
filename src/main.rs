#![warn(clippy::all)]

use std::{
  env,
  fs::File,
  io::{BufReader, Write},
};

fn main() {
  let path = env::args().nth(1).unwrap_or_else(|| {
    eprintln!("usage: gzip_decode <file.gz>");
    std::process::exit(2);
  });

  let file = File::open(&path).unwrap_or_else(|e| {
    eprintln!("failed to open {path}: {e}");
    std::process::exit(2);
  });

  let out = gzip_decoder::decode_gzip(BufReader::new(file)).unwrap_or_else(|e| {
    eprintln!("decode failed: {e:?}");
    std::process::exit(1);
  });

  std::io::stdout().write_all(&out).unwrap_or_else(|e| {
    eprintln!("failed to write stdout: {e}");
    std::process::exit(1);
  });
}
