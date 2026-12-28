use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

/// Fast native Windows Imaging Component (WIC) JPEG decoder for legacy v1 APKs.
/// Reuses a single RGBA buffer across frames with zero heap allocations in steady state.
pub struct WicJpegDecoder {
    factory: Option<IWICImagingFactory>,
    rgba: Vec<u8>,
}

impl WicJpegDecoder {
    pub fn new() -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let factory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            Self {
                factory,
                rgba: Vec::new(),
            }
        }
    }

    pub fn decode_rgba(&mut self, jpeg: &[u8]) -> Option<(&[u8], u32, u32)> {
        let factory = self.factory.as_ref()?;
        if jpeg.is_empty() {
            return None;
        }
        unsafe {
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(jpeg).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h).ok()?;
            if w < 2 || h < 2 {
                return None;
            }
            let needed = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
            if self.rgba.len() < needed {
                self.rgba.resize(needed, 0);
            }
            let conv = factory.CreateFormatConverter().ok()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
            conv.CopyPixels(std::ptr::null(), w * 4, &mut self.rgba[..needed])
                .ok()?;
            Some((&self.rgba[..needed], w, h))
        }
    }
}
