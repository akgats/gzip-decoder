#![warn(clippy::all)]

use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug)]
pub enum GzipError {
  Eof,
  BadMagic,
  UnsupportedMethod(u8),
  ReservedFlags(u8),
  Utf8,
  InvalidNonCompressedBlock,
  InvalidHuffmanCode,
  InvalidBlockType,
  InvalidLengthSymbol(u16),
  InvalidDistanceSymbol(u16),
  InvalidDistanceValue { distance: usize, available: usize },
  Crc32Mismatch { expected: u32, actual: u32 },
  IsizeMismatch { expected: u32, actual: u32 },
  InvalidCodeLengthRepeat,
}


/// BitReader reads bits in the same order as defined by RFC 1951:
/// bits inside each byte are consumed starting from the least-significant bit (LSB).
/// 
/// In this implementation:
///   - `bit_buf` stores unread bits.
///   - The lowest bits of `bit_buf` are always the next bits to read.
///   - `bit_len` tells how many valid bits are currently in `bit_buf`.
struct BitReader<'a> {
  data: &'a [u8],
  byte_pos: usize,

  bit_buf: u64,
  bit_len: u32,
}

impl<'a> BitReader<'a> {
  fn new(data: &'a [u8]) -> Self {
    Self {
      data,
      byte_pos: 0,
      bit_buf: 0,
      bit_len: 0,
    }
  }

  fn fill(&mut self, need_bits: u32) -> Result<(), GzipError> {
    while self.bit_len < need_bits {
      if self.byte_pos >= self.data.len() {
        return Err(GzipError::Eof);
      }
      let b = self.data[self.byte_pos] as u64;
      self.byte_pos += 1;
      self.bit_buf |= b << self.bit_len; // LSB-first
      self.bit_len += 8;
    }
    Ok(())
  }

  fn read_bits(&mut self, n: u32) -> Result<u32, GzipError> {
    if n == 0 {
      return Ok(0);
    }
    self.fill(n)?;
    let mask = (1u64 << n) - 1;
    let out = (self.bit_buf & mask) as u32;
    self.bit_buf >>= n;
    self.bit_len -= n;
    Ok(out)
  }

  fn align_to_byte(&mut self) {
    let drop = self.bit_len % 8;
    if drop != 0 {
      self.bit_buf >>= drop;
      self.bit_len -= drop;
    }
  }

  fn is_empty_aligned(&mut self) -> bool {
    self.align_to_byte();
    self.byte_pos >= self.data.len()
  }

  fn read_u8_aligned(&mut self) -> Result<u8, GzipError> {
    self.align_to_byte();
    if self.byte_pos + 1 > self.data.len() {
      return Err(GzipError::Eof);
    }
    let b = self.data[self.byte_pos];
    self.byte_pos += 1;
    Ok(b)
  }

  fn read_u16_le_aligned(&mut self) -> Result<u16, GzipError> {
    self.align_to_byte();
    if self.byte_pos + 2 > self.data.len() {
      return Err(GzipError::Eof);
    }
    let lo = self.data[self.byte_pos];
    let hi = self.data[self.byte_pos + 1];
    self.byte_pos += 2;
    Ok(u16::from_le_bytes([lo, hi]))
  }

  fn read_u32_le_aligned(&mut self) -> Result<u32, GzipError> {
    self.align_to_byte();
    if self.byte_pos + 4 > self.data.len() {
      return Err(GzipError::Eof);
    }
    let b0 = self.data[self.byte_pos];
    let b1 = self.data[self.byte_pos + 1];
    let b2 = self.data[self.byte_pos + 2];
    let b3 = self.data[self.byte_pos + 3];
    self.byte_pos += 4;
    Ok(u32::from_le_bytes([b0, b1, b2, b3]))
  }

  fn read_bytes_aligned(&mut self, n: usize) -> Result<&'a [u8], GzipError> {
    self.align_to_byte();
    if self.byte_pos + n > self.data.len() {
      return Err(GzipError::Eof);
    }
    let s = &self.data[self.byte_pos..self.byte_pos + n];
    self.byte_pos += n;
    Ok(s)
  }

  fn skip_bytes_aligned(&mut self, n: usize) -> Result<(), GzipError> {
    self.align_to_byte();
    if self.byte_pos + n > self.data.len() {
      return Err(GzipError::Eof);
    }
    self.byte_pos += n;
    Ok(())
  }

  fn read_cstr_aligned(&mut self) -> Result<Vec<u8>, GzipError> {
    self.align_to_byte();
    let start = self.byte_pos;
    while self.byte_pos < self.data.len() {
      if self.data[self.byte_pos] == 0 {
        let bytes = self.data[start..self.byte_pos].to_vec();
        self.byte_pos += 1; // consume '\0'
        return Ok(bytes);
      }
      self.byte_pos += 1;
    }
    Err(GzipError::Eof) // no terminator
  }
}

