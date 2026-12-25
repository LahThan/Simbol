//! Clipboard pictures: any decodable image to PNG for storage, and PNG back
//! to a DIB for apps that only paste bitmaps.

use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameDecode,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::core::Result;

use crate::clipboard::watch::dib_from_bgra;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

pub fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(&PNG_SIGNATURE)
}

/// PNG bytes for an encoded image (returned as-is when already PNG).
pub fn to_png(bytes: &[u8]) -> Result<Vec<u8>> {
    if is_png(bytes) {
        return Ok(bytes.to_vec());
    }
    unsafe {
        let (wic, frame) = decode(bytes)?;
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut out_frame = None;
        encoder.CreateNewFrame(&mut out_frame, std::ptr::null_mut())?;
        let out_frame = out_frame.ok_or_else(windows::core::Error::empty)?;
        out_frame.Initialize(None)?;
        out_frame.WriteSource(&frame, std::ptr::null())?;
        out_frame.Commit()?;
        encoder.Commit()?;
        let g = GetHGlobalFromStream(&stream)?;
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let out = std::slice::from_raw_parts(p, GlobalSize(g)).to_vec();
        let _ = GlobalUnlock(g);
        // The HGLOBAL can be larger than what was written; PNG ends at IEND.
        Ok(trim_png(out))
    }
}

/// Cuts anything after the PNG's IEND chunk (stream memory is rounded up).
fn trim_png(mut b: Vec<u8>) -> Vec<u8> {
    const IEND: &[u8] = b"IEND";
    if let Some(at) = b.windows(4).rposition(|w| w == IEND) {
        b.truncate(at + 4 + 4); // chunk type + CRC
    }
    b
}

unsafe fn decode(bytes: &[u8]) -> Result<(IWICImagingFactory, IWICBitmapFrameDecode)> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        Ok((wic, frame))
    }
}

/// A 32-bit `CF_DIB` of a PNG.
pub fn png_to_dib(png: &[u8]) -> Result<Vec<u8>> {
    unsafe {
        let (wic, frame) = decode(png)?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Ok(dib_from_bgra(w, h, &px))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::watch::{bmp_from_dib, dib_from_bgra};

    fn com() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
    }

    #[test]
    fn bmp_round_trips_through_png() {
        com();
        // 2x1: red then green, opaque (BGRA).
        let px = [0, 0, 255, 255, 0, 255, 0, 255];
        let bmp = bmp_from_dib(&dib_from_bgra(2, 1, &px)).unwrap();
        let png = to_png(&bmp).unwrap();
        assert!(is_png(&png));
        let dib = png_to_dib(&png).unwrap();
        assert_eq!(dib, dib_from_bgra(2, 1, &px));
    }

    #[test]
    fn png_input_is_kept_as_is() {
        com();
        let png = to_png(&bmp_from_dib(&dib_from_bgra(1, 1, &[9, 8, 7, 255])).unwrap()).unwrap();
        assert_eq!(to_png(&png).unwrap(), png);
    }

    #[test]
    fn garbage_is_an_error() {
        com();
        assert!(to_png(b"not an image").is_err());
    }
}
