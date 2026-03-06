# GZIP Decoder

A pure Rust implementation of a GZIP decoder built for educational purposes, emphasizing code readability and understanding of the DEFLATE compression algorithm.

## Overview

This project implements the GZIP file format (RFC 1952) and DEFLATE compression algorithm (RFC 1951) from scratch. The code is intentionally structured for clarity, making it ideal for learning how GZIP decompression works under the hood.

## Features

- ✅ Full GZIP format support (headers, footers, CRC32 validation)
- ✅ DEFLATE algorithm implementation (uncompressed, fixed Huffman, dynamic Huffman blocks)
- ✅ Command-line interface for decompressing files
- ✅ Comprehensive unit tests
- ✅ Fuzz testing for robustness

## Usage

### Command Line Interface

Decompress a GZIP file:

```bash
cargo run -- <file.gz>
```

### As a Library

```rust
use gzip_decoder::decode_gzip;

let compressed = std::fs::read("file.gz")?;
let decompressed = decode_gzip(&compressed)?;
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
# Test with arbitrary inputs
cargo fuzz run arbitrary_input

# Test roundtrip encoding/decoding
cargo fuzz run valid_gzip_roundtrip
```

## Implementation Details

The decoder implementation can be found in [`src/lib.rs`](src/lib.rs), which includes:

- **BitReader**: Handles bit-level reading as specified in RFC 1951
- **Huffman decoding**: Both fixed and dynamic Huffman code trees
- **DEFLATE blocks**: Support for all three block types (uncompressed, fixed, dynamic)
- **CRC32 validation**: Ensures data integrity

## Resources

- [RFC 1951 - DEFLATE Compressed Data Format Specification](https://www.ietf.org/rfc/rfc1951.txt)
- [RFC 1952 - GZIP File Format Specification](https://www.ietf.org/rfc/rfc1952.txt)
