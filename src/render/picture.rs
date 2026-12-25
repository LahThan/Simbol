//! Picture files as they are meant to be seen: phone photos turned the
//! right way up.

use std::path::Path;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng, GUID_ContainerFormatTiff,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA, WICBitmapEncoderNoCache, IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory, WICBitmapCacheOnLoad,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeMedianCut, WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
    WICBitmapTransformOptions, WICBitmapTransformRotate0, WICBitmapTransformRotate90, WICBitmapTransformRotate180, WICBitmapTransformRotate270,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, PROPBAG2, PROPVARIANT, PropVariantToUInt16};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, HSTRING, Interface, PWSTR, Result, w};

/// Endings of files Windows can decode itself (some with an extension from
/// the Store).
pub const ENDINGS: [&str; 14] = ["png", "jpg", "jpeg", "jfif", "bmp", "gif", "ico", "tif", "tiff", "webp", "heic", "heif", "avif", "jxr"];

pub fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// How to turn a photo whose camera noted `orientation` (EXIF, 1 to 8).
fn turn(orientation: u16) -> WICBitmapTransformOptions {
    let both = |a: WICBitmapTransformOptions, b: WICBitmapTransformOptions| WICBitmapTransformOptions(a.0 | b.0);
    match orientation {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        5 => both(WICBitmapTransformRotate270, WICBitmapTransformFlipHorizontal),
        6 => WICBitmapTransformRotate90,
        7 => both(WICBitmapTransformRotate90, WICBitmapTransformFlipHorizontal),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    }
}

fn orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    let read = || -> Result<u16> {
        unsafe {
            let meta = frame.GetMetadataQueryReader()?;
            let mut v = PROPVARIANT::default();
            meta.GetMetadataByName(w!("System.Photo.Orientation"), &mut v)?;
            PropVariantToUInt16(&v)
        }
    };
    // Most pictures say nothing about it: they are upright.
    read().unwrap_or(1)
}

pub fn size(p: &IWICBitmapSource) -> Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    unsafe { p.GetSize(&mut w, &mut h)? };
    Ok((w, h))
}

/// The (first) picture in a file, upright.
pub fn open(wic: &IWICImagingFactory, file: &Path) -> Result<IWICBitmapSource> {
    unsafe {
        let decoder = wic.CreateDecoderFromFilename(&HSTRING::from(file), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let turn = turn(orientation(&frame));
        if turn == WICBitmapTransformRotate0 {
            return frame.cast();
        }
        // Turning reads the picture sideways: decode it once, not per row.
        let all = wic.CreateBitmapFromSource(&frame, WICBitmapCacheOnLoad)?;
        let turned = wic.CreateBitmapFlipRotator()?;
        turned.Initialize(&all, turn)?;
        turned.cast()
    }
}

/// `p` as premultiplied BGRA, no side longer than `most`: (width, height,
/// pixels).
pub fn pixels(wic: &IWICImagingFactory, p: &IWICBitmapSource, most: u32) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let (w, h) = size(p)?;
        let scale = (most as f32 / w.max(h).max(1) as f32).min(1.0);
        let (tw, th) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(p, tw, th, WICBitmapInterpolationModeFant)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)?;
        let mut px = vec![0u8; tw as usize * th as usize * 4];
        conv.CopyPixels(std::ptr::null(), tw * 4, &mut px)?;
        Ok((tw, th, px))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Png,
    Jpeg,
    Bmp,
    Tiff,
}

impl Format {
    fn container(self) -> GUID {
        match self {
            Format::Png => GUID_ContainerFormatPng,
            Format::Jpeg => GUID_ContainerFormatJpeg,
            Format::Bmp => GUID_ContainerFormatBmp,
            Format::Tiff => GUID_ContainerFormatTiff,
        }
    }

    /// Whether see-through parts can be kept.
    fn see_through(self) -> bool {
        matches!(self, Format::Png | Format::Tiff)
    }
}

const JPEG_QUALITY: f32 = 0.92;

/// Premultiplied BGRA on white paper, as BGR.
fn on_white(px: &[u8]) -> Vec<u8> {
    px.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|i| p[i].saturating_add(255 - p[3]))).collect()
}

/// A picture file's bytes from premultiplied BGRA pixels.
pub fn encode(wic: &IWICImagingFactory, w: u32, h: u32, px: &[u8], to: Format) -> Result<Vec<u8>> {
    unsafe {
        let solid = !to.see_through() || px.chunks_exact(4).all(|p| p[3] == 0xFF);
        let source: IWICBitmapSource = if solid {
            wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat24bppBGR, w * 3, &on_white(px))?.cast()?
        } else {
            let all = wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, w * 4, px)?;
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&all, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)?;
            conv.cast()?
        };
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let encoder = wic.CreateEncoder(&to.container(), std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut page, mut options) = (None, None);
        encoder.CreateNewFrame(&mut page, &mut options)?;
        let page = page.ok_or_else(windows::core::Error::empty)?;
        if let (Format::Jpeg, Some(o)) = (to, &options) {
            let mut name: Vec<u16> = w!("ImageQuality").as_wide().iter().copied().chain([0]).collect();
            let quality = PROPBAG2 { pstrName: PWSTR(name.as_mut_ptr()), ..Default::default() };
            o.Write(1, &quality, &VARIANT::from(JPEG_QUALITY))?;
        }
        page.Initialize(options.as_ref())?;
        page.SetSize(w, h)?;
        page.WriteSource(&source, std::ptr::null())?;
        page.Commit()?;
        encoder.Commit()?;
        read_all(&stream)
    }
}

unsafe fn read_all(stream: &IStream) -> Result<Vec<u8>> {
    unsafe {
        let mut about = STATSTG::default();
        stream.Stat(&mut about, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut out = vec![0u8; about.cbSize as usize];
        let mut got = 0;
        stream.Read(out.as_mut_ptr().cast(), out.len() as u32, Some(&mut got)).ok()?;
        out.truncate(got as usize);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_can_be_read_back_at_its_size() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let wic = factory().unwrap();
        // Half see-through red (premultiplied), beside solid blue.
        let px = [0, 0, 128, 128, 255, 0, 0, 255];
        for f in [Format::Png, Format::Jpeg, Format::Bmp, Format::Tiff] {
            let bytes = encode(&wic, 2, 1, &px, f).unwrap();
            let (w, h, back) = crate::render::image::decode_pixels(&bytes, 100).unwrap();
            assert_eq!((w, h), (2, 1), "{f:?}");
            assert_eq!(back[3] < 0xFF, f.see_through(), "{f:?}");
        }
    }

    #[test]
    fn see_through_parts_turn_white_on_paper() {
        assert_eq!(on_white(&[0, 0, 0, 0, 10, 20, 30, 255]), [255, 255, 255, 10, 20, 30]);
        assert_eq!(on_white(&[0, 0, 128, 128]), [127, 127, 255]);
    }

    #[test]
    fn phone_photos_are_turned_upright() {
        assert_eq!(turn(1), WICBitmapTransformRotate0);
        assert_eq!(turn(6), WICBitmapTransformRotate90);
        assert_eq!(turn(8), WICBitmapTransformRotate270);
        assert_eq!(turn(3), WICBitmapTransformRotate180);
        assert_eq!(turn(99), WICBitmapTransformRotate0);
    }
}
