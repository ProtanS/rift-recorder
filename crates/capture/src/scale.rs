//! GPU downscaler for dynamic quality: BGRA texture of the capture size -> BGRA texture of a smaller size, aspect kept,
//! on the GPU only (no readback). Uses the D3D11 video processor (`VideoProcessorBlt`), the fixed-function scaler of the
//! GPU's video engine: it runs beside the 3D engine the game uses and costs no shader code. Not yet run on a GPU when
//! this was written (the machine was in use); see the 'NEEDS THE DESKTOP' list in the hand-off.
//!
//! The output texture is created once in `new` and reused by every `scale` call (the returned reference is valid until
//! the next call): the encoder registers/copies it like a normal capture texture (same format and bind flags as
//! `create_bgra_texture`). Both sides are treated as full-range RGB, so no colour or range conversion happens.
use crate::{ctx, Res};
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_RATIONAL};

pub struct Scaler {
    dctx: ID3D11DeviceContext,
    dev: ID3D11Device,
    vctx: ID3D11VideoContext,
    vdev: ID3D11VideoDevice,
    venum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    out: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    /// Input view of the last source texture (the capture's `latest` texture is one object for the whole recording).
    in_view: Option<(usize, ID3D11VideoProcessorInputView)>,
    pub src: (u32, u32),
    pub dst: (u32, u32),
    /// Where the picture sits inside the output (the rest is black): the whole output unless the aspect ratios differ.
    pub fit: (u32, u32, u32, u32),
}

fn rect(l: u32, t: u32, r: u32, b: u32) -> RECT {
    RECT { left: l as i32, top: t as i32, right: r as i32, bottom: b as i32 }
}

