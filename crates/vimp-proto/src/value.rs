//! Script values as they travel in net events and state bags: a MessagePack subset (nil,
//! bool, int, float, str, bin, array, map), the same encoding FiveM uses for event payloads.

use crate::codec::{DecodeError, MAX_FIELD, MAX_LIST, Result};

/// Deepest nesting accepted when decoding.
pub const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bin(Vec<u8>),
    Array(Vec<Value>),
    /// Kept in order; keys are usually strings or integers.
    Map(Vec<(Value, Value)>),
}

impl Value {
    pub fn str(s: impl Into<String>) -> Self {
        Value::Str(s.into())
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            Value::Float(f) if f.fract() == 0.0 => Some(*f as i64),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(m) => m.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// MessagePack bytes.
    pub fn to_msgpack(&self) -> Vec<u8> {
        let mut out = Vec::new();
        encode(self, &mut out);
        out
    }

    /// Decodes one value; trailing bytes are an error.
    pub fn from_msgpack(data: &[u8]) -> Result<Value> {
        let mut pos = 0;
        let v = decode(data, &mut pos, 0)?;
        if pos != data.len() {
            return Err(DecodeError::Trailing(data.len() - pos));
        }
        Ok(v)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.to_string())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Float(v)
    }
}
impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

fn encode(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Nil => out.push(0xC0),
        Value::Bool(b) => out.push(if *b { 0xC3 } else { 0xC2 }),
        Value::Int(i) => encode_int(*i, out),
        Value::Float(f) => {
            out.push(0xCB);
            out.extend_from_slice(&f.to_be_bytes());
        }
        Value::Str(s) => {
            let n = s.len();
            if n < 32 {
                out.push(0xA0 | n as u8);
            } else if n < 256 {
                out.extend_from_slice(&[0xD9, n as u8]);
            } else if n < 65536 {
                out.push(0xDA);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            } else {
                out.push(0xDB);
                out.extend_from_slice(&(n as u32).to_be_bytes());
            }
            out.extend_from_slice(s.as_bytes());
        }
        Value::Bin(b) => {
            let n = b.len();
            if n < 256 {
                out.extend_from_slice(&[0xC4, n as u8]);
            } else if n < 65536 {
                out.push(0xC5);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            } else {
                out.push(0xC6);
                out.extend_from_slice(&(n as u32).to_be_bytes());
            }
            out.extend_from_slice(b);
        }
        Value::Array(a) => {
            container_head(a.len(), 0x90, 0xDC, 0xDD, out);
            for x in a {
                encode(x, out);
            }
        }
        Value::Map(m) => {
            container_head(m.len(), 0x80, 0xDE, 0xDF, out);
            for (k, x) in m {
                encode(k, out);
                encode(x, out);
            }
        }
    }
}

fn container_head(n: usize, fix: u8, m16: u8, m32: u8, out: &mut Vec<u8>) {
    if n < 16 {
        out.push(fix | n as u8);
    } else if n < 65536 {
        out.push(m16);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(m32);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    }
}

fn encode_int(i: i64, out: &mut Vec<u8>) {
    if (0..128).contains(&i) {
        out.push(i as u8);
    } else if (-32..0).contains(&i) {
        out.push(i as i8 as u8);
    } else if i >= 0 {
        if i <= u8::MAX as i64 {
            out.extend_from_slice(&[0xCC, i as u8]);
        } else if i <= u16::MAX as i64 {
            out.push(0xCD);
            out.extend_from_slice(&(i as u16).to_be_bytes());
        } else if i <= u32::MAX as i64 {
            out.push(0xCE);
            out.extend_from_slice(&(i as u32).to_be_bytes());
        } else {
            out.push(0xCF);
            out.extend_from_slice(&(i as u64).to_be_bytes());
        }
    } else if i >= i8::MIN as i64 {
        out.extend_from_slice(&[0xD0, i as i8 as u8]);
    } else if i >= i16::MIN as i64 {
        out.push(0xD1);
        out.extend_from_slice(&(i as i16).to_be_bytes());
    } else if i >= i32::MIN as i64 {
        out.push(0xD2);
        out.extend_from_slice(&(i as i32).to_be_bytes());
    } else {
        out.push(0xD3);
        out.extend_from_slice(&i.to_be_bytes());
    }
}

fn take<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    if data.len() - *pos < n {
        return Err(DecodeError::Eof);
    }
    let s = &data[*pos..*pos + n];
    *pos += n;
    Ok(s)
}

fn be(data: &[u8], pos: &mut usize, n: usize) -> Result<u64> {
    Ok(take(data, pos, n)?.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b)))
}

