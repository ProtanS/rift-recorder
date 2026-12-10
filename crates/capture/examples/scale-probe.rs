//! Desktop check of the scaler: `scale-probe SRC.bgra SRCW SRCH DSTW DSTH OUT.png [frames]`
//! SRC.bgra = one raw BGRA frame (e.g. `ffmpeg -ss 100 -i rec.mp4 -frames:v 1 -f rawvideo -pix_fmt bgra SRC.bgra`).
//! Scales it on the GPU, prints the GPU time per frame (D3D11 timestamp queries) and writes the result as a PNG.
#[cfg(windows)]
fn main() {
    use rift_capture::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (sw, sh, dw, dh): (u32, u32, u32, u32) = (a[1].parse().unwrap(), a[2].parse().unwrap(), a[3].parse().unwrap(), a[4].parse().unwrap());
    let frames: u32 = a.get(6).map_or(300, |s| s.parse().unwrap());
    let raw = std::fs::read(&a[0]).unwrap();
    assert_eq!(raw.len(), (sw * sh * 4) as usize, "raw frame size");
    let (mut dev, mut dctx) = (None, None);
    unsafe { D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut dctx)).unwrap() };
    let (dev, dctx) = (dev.unwrap(), dctx.unwrap());
    let desc = |w: u32, h: u32, usage: D3D11_USAGE, bind: u32, cpu: u32| D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, MiscFlags: 0 };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: raw.as_ptr() as *const _, SysMemPitch: sw * 4, SysMemSlicePitch: 0 };
    let mut src: Option<ID3D11Texture2D> = None;
    unsafe { dev.CreateTexture2D(&desc(sw, sh, D3D11_USAGE_DEFAULT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, 0), Some(&init), Some(&mut src)).unwrap() };
    let src = src.unwrap();
    let mut sc = Scaler::new(&dev, &dctx, sw, sh, dw, dh).unwrap();
    let ms = sc.bench(&src, frames).unwrap();
    println!("{sw}x{sh} -> {dw}x{dh}: {ms:.3} ms GPU per frame over {frames} frames (fit {:?})", sc.fit);
    let out = sc.scale(&src).unwrap().clone();
    let mut st: Option<ID3D11Texture2D> = None;
    unsafe { dev.CreateTexture2D(&desc(dw, dh, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32), None, Some(&mut st)).unwrap() };
    let st = st.unwrap();
    unsafe { dctx.CopyResource(&st, &out) };
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { dctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap() };
    let mut rgb = Vec::with_capacity((dw * dh * 3 + dh) as usize);
    for y in 0..dh {
        rgb.push(0); // PNG filter: none
        let row = unsafe { std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), (dw * 4) as usize) };
        for p in row.chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
    }
    unsafe { dctx.Unmap(&st, 0) };
    std::fs::write(&a[5], png(dw, dh, &rgb)).unwrap();
    println!("wrote {}", a[4 + 1]);
}

/// Minimal PNG writer (RGB8, stored deflate blocks).
#[cfg(windows)]
fn png(w: u32, h: u32, raw: &[u8]) -> Vec<u8> {
    fn crc(d: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in d {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, t: &[u8; 4], d: &[u8]) {
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        let mut td = t.to_vec();
        td.extend_from_slice(d);
        out.extend_from_slice(&td);
        out.extend_from_slice(&crc(&td).to_be_bytes());
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in raw {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    z.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(not(windows))]
fn main() {}
