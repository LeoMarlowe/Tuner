//! Pure-Rust COM implementation of `IAudioMediaType` for 32-bit IEEE Float uncompressed audio.
//! Eliminates any dependency on undocumented AudioEng.dll exports during APO format negotiation.

use windows::core::{implement, GUID, HRESULT};
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, E_POINTER, FALSE, S_FALSE, S_OK};
use windows::Win32::Media::Audio::Apo::{
    IAudioMediaType, IAudioMediaType_Impl, UNCOMPRESSEDAUDIOFORMAT,
};
use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0};

/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` = `{00000003-0000-0010-8000-00AA00389B71}`
pub const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

pub const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
pub const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;

const AUDIOMEDIATYPE_EQUAL_FORMAT_TYPES: u32 = 0x0000_0002;
const AUDIOMEDIATYPE_EQUAL_FORMAT_DATA: u32 = 0x0000_0004;
const AUDIOMEDIATYPE_EQUAL_FORMAT_USER_DATA: u32 = 0x0000_0008;

/// Standard speaker channel mask for 1..=8 channels.
pub fn default_channel_mask(channels: u32) -> u32 {
    match channels {
        1 => 0x0000_0004, // SPEAKER_FRONT_CENTER
        2 => 0x0000_0003, // FL | FR
        4 => 0x0000_0033, // Quad
        6 => 0x0000_003F, // 5.1 (FL|FR|FC|LFE|BL|BR)
        8 => 0x0000_063F, // 7.1 (FL|FR|FC|LFE|BL|BR|SL|SR)
        _ => 0,
    }
}

#[implement(IAudioMediaType)]
pub struct FloatAudioMediaType {
    wfx: WAVEFORMATEXTENSIBLE,
    uncompressed: UNCOMPRESSEDAUDIOFORMAT,
}

impl FloatAudioMediaType {
    pub fn create(channels: u32, sample_rate: f32, channel_mask: u32) -> IAudioMediaType {
        let ch = channels.clamp(1, 8) as u16;
        let sr = sample_rate.round().clamp(8000.0, 384000.0) as u32;
        let block_align = ch * 4;
        let avg_bytes = sr * block_align as u32;
        let mask = if channel_mask != 0 {
            channel_mask
        } else {
            default_channel_mask(ch as u32)
        };

        let wfx = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE_TAG,
                nChannels: ch,
                nSamplesPerSec: sr,
                nAvgBytesPerSec: avg_bytes,
                nBlockAlign: block_align,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: 32,
            },
            dwChannelMask: mask,
            SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        };

        let uncompressed = UNCOMPRESSEDAUDIOFORMAT {
            guidFormatType: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
            dwSamplesPerFrame: ch as u32,
            dwBytesPerSampleContainer: 4,
            dwValidBitsPerSample: 32,
            fFramesPerSecond: sr as f32,
            dwChannelMask: mask,
        };

        Self { wfx, uncompressed }.into()
    }
}

impl IAudioMediaType_Impl for FloatAudioMediaType_Impl {
    fn IsCompressedFormat(&self) -> windows::core::Result<BOOL> {
        Ok(FALSE)
    }

    fn IsEqual(&self, piaudiotype: Option<&IAudioMediaType>) -> windows::core::Result<u32> {
        let Some(other) = piaudiotype else {
            return Err(E_INVALIDARG.into());
        };
        let mut other_fmt = UNCOMPRESSEDAUDIOFORMAT::default();
        unsafe {
            other.GetUncompressedAudioFormat(&mut other_fmt)?;
        }
        let mut flags = 0u32;
        if other_fmt.guidFormatType == self.uncompressed.guidFormatType {
            flags |= AUDIOMEDIATYPE_EQUAL_FORMAT_TYPES;
            if other_fmt.dwSamplesPerFrame == self.uncompressed.dwSamplesPerFrame
                && other_fmt.dwBytesPerSampleContainer == self.uncompressed.dwBytesPerSampleContainer
                && other_fmt.dwValidBitsPerSample == self.uncompressed.dwValidBitsPerSample
                && (other_fmt.fFramesPerSecond - self.uncompressed.fFramesPerSecond).abs() < 0.5
                && (other_fmt.dwChannelMask == self.uncompressed.dwChannelMask
                    || other_fmt.dwChannelMask == 0
                    || self.uncompressed.dwChannelMask == 0)
            {
                flags |= AUDIOMEDIATYPE_EQUAL_FORMAT_DATA | AUDIOMEDIATYPE_EQUAL_FORMAT_USER_DATA;
            }
        }
        Ok(flags)
    }

    fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
        &self.wfx.Format as *const WAVEFORMATEX as *mut WAVEFORMATEX
    }

    fn GetUncompressedAudioFormat(
        &self,
        puncompressedaudioformat: *mut UNCOMPRESSEDAUDIOFORMAT,
    ) -> windows::core::Result<()> {
        if puncompressedaudioformat.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *puncompressedaudioformat = self.uncompressed;
        }
        Ok(())
    }
}

/// Check whether an `IAudioMediaType` is 32-bit IEEE float with 1..=8 channels and valid sample rate.
pub fn is_valid_float_format(fmt: &UNCOMPRESSEDAUDIOFORMAT) -> bool {
    fmt.guidFormatType == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        && fmt.dwBytesPerSampleContainer == 4
        && fmt.dwValidBitsPerSample == 32
        && (1..=8).contains(&fmt.dwSamplesPerFrame)
        && (8000.0..=384000.0).contains(&fmt.fFramesPerSecond)
}

/// Helper to read `UNCOMPRESSEDAUDIOFORMAT` safely from an `IAudioMediaType` pointer.
pub unsafe fn read_uncompressed_format(
    media_type: *mut core::ffi::c_void,
) -> Option<UNCOMPRESSEDAUDIOFORMAT> {
    if media_type.is_null() {
        return None;
    }
    let mt: &IAudioMediaType = &*(&media_type as *const *mut core::ffi::c_void as *const IAudioMediaType);
    let mut fmt = UNCOMPRESSEDAUDIOFORMAT::default();
    if mt.GetUncompressedAudioFormat(&mut fmt).is_ok() {
        return Some(fmt);
    }
    let wfx_ptr = mt.GetAudioFormat();
    if wfx_ptr.is_null() {
        return None;
    }
    let wfx = &*wfx_ptr;
    let guid = if wfx.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG {
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    } else if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG && wfx.cbSize >= 22 {
        let ext = &*(wfx_ptr as *const WAVEFORMATEXTENSIBLE);
        ext.SubFormat
    } else {
        GUID::zeroed()
    };
    let mask = if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG && wfx.cbSize >= 22 {
        (*(wfx_ptr as *const WAVEFORMATEXTENSIBLE)).dwChannelMask
    } else {
        default_channel_mask(wfx.nChannels as u32)
    };
    Some(UNCOMPRESSEDAUDIOFORMAT {
        guidFormatType: guid,
        dwSamplesPerFrame: wfx.nChannels as u32,
        dwBytesPerSampleContainer: (wfx.wBitsPerSample / 8) as u32,
        dwValidBitsPerSample: wfx.wBitsPerSample as u32,
        fFramesPerSecond: wfx.nSamplesPerSec as f32,
        dwChannelMask: mask,
    })
}

pub const HRESULT_S_OK: HRESULT = S_OK;
pub const HRESULT_S_FALSE: HRESULT = S_FALSE;
pub const APOERR_FORMAT_NOT_SUPPORTED: HRESULT = HRESULT(0x887D_0005u32 as i32);
pub const APOERR_ALREADY_INITIALIZED: HRESULT = HRESULT(0x887D_0001u32 as i32);
pub const APOERR_NOT_INITIALIZED: HRESULT = HRESULT(0x887D_0002u32 as i32);
pub const APOERR_ALREADY_LOCKED: HRESULT = HRESULT(0x887D_0003u32 as i32);
pub const APOERR_ALREADY_UNLOCKED: HRESULT = HRESULT(0x887D_0004u32 as i32);
pub const APOERR_INVALID_CONNECTION_FORMAT: HRESULT = HRESULT(0x887D_0006u32 as i32);
