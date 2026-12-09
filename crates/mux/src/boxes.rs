//! Minimal ISO-BMFF box helpers (writer + a bounds-checked reader).
use std::io;

pub fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Plain box: size + type + concatenated parts.
pub fn bx(t: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut v = Vec::with_capacity(len + 8);
    v.extend_from_slice(&((len + 8) as u32).to_be_bytes());
    v.extend_from_slice(t);
    for p in parts {
        v.extend_from_slice(p);
    }
    v
}

/// Full box: version + 24-bit flags before the payload.
pub fn fbx(t: &[u8; 4], version: u8, flags: u32, parts: &[&[u8]]) -> Vec<u8> {
    let vf = ((version as u32) << 24 | (flags & 0xFF_FFFF)).to_be_bytes();
    let mut all: Vec<&[u8]> = vec![&vf];
    all.extend_from_slice(parts);
    bx(t, &all)
}

#[derive(Default)]
pub struct W(pub Vec<u8>);
impl W {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
    pub fn zeros(&mut self, n: usize) -> &mut Self {
        self.0.resize(self.0.len() + n, 0);
        self
    }
}

/// Sequential big-endian reader over a slice; every read is bounds-checked.
pub struct Rd<'a> {
    pub b: &'a [u8],
    pub p: usize,
}
#[allow(dead_code)]
impl<'a> Rd<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Rd { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.p + n > self.b.len() {
            return Err(err("short read"));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    pub fn skip(&mut self, n: usize) -> io::Result<()> {
        self.take(n).map(|_| ())
    }
    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn i32(&mut self) -> io::Result<i32> {
        Ok(self.u32()? as i32)
    }
    pub fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn rest(&self) -> &'a [u8] {
        &self.b[self.p..]
    }
}

pub struct BoxRef<'a> {
    pub typ: [u8; 4],
    pub payload: &'a [u8],
}

/// Parse a buffer that holds a sequence of complete boxes.
pub fn children(b: &[u8]) -> io::Result<Vec<BoxRef<'_>>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p < b.len() {
        if p + 8 > b.len() {
            return Err(err("truncated box header"));
        }
        let mut size = u32::from_be_bytes(b[p..p + 4].try_into().unwrap()) as u64;
        let typ: [u8; 4] = b[p + 4..p + 8].try_into().unwrap();
        let mut hdr = 8usize;
        if size == 1 {
            if p + 16 > b.len() {
                return Err(err("truncated large box header"));
            }
            size = u64::from_be_bytes(b[p + 8..p + 16].try_into().unwrap());
            hdr = 16;
        } else if size == 0 {
            size = (b.len() - p) as u64;
        }
        if size < hdr as u64 || p as u64 + size > b.len() as u64 {
            return Err(err(format!("bad box size for {}", String::from_utf8_lossy(&typ))));
        }
        out.push(BoxRef { typ, payload: &b[p + hdr..p + size as usize] });
        p += size as usize;
    }
    Ok(out)
}

pub fn find<'a, 'b>(list: &'b [BoxRef<'a>], t: &[u8; 4]) -> Option<&'b BoxRef<'a>> {
    list.iter().find(|b| &b.typ == t)
}
