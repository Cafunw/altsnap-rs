//! Step and mute state of the default audio endpoint (Core Audio COM with
//! hand-written vtables: windows-sys has no COM interfaces). Everything,
//! COM itself included, is set up per call and released before returning,
//! so nothing stays allocated between wheel notches. Worker thread only:
//! CoCreateInstance can wait on the audio service.
#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::core::{BOOL, GUID, HRESULT};
use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows_sys::Win32::Media::Audio::{eMultimedia, eRender, MMDeviceEnumerator};
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

type Raw = *mut c_void;
const IID_IMMDEVICEENUMERATOR: GUID = GUID::from_u128(0xA95664D2_9614_4F35_A746_DE8DB63617E6);
const IID_IAUDIOENDPOINTVOLUME: GUID = GUID::from_u128(0x5CDF2C82_841E_4546_9722_0CF74078229A);

#[repr(C)]
struct Unknown {
    _query: usize,
    _add_ref: usize,
    release: unsafe extern "system" fn(Raw) -> u32,
}
/// IMMDeviceEnumerator: 3 EnumAudioEndpoints, 4 GetDefaultAudioEndpoint.
#[repr(C)]
struct EnumeratorVtbl {
    base: Unknown,
    _enum_endpoints: usize,
    default_endpoint: unsafe extern "system" fn(Raw, i32, i32, *mut Raw) -> HRESULT,
}
/// IMMDevice: 3 Activate.
#[repr(C)]
struct DeviceVtbl {
    base: Unknown,
    activate: unsafe extern "system" fn(Raw, *const GUID, u32, *const c_void, *mut Raw) -> HRESULT,
}
/// IAudioEndpointVolume: 3..=14 RegisterControlChangeNotify .. SetMute, 15 GetMute, 16 GetVolumeStepInfo.
#[repr(C)]
struct VolumeVtbl {
    base: Unknown,
    _notify_to_set_mute: [usize; 12],
    get_mute: unsafe extern "system" fn(Raw, *mut BOOL) -> HRESULT,
    get_step: unsafe extern "system" fn(Raw, *mut u32, *mut u32) -> HRESULT,
}

/// One owned reference to a COM object, released on drop.
struct Com(Raw);

impl Com {
    /// Takes the out-pointer of a creating call; a failed call gives None.
    /// Lazy `then`: a `Com(null)` must never exist, its drop would call through a null vtable.
    fn take(hr: HRESULT, p: Raw) -> Option<Com> {
        (hr >= 0 && !p.is_null()).then(|| Com(p))
    }
    /// # Safety
    /// The object implements an interface whose vtable starts with `T`'s layout.
    unsafe fn vt<T>(&self) -> &T {
        // SAFETY: a live COM object starts with a pointer to its vtable; the caller vouches for T.
        unsafe { &**(self.0 as *const *const T) }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: self.0 is live and we own one reference; every interface starts with IUnknown.
        unsafe { (self.vt::<Unknown>().release)(self.0) };
    }
}

/// (current volume step, muted) of the default render endpoint; None when
/// COM or the endpoint is unavailable (no audio device).
pub fn volume_state() -> Option<(u32, bool)> {
    // SAFETY: no pointers; balanced by CoUninitialize below when it succeeded.
    let hr = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return None;
    }
    let state = query(); // every interface is released inside
    if hr >= 0 {
        // SAFETY: matches the successful CoInitializeEx above on this thread.
        unsafe { CoUninitialize() };
    }
    state
}

fn query() -> Option<(u32, bool)> {
    let mut p: Raw = null_mut();
    // SAFETY: CLSID, IID and the out pointer are valid for the call.
    let hr = unsafe { CoCreateInstance(&MMDeviceEnumerator, null_mut(), CLSCTX_ALL, &IID_IMMDEVICEENUMERATOR, &mut p) };
    let en = Com::take(hr, p)?;
    let mut p: Raw = null_mut();
    // SAFETY: `en` is an IMMDeviceEnumerator; the out pointer is valid.
    let hr = unsafe { (en.vt::<EnumeratorVtbl>().default_endpoint)(en.0, eRender, eMultimedia, &mut p) };
    let dev = Com::take(hr, p)?;
    let mut p: Raw = null_mut();
    // SAFETY: `dev` is an IMMDevice; IID and out pointer valid, no activation parameters.
    let hr = unsafe { (dev.vt::<DeviceVtbl>().activate)(dev.0, &IID_IAUDIOENDPOINTVOLUME, CLSCTX_ALL, null(), &mut p) };
    let vol = Com::take(hr, p)?;
    let (mut step, mut count, mut muted): (u32, u32, BOOL) = (0, 0, 0);
    // SAFETY: `vol` is an IAudioEndpointVolume; the out pointers are valid locals.
    let ok = unsafe {
        let vt = vol.vt::<VolumeVtbl>();
        (vt.get_step)(vol.0, &mut step, &mut count) >= 0 && (vt.get_mute)(vol.0, &mut muted) >= 0
    };
    ok.then_some((step, muted != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_calls_own_nothing() {
        // A null or failed out-pointer must not become a Com (its drop would crash).
        assert!(Com::take(0, null_mut()).is_none());
        assert!(Com::take(-1, null_mut()).is_none());
    }
}
