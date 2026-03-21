# GZIP Decoder

A gzip decoder for learning purpose.

## Usage

### Command Line Interface

Decompress a GZIP file:

```bash
cargo run -- <file.gz>
```

### As a Library

```rust
use gzip_decoder::decode_gzip_bytes;

let compressed = std::fs::read("file.gz")?;
let decompressed = decode_gzip_bytes(&compressed)?;
```

If you already have a reader, use the reader-based API:

```rust
use gzip_decoder::decode_gzip;

let file = std::fs::File::open("file.gz")?;
let reader = std::io::BufReader::new(file);
let decompressed = decode_gzip(reader)?;
```

## Development

### Running Tests

Execute the unit test suite:

```bash
cargo test
```

### Fuzz Testing

Run fuzz tests to verify robustness against arbitrary and malformed inputs:

```bash
# GZIP: arbitrary inputs
cargo fuzz run arbitrary_input

# GZIP: roundtrip encoding/decoding
cargo fuzz run valid_gzip_roundtrip
```

## Resources

- [RFC 1952 - GZIP File Format Specification](https://www.ietf.org/rfc/rfc1952.txt)