/// First, let's take a look at a tree below:
///                        /\              Symbol    Code
///                       0  1             ------    ----
///                      /    \                A      00
///                     /\     B               B       1
///                    0  1                    C     011
///                   /    \                   D     010
///                  A     /\
///                       0  1
///                      /    \
///                     D      C
/// We should be able to notice that there are 2 columns of data on the right: Symbol and Code.
/// Symbol is the alphabet we want to encode, Code is the bits after encoding.
/// With the above tree, then we can walk from the top to the leaf to get the decoded result(Symbol).
/// Huffman is an algorithm could be used to create a tree like above used for data compression.
///
/// For a decoder, we need to know 2 things:
/// 1. How to create the tree(done with the new method)
/// 2. How to decode a symbol(done the decode_symbol method)
struct HuffmanTree {
  maps: Vec<HashMap<u32, u16>>,
  max_bits: u8,
}

impl HuffmanTree {
  /// Construct a canonical Huffman decoding table from symbol code lengths.
  ///
  ///
  /// Instead of building an explicit binary tree structure,
  /// Since it is not efficient to store a real tree strucure, we actually just store a map from Code to Symbol.
  /// For example, for the above tree and table, we can have a map like:
  ///   {
  ///     1: B,
  ///     00: A,
  ///     011: C,
  ///     010: D,
  ///   }
  ///
  /// Again for efficiency, we will not create the map directly from key value pairs, we will create it from the
  /// length of the Code, which is how many bits the Code needed. The method is called Canonical Huffman code.
  /// And the algorithm has been cleared defined in section: 3.2.2. Use of Huffman coding in the "deflate" format
  ///
  /// Construct a canonical Huffman decoding table from symbol code lengths.
  ///
  /// Instead of building an explicit binary tree structure, we construct
  /// canonical Huffman codes based solely on the code lengths.
  ///
  /// For example, given a tree like:
  ///
  /// ```text
  ///     Symbol  Code
  ///     ------  ----
  ///        A     00
  ///        B      1
  ///        C    011
  ///        D    010
  /// ```
  /// We store mappings from (bit-length, code) → symbol.
  ///
  /// The canonical Huffman algorithm assigns codes in increasing
  /// lexicographic order based on code lengths, as defined in the sepc
  /// (section: 3.2.2. Use of Huffman coding in the "deflate" format)
  fn new(lengths: &[u8], max_bits: u8) -> Self {
    let mut bl_count = vec![0; (max_bits as usize) + 1];
    for &l in lengths {
      bl_count[l as usize] += 1;
    }

    let mut code = 0;
    let mut next_code: Vec<u32> = vec![0; (max_bits as usize) + 1];
    for bits in 1..=max_bits as usize {
      code = (code + bl_count[bits - 1]) << 1;
      next_code[bits] = code;
    }

    let mut maps: Vec<HashMap<u32, u16>> = (0..=max_bits).map(|_| HashMap::new()).collect();
    for (symbol, &len) in lengths.iter().enumerate() {
      if len == 0 {
        continue;
      }
      let code = next_code[len as usize];
      next_code[len as usize] += 1;

      // In DEFLATE, canonical Huffman codes are defined MSB-first,
      // but bits in the byte stream are packed LSB-first.
      // Therefore, the bits of each Huffman code appear reversed
      // in the stream. We reverse the canonical code here so it
      // matches the order produced by BitReader.
      let code_rev = code.reverse_bits() >> (32 - len);
      maps[len as usize].insert(code_rev, symbol as u16);
    }

    Self { maps, max_bits }
  }

  /// Conceptually similar to walking down a Huffman tree:
  /// - Read one bit at a time
  /// - Accumulate bits into a prefix code
  /// - After each bit, check it matches a symbol in the canonical table
  /// - If a match is found, return the corresponding symbol
  /// - If no symbol matches after `max_bits` bits, the stream is invalid.
  fn decode_symbol(&self, br: &mut BitReader) -> Result<u16, GzipError> {
    let mut code = 0u32;
    for len in 1..=self.max_bits {
      let bit = br.read_bits(1)?;
      code |= bit << (len as u32 - 1);

      if let Some(&sym) = self.maps[len as usize].get(&code) {
        return Ok(sym);
      }
    }
    Err(GzipError::InvalidHuffmanCode)
  }
}