fn decode(data: &[u8], pos: &mut usize, depth: usize) -> Result<Value> {
    if depth > MAX_DEPTH {
        return Err(DecodeError::TooDeep);
    }
    let t = take(data, pos, 1)?[0];
    let str_of = |data: &[u8], pos: &mut usize, n: usize| -> Result<Value> {
        if n > MAX_FIELD {
            return Err(DecodeError::TooLong(n));
        }
        let s = take(data, pos, n)?;
        String::from_utf8(s.to_vec()).map(Value::Str).map_err(|_| DecodeError::BadUtf8)
    };
    let bin_of = |data: &[u8], pos: &mut usize, n: usize| -> Result<Value> {
        if n > MAX_FIELD {
            return Err(DecodeError::TooLong(n));
        }
        Ok(Value::Bin(take(data, pos, n)?.to_vec()))
    };
    Ok(match t {
        0x00..=0x7F => Value::Int(i64::from(t)),
        0x80..=0x8F => map_of(data, pos, (t & 0x0F) as usize, depth)?,
        0x90..=0x9F => array_of(data, pos, (t & 0x0F) as usize, depth)?,
        0xA0..=0xBF => str_of(data, pos, (t & 0x1F) as usize)?,
        0xC0 => Value::Nil,
        0xC2 => Value::Bool(false),
        0xC3 => Value::Bool(true),
        0xC4 => {
            let n = be(data, pos, 1)? as usize;
            bin_of(data, pos, n)?
        }
        0xC5 => {
            let n = be(data, pos, 2)? as usize;
            bin_of(data, pos, n)?
        }
        0xC6 => {
            let n = be(data, pos, 4)? as usize;
            bin_of(data, pos, n)?
        }
        0xCA => Value::Float(f64::from(f32::from_bits(be(data, pos, 4)? as u32))),
        0xCB => Value::Float(f64::from_bits(be(data, pos, 8)?)),
        0xCC => Value::Int(be(data, pos, 1)? as i64),
        0xCD => Value::Int(be(data, pos, 2)? as i64),
        0xCE => Value::Int(be(data, pos, 4)? as i64),
        // u64 above i64::MAX wraps, as Lua integers do.
        0xCF => Value::Int(be(data, pos, 8)? as i64),
        0xD0 => Value::Int(i64::from(be(data, pos, 1)? as u8 as i8)),
        0xD1 => Value::Int(i64::from(be(data, pos, 2)? as u16 as i16)),
        0xD2 => Value::Int(i64::from(be(data, pos, 4)? as u32 as i32)),
        0xD3 => Value::Int(be(data, pos, 8)? as i64),
        0xD9 => {
            let n = be(data, pos, 1)? as usize;
            str_of(data, pos, n)?
        }
        0xDA => {
            let n = be(data, pos, 2)? as usize;
            str_of(data, pos, n)?
        }
        0xDB => {
            let n = be(data, pos, 4)? as usize;
            str_of(data, pos, n)?
        }
        0xDC => {
            let n = be(data, pos, 2)? as usize;
            array_of(data, pos, n, depth)?
        }
        0xDD => {
            let n = be(data, pos, 4)? as usize;
            array_of(data, pos, n, depth)?
        }
        0xDE => {
            let n = be(data, pos, 2)? as usize;
            map_of(data, pos, n, depth)?
        }
        0xDF => {
            let n = be(data, pos, 4)? as usize;
            map_of(data, pos, n, depth)?
        }
        0xE0..=0xFF => Value::Int(i64::from(t as i8)),
        other => return Err(DecodeError::BadTag("msgpack", u64::from(other))),
    })
}

fn array_of(data: &[u8], pos: &mut usize, n: usize, depth: usize) -> Result<Value> {
    // Every element takes at least a byte.
    if n > MAX_LIST * 16 || n > data.len() - *pos {
        return Err(DecodeError::TooLong(n));
    }
    let mut a = Vec::with_capacity(n);
    for _ in 0..n {
        a.push(decode(data, pos, depth + 1)?);
    }
    Ok(Value::Array(a))
}

fn map_of(data: &[u8], pos: &mut usize, n: usize, depth: usize) -> Result<Value> {
    if n > MAX_LIST * 16 || n.saturating_mul(2) > data.len() - *pos {
        return Err(DecodeError::TooLong(n));
    }
    let mut m = Vec::with_capacity(n);
    for _ in 0..n {
        let k = decode(data, pos, depth + 1)?;
        let v = decode(data, pos, depth + 1)?;
        m.push((k, v));
    }
    Ok(Value::Map(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(v: Value) {
        let b = v.to_msgpack();
        assert_eq!(Value::from_msgpack(&b).unwrap(), v, "bytes {b:02x?}");
    }

    #[test]
    fn round_trips() {
        for i in [0i64, 1, 127, 128, 255, 256, 65535, 65536, u32::MAX as i64 + 1, -1, -32, -33, -128, -129, -32768, -32769, i64::MIN, i64::MAX] {
            rt(Value::Int(i));
        }
        rt(Value::Nil);
        rt(Value::Bool(true));
        rt(Value::Float(1.5));
        rt(Value::str("x".repeat(31)));
        rt(Value::str("y".repeat(32)));
        rt(Value::str("z".repeat(300)));
        rt(Value::str("w".repeat(70000)));
        rt(Value::Bin(vec![1, 2, 3]));
        rt(Value::Bin(vec![9; 300]));
        rt(Value::Array((0..20).map(Value::Int).collect()));
        rt(Value::Map(vec![(Value::str("a"), Value::Array(vec![Value::Nil, Value::Float(-2.25)])), (Value::Int(1), Value::Bool(false))]));
    }

    #[test]
    fn known_encodings() {
        // As any MessagePack implementation writes them.
        assert_eq!(Value::Int(1).to_msgpack(), [0x01]);
        assert_eq!(Value::Int(-1).to_msgpack(), [0xFF]);
        assert_eq!(Value::str("hi").to_msgpack(), [0xA2, b'h', b'i']);
        assert_eq!(Value::Array(vec![Value::Int(1), Value::Nil]).to_msgpack(), [0x92, 0x01, 0xC0]);
        assert_eq!(Value::from_msgpack(&[0xCA, 0x3F, 0xC0, 0, 0]).unwrap(), Value::Float(1.5));
    }

    #[test]
    fn hostile_input_is_refused() {
        // Deep nesting.
        let deep = vec![0x91; 100];
        assert!(Value::from_msgpack(&deep).is_err());
        // Huge declared lengths with no data.
        assert!(Value::from_msgpack(&[0xDD, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
        assert!(Value::from_msgpack(&[0xDB, 0x7F, 0xFF, 0xFF, 0xFF]).is_err());
        assert!(Value::from_msgpack(&[0xC1]).is_err());
        assert!(Value::from_msgpack(&[0x01, 0x02]).is_err());
    }
}