impl Scaler {
    /// `device`/`ctx` are the capture's D3D11 device and immediate context (the textures must belong to that device).
    pub fn new(device: &ID3D11Device, ctx_: &ID3D11DeviceContext, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Result<Scaler, String> {
        if src_w < 2 || src_h < 2 || dst_w < 2 || dst_h < 2 || dst_w & 1 != 0 || dst_h & 1 != 0 {
            return Err(format!("scaler: bad sizes {src_w}x{src_h} -> {dst_w}x{dst_h} (the output must be even)"));
        }
        let vdev: ID3D11VideoDevice = ctx("cast ID3D11VideoDevice", device.cast())?;
        let vctx: ID3D11VideoContext = ctx("cast ID3D11VideoContext", ctx_.cast())?;
        let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            InputWidth: src_w,
            InputHeight: src_h,
            OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            OutputWidth: dst_w,
            OutputHeight: dst_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let venum = ctx("CreateVideoProcessorEnumerator", unsafe { vdev.CreateVideoProcessorEnumerator(&cd) })?;
        let sup = ctx("CheckVideoProcessorFormat", unsafe { venum.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM) })?;
        if sup & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0 || sup & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0 {
            return Err(format!("scaler: this GPU's video processor cannot take/give BGRA (support flags {sup:#x}); a pixel-shader scaler is needed"));
        }
        let vp = ctx("CreateVideoProcessor", unsafe { vdev.CreateVideoProcessor(&venum, 0) })?;

        // aspect kept: fit the source inside the output, even sizes, centred
        let (fw, fh) = if (src_w as u64) * (dst_h as u64) >= (dst_w as u64) * (src_h as u64) {
            (dst_w, (((dst_w as u64 * src_h as u64 / src_w as u64) as u32) & !1).max(2))
        } else {
            ((((dst_h as u64 * src_w as u64 / src_h as u64) as u32) & !1).max(2), dst_h)
        };
        let (fx, fy) = (((dst_w - fw) / 2) & !1, ((dst_h - fh) / 2) & !1);

        let out = crate::create_bgra_texture(device, dst_w, dst_h)?;
        let mut ov: Option<ID3D11VideoProcessorOutputView> = None;
        let od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        ctx("CreateVideoProcessorOutputView", unsafe { vdev.CreateVideoProcessorOutputView(&out, &venum, &od, Some(&mut ov)) })?;
        let out_view = ov.ok_or("CreateVideoProcessorOutputView: no view")?;

        unsafe {
            // full-range RGB in and out (all bits 0): no range/matrix conversion; no automatic denoise/sharpen filters
            let cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &cs);
            vctx.VideoProcessorSetOutputColorSpace(&vp, &cs);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&rect(0, 0, src_w, src_h)));
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&rect(fx, fy, fx + fw, fy + fh)));
            vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&rect(0, 0, dst_w, dst_h)));
            let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
        }
        Ok(Scaler { dctx: ctx_.clone(), dev: device.clone(), vctx, vdev, venum, vp, out, out_view, in_view: None, src: (src_w, src_h), dst: (dst_w, dst_h), fit: (fx, fy, fw, fh) })
    }

    /// Scale `src` (the size given to `new`) into the output texture and return it. Valid until the next call.
    pub fn scale(&mut self, src: &ID3D11Texture2D) -> Result<&ID3D11Texture2D, String> {
        let key = src.as_raw() as usize;
        if self.in_view.as_ref().map_or(true, |(k, _)| *k != key) {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { src.GetDesc(&mut d) };
            if (d.Width, d.Height) != self.src {
                return Err(format!("scaler: source is {}x{}, expected {}x{}", d.Width, d.Height, self.src.0, self.src.1));
            }
            let id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
            };
            let mut v: Option<ID3D11VideoProcessorInputView> = None;
            ctx("CreateVideoProcessorInputView", unsafe { self.vdev.CreateVideoProcessorInputView(src, &self.venum, &id, Some(&mut v)) })?;
            self.in_view = Some((key, v.ok_or("CreateVideoProcessorInputView: no view")?));
        }
        let view = self.in_view.as_ref().map(|(_, v)| v.clone()).unwrap();
        let mut st = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), ..Default::default() };
        st.pInputSurface = ManuallyDrop::new(Some(view));
        let r = unsafe { self.vctx.VideoProcessorBlt(&self.vp, &self.out_view, 0, std::slice::from_ref(&st)) };
        unsafe { ManuallyDrop::drop(&mut st.pInputSurface) };
        ctx("VideoProcessorBlt", r)?;
        Ok(&self.out)
    }

    /// The output texture the last `scale` call wrote (one object for the scaler's whole life): what the encoder is given
    /// while it runs at `dst`.
    pub fn output(&self) -> &ID3D11Texture2D {
        &self.out
    }

    /// Time of `n` scale calls on `src`, in milliseconds per frame (wall clock until an event query says they finished;
    /// waits for the GPU, so it is for measuring, not for the recording path).
    pub fn bench(&mut self, src: &ID3D11Texture2D, n: u32) -> Result<f64, String> {
        // Wall clock over n blits ended by an EVENT query (done = every command before it finished, on every engine).
        // Timestamp queries measured 0.000 ms on the 3060: VideoProcessorBlt runs on the video engine, which the 3D queue's
        // timestamps do not cover. Wall time per frame is an upper bound on the GPU cost (it includes submission).
        let mut o: Option<ID3D11Query> = None;
        ctx("CreateQuery", unsafe { self.dev.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut o)) })?;
        let ev = o.ok_or_else(|| "CreateQuery: none".to_string())?;
        let dctx = self.dctx.clone(); // own handle: the closure must not borrow self while scale() borrows it mutably
        let wait = |q: &ID3D11Query| -> Res<()> {
            let t = std::time::Instant::now();
            loop {
                let mut done = 0i32;
                ctx("GetData", unsafe { dctx.GetData(q, Some(&mut done as *mut i32 as *mut _), 4, 0) })?;
                if done != 0 {
                    return Ok(());
                }
                if t.elapsed().as_secs() > 10 {
                    return Err("event query timed out".into());
                }
                std::hint::spin_loop();
            }
        };
        self.scale(src)?; // warm-up (view creation, first-use driver work)
        unsafe { self.dctx.End(&ev) };
        wait(&ev)?;
        let t = std::time::Instant::now();
        for _ in 0..n {
            self.scale(src)?;
        }
        unsafe { self.dctx.End(&ev) };
        wait(&ev)?;
        Ok(t.elapsed().as_secs_f64() * 1000.0 / n as f64)
    }
}