/// Get the code_lengths array for code length huffman tree.
fn get_code_length_code_lengths(br: &mut BitReader) -> Result<(Vec<u8>, u8), GzipError> {
  // 4 Bits: HCLEN, # of Code Length codes - 4     (4 - 19)
  // hclen shows how many code-length entries are stored in the stream, which is in range (4 - 19).
  // Only the first `hclen` symbols are present in the bitstream; the remaining symbols implicitly have length 0.
  let hclen = br.read_bits(4)? as usize + 4;

  const CODE_LENGTHS_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
  ];
  let mut code_length_code_lengths = vec![0u8; 19];
  for &sym in CODE_LENGTHS_ORDER.iter().take(hclen) {
    // Each code length is encoded using 3 bits.
    code_length_code_lengths[sym] = br.read_bits(3)? as u8;
  }
  Ok((code_length_code_lengths, 7))
}

fn decode_dynamic_huffman_code_lengths(
  br: &mut BitReader,
  code_length_huffman_tree: &HuffmanTree,
  hlit: usize,
  hdist: usize,
) -> Result<Vec<u8>, GzipError> {
  let total = hlit + hdist;
  let mut lengths: Vec<u8> = Vec::with_capacity(total);
  let mut prev_len: u8 = 0;

  while lengths.len() < total {
    //     17: Repeat a code length of 0 for 3 - 10 times.   (3 bits of length)
    //     18: Repeat a code length of 0 for 11 - 138 times  (7 bits of length)
    let sym = code_length_huffman_tree.decode_symbol(br)?;

    match sym {
      // 0 - 15: Represent code lengths of 0 - 15
      0..=15 => {
        let v = sym as u8;
        lengths.push(v);
        prev_len = v;
      }
      // 16: Copy the previous code length 3 - 6 times.
      //     The next 2 bits indicate repeat length
      //           (0 = 3, ... , 3 = 6)
      16 => {
        if lengths.is_empty() {
          return Err(GzipError::InvalidHuffmanCode);
        }
        let repeat = br.read_bits(2)? as usize + 3;
        if lengths.len() + repeat > total {
          return Err(GzipError::InvalidCodeLengthRepeat);
        }
        lengths.resize(lengths.len() + repeat, prev_len);
      }
      // 17: Repeat a code length of 0 for 3 - 10 times.
      //     (3 bits of length)
      17 => {
        let repeat = br.read_bits(3)? as usize + 3;
        if lengths.len() + repeat > total {
          return Err(GzipError::InvalidCodeLengthRepeat);
        }
        lengths.resize(lengths.len() + repeat, 0);
        prev_len = 0;
      }
      // 18: Repeat a code length of 0 for 11 - 138 times
      //     (7 bits of length)
      18 => {
        let repeat = br.read_bits(7)? as usize + 11;
        if lengths.len() + repeat > total {
          return Err(GzipError::InvalidCodeLengthRepeat);
        }
        lengths.resize(lengths.len() + repeat, 0);
        prev_len = 0;
      }
      _ => return Err(GzipError::InvalidHuffmanCode),
    }
  }

  Ok(lengths)
}

/// Decode a DEFLATE match length from a literal/length symbol (257..=285).
/// The length is `LEN_BASE[idx] + extra_bits_value`, where `idx = symbol - 257`.
///
/// ```text
///        Extra               Extra               Extra
/// Code Bits Length(s) Code Bits Lengths   Code Bits Length(s)
/// ---- ---- ------     ---- ---- -------   ---- ---- -------
///   257   0     3       267   1   15,16     277   4   67-82
///   258   0     4       268   1   17,18     278   4   83-98
///   259   0     5       269   2   19-22     279   4   99-114
///   260   0     6       270   2   23-26     280   4  115-130
///   261   0     7       271   2   27-30     281   5  131-162
///   262   0     8       272   2   31-34     282   5  163-194
///   263   0     9       273   3   35-42     283   5  195-226
///   264   0    10       274   3   43-50     284   5  227-257
///   265   1  11,12      275   3   51-58     285   0    258
///   266   1  13,14      276   3   59-66
/// ```
fn decode_match_length(br: &mut BitReader, length_symbol: u16) -> Result<usize, GzipError> {
  const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
  ];
  const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
  ];

  let idx = (length_symbol - 257) as usize;

  let extra_bits = LEN_EXTRA[idx] as u32;
  let extra = if extra_bits == 0 {
    0
  } else {
    br.read_bits(extra_bits)? as u16
  };

  Ok((LEN_BASE[idx] + extra) as usize)
}

/// Decode a DEFLATE match distance from the distance Huffman tree.
/// The decoded distance is `DIST_BASE[idx] + extra_bits_value`.
///
/// ```text
///     Extra           Extra               Extra
/// Code Bits Dist  Code Bits   Dist     Code Bits Distance
/// ---- ---- ----  ---- ----  ------    ---- ---- --------
///   0   0    1     10   4     33-48    20    9   1025-1536
///   1   0    2     11   4     49-64    21    9   1537-2048
///   2   0    3     12   5     65-96    22   10   2049-3072
///   3   0    4     13   5     97-128   23   10   3073-4096
///   4   1   5,6    14   6    129-192   24   11   4097-6144
///   5   1   7,8    15   6    193-256   25   11   6145-8192
///   6   2   9-12   16   7    257-384   26   12  8193-12288
///   7   2  13-16   17   7    385-512   27   12 12289-16384
///   8   3  17-24   18   8    513-768   28   13 16385-24576
///   9   3  25-32   19   8   769-1024   29   13 24577-32768
/// ```
fn decode_match_distance(br: &mut BitReader, dist_tree: &HuffmanTree) -> Result<usize, GzipError> {
  const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
  ];
  const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
  ];

  let distance_symbol = dist_tree.decode_symbol(br)?;

  if distance_symbol > 29 {
    return Err(GzipError::InvalidDistanceSymbol(distance_symbol));
  }

  let idx = distance_symbol as usize;

  let extra_bits = DIST_EXTRA[idx] as u32;
  let extra = if extra_bits == 0 {
    0
  } else {
    br.read_bits(extra_bits)? as u16
  };

  Ok((DIST_BASE[idx] + extra) as usize)
}

/// Perform an LZ77 back-reference copy.
/// Copies `length` bytes from `distance` bytes before the current end of `output`, appending them to `output`.
fn copy_backref(output: &mut Vec<u8>, distance: usize, length: usize) -> Result<(), GzipError> {
  if distance == 0 || distance > output.len() {
    return Err(GzipError::InvalidDistanceValue {
      distance,
      available: output.len(),
    });
  }
  // Note that overlapping may happen
  // as `output` grows during the loop, newly written bytes may become the source for subsequent bytes
  let start = output.len() - distance;
  for i in 0..length {
    let b = output[start + i];
    output.push(b);
  }

  Ok(())
}

fn decode_huffman_block_data(
  br: &mut BitReader,
  output: &mut Vec<u8>,
  literal_length_tree: &HuffmanTree,
  distance_tree: &HuffmanTree,
) -> Result<(), GzipError> {
  loop {
    let symbol = literal_length_tree.decode_symbol(br)?;
    match symbol {
      // literal
      0..=255 => output.push(symbol as u8),

      // end
      256 => return Ok(()),

      // 257..285 represent length codes
      257..=285 => {
        let length = decode_match_length(br, symbol)?;
        let distance = decode_match_distance(br, distance_tree)?;
        copy_backref(output, distance, length)?;
      }

      _ => return Err(GzipError::InvalidLengthSymbol(symbol)),
    }
  }
}

/// Any bits of input up to the next byte boundary are ignored.
/// The rest of the block consists of the following information:
///    0   1   2   3   4...
///  +---+---+---+---+================================+
///  |  LEN  | NLEN  |... LEN bytes of literal data...|
///  +---+---+---+---+================================+
/// LEN is the number of data bytes in the block.
/// NLEN is the one's complement of LEN.
fn decode_non_compressed_block(br: &mut BitReader, out: &mut Vec<u8>) -> Result<(), GzipError> {
  let len = br.read_u16_le_aligned()?;
  let nlen = br.read_u16_le_aligned()?;

  if nlen != !len {
    return Err(GzipError::InvalidNonCompressedBlock);
  }
  let raw = br.read_bytes_aligned(len as usize)?;
  out.extend_from_slice(raw);

  Ok(())
}

fn get_fixed_huffman_trees() -> (&'static HuffmanTree, &'static HuffmanTree) {
  static LITERAL_LENGTH_HUFFMAN_TREE: OnceLock<HuffmanTree> = OnceLock::new();
  static DISTANCE_HUFFMAN_TREE: OnceLock<HuffmanTree> = OnceLock::new();

  let literal_length_huffman_tree = LITERAL_LENGTH_HUFFMAN_TREE.get_or_init(|| {
    // Lit Value    Bits
    // ---------    ----
    //   0 - 143     8
    // 144 - 255     9
    // 256 - 279     7
    // 280 - 287     8
    let mut lengths = vec![0u8; 288];
    lengths[..=143].fill(8);
    lengths[144..=255].fill(9);
    lengths[256..=279].fill(7);
    lengths[280..=287].fill(8);
    HuffmanTree::new(&lengths, 9)
  });

  let distance_huffman_tree = DISTANCE_HUFFMAN_TREE.get_or_init(|| {
    // Distance codes 0-31 are represented by (fixed-length) 5-bit codes
    let lengths = vec![5u8; 32];
    HuffmanTree::new(&lengths, 5)
  });

  (literal_length_huffman_tree, distance_huffman_tree)
}

fn decode_fixed_huffman_block(br: &mut BitReader, out: &mut Vec<u8>) -> Result<(), GzipError> {
  let (literal_length_huffman_tree, distance_huffman_tree) = get_fixed_huffman_trees();

  decode_huffman_block_data(br, out, literal_length_huffman_tree, distance_huffman_tree)?;
  Ok(())
}

/// There are 2 levels of huffman tree for dynamic huffman data.
///
/// The top level is the same as fixed buffman tree, we will have 2 trees:
///   - literal_length_huffman_tree
///   - distance_huffman_tree
///
/// To create the above 2 trees, we need the `code_lengths` array.
///
/// Instead of reading it directly from files, `code_lengths` array itself is encoded by another huffman tree,
/// which is the low level huffman tree, and we call it code length huffman tree.
///
/// To create the code length huffman tree, we need its `code_lengths` array too.
/// This time, we read it directly from the files.
fn decode_dynamic_huffman_block(br: &mut BitReader, out: &mut Vec<u8>) -> Result<(), GzipError> {
  // 5 Bits: HLIT, # of Literal/Length codes - 257 (257 - 286)
  // hlit show how many literal/length symbols will have code lengths defined
  // Like in fixed huffman, The literal/length alphabet has 288 possible symbols: 0..=287
  // But for dynamic tree, it doesn't need to define all 288, only the ones used.
  // So the code lengths for hlit..=287 will be 0 implicitly
  let hlit = br.read_bits(5)? as usize + 257;

  // 5 Bits: HDIST, # of Distance codes - 1        (1 - 32)
  // The distance alphabet has 32 possible symbols: 0..31
  // Same as above, not all need to be defined.
  let hdist = br.read_bits(5)? as usize + 1;

  let (code_length_code_lengths, code_length_code_max_bits) = get_code_length_code_lengths(br)?;
  let code_length_huffman_tree =
    HuffmanTree::new(&code_length_code_lengths, code_length_code_max_bits);

  let code_lengths =
    decode_dynamic_huffman_code_lengths(br, &code_length_huffman_tree, hlit, hdist)?;

  // Pad to full literal/length alphabet size (288)
  let mut literal_length_code_lengths = vec![0u8; 288];
  literal_length_code_lengths[..hlit].copy_from_slice(&code_lengths[..hlit]);
  let literal_length_huffman_tree = HuffmanTree::new(&literal_length_code_lengths, 15);

  // Pad to full distance alphabet size (32)
  let mut distance_code_lengths = vec![0u8; 32];
  distance_code_lengths[..hdist].copy_from_slice(&code_lengths[hlit..hlit + hdist]);
  let distance_huffman_tree = HuffmanTree::new(&distance_code_lengths, 15);

  decode_huffman_block_data(
    br,
    out,
    &literal_length_huffman_tree,
    &distance_huffman_tree,
  )?;
  Ok(())
}

/// There are 2 types of huffman tree in gzip, fixed and dynamic.
/// Fixed huffman tree means, the data needed to create the tree has been defined in spec, we can create it
/// with predefined values and then use it for decoding.
/// Dynamic huffman tree means, the data needed to create the tree has also been encoded in the file, so we
/// first read the data to create the tree, then use it for decoding.
fn deflate_decode(br: &mut BitReader) -> Result<Vec<u8>, GzipError> {
  let mut out: Vec<u8> = Vec::new();
  loop {
    let bfinal = br.read_bits(1)? != 0;

    //  BTYPE specifies how the data are compressed, as follows:
    //     00 - no compression
    //     01 - compressed with fixed Huffman codes
    //     10 - compressed with dynamic Huffman codes
    //     11 - reserved (error)
    match br.read_bits(2)? {
      0 => decode_non_compressed_block(br, &mut out)?,
      1 => decode_fixed_huffman_block(br, &mut out)?,
      2 => decode_dynamic_huffman_block(br, &mut out)?,
      3 => return Err(GzipError::InvalidBlockType),
      _ => unreachable!(),
    };

    if bfinal {
      break;
    }
  }

  Ok(out)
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
  fn parse(br: &mut BitReader) -> Result<Self, GzipError> {
    let id1 = br.read_u8_aligned()?;
    let id2 = br.read_u8_aligned()?;
    if id1 != 0x1f || id2 != 0x8b {
      return Err(GzipError::BadMagic);
    }

    // CM = 8 denotes the "deflate"
    let cm = br.read_u8_aligned()?;
    if cm != 8 {
      return Err(GzipError::UnsupportedMethod(cm));
    }

    let flg = br.read_u8_aligned()?;

    // Reserved bits must be zero
    if (flg & 0b1110_0000) != 0 {
      return Err(GzipError::ReservedFlags(flg));
    }

    const FHCRC: u8 = 1 << 1;
    const FEXTRA: u8 = 1 << 2;
    const FNAME: u8 = 1 << 3;
    const FCOMMENT: u8 = 1 << 4;

    let mtime = br.read_u32_le_aligned()?;
    let xfl = br.read_u8_aligned()?;
    let os = br.read_u8_aligned()?;

    let mut filename = None;
    let mut comment = None;

    if (flg & FEXTRA) != 0 {
      let xlen = br.read_u16_le_aligned()? as usize;
      br.skip_bytes_aligned(xlen)?;
    }

    if (flg & FNAME) != 0 {
      let bytes = br.read_cstr_aligned()?;
      filename = Some(
        std::str::from_utf8(&bytes)
          .map_err(|_| GzipError::Utf8)?
          .to_string(),
      );
    }

    if (flg & FCOMMENT) != 0 {
      let bytes = br.read_cstr_aligned()?;
      comment = Some(
        std::str::from_utf8(&bytes)
          .map_err(|_| GzipError::Utf8)?
          .to_string(),
      );
    }

    if (flg & FHCRC) != 0 {
      br.skip_bytes_aligned(2)?; // skip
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
  fn parse(br: &mut BitReader) -> Result<Self, GzipError> {
    let crc32 = br.read_u32_le_aligned()?;
    let isize = br.read_u32_le_aligned()?;
    Ok(Self { crc32, isize })
  }
}

pub fn decode_gzip(data: &[u8]) -> Result<Vec<u8>, GzipError> {
  let mut br = BitReader::new(data);
  let crc = Crc32::new();

  let mut all_out = Vec::new();

  while !br.is_empty_aligned() {
    let _header = GzipHeader::parse(&mut br)?;

    let out = deflate_decode(&mut br)?;

    br.align_to_byte();
    let trailer = GzipTrailer::parse(&mut br)?;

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

#[cfg(test)]
mod tests {
  use super::*;
  use flate2::{Compression, write::GzEncoder};
  use std::io::Write;

  fn gzip_bytes(input: &[u8], level: Compression) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), level);
    enc.write_all(input).unwrap();
    enc.finish().unwrap()
  }

  #[test]
  fn roundtrip_empty_none() {
    let input = b"";
    let gz = gzip_bytes(input, Compression::none());
    let out = decode_gzip(&gz).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_none() {
    let input = b"hello gzip\n";
    let gz = gzip_bytes(input, Compression::none());
    let out = decode_gzip(&gz).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_fast() {
    let input = b"hello hello hello hello\n";
    let gz = gzip_bytes(input, Compression::fast());
    let out = decode_gzip(&gz).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_default() {
    let input = b"some repeating repeating repeating text...\n";
    let gz = gzip_bytes(input, Compression::default());
    let out = decode_gzip(&gz).unwrap();
    assert_eq!(out, input);
  }

  #[test]
  fn roundtrip_small_best() {
    let input = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
    let gz = gzip_bytes(input, Compression::best());
    let out = decode_gzip(&gz).unwrap();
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

    let out = decode_gzip(&concat).unwrap();

    let mut expected = Vec::new();
    expected.extend_from_slice(a);
    expected.extend_from_slice(b);

    assert_eq!(out, expected);
  }
}
