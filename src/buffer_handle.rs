//! Native handles to the memory of buffer surfaces, for sharing it with other devices, graphics
//! APIs and processes.

#[cfg(any(android_platform, ohos_platform))]
pub use crate::hardware_buffer::surface::NativeHardwareBuffer;
#[cfg(macos_platform)]
use objc2_core_foundation::CFRetained;
#[cfg(macos_platform)]
use objc2_io_surface::IOSurfaceRef;
#[cfg(windows_platform)]
use winapi::um::d3d11::ID3D11Texture2D;
#[cfg(windows_platform)]
use wio::com::ComPtr;

/// A native handle to the memory of a buffer surface.
///
/// A handle comes from [`crate::OffscreenSurface::buffer_handle`] and can be imported into another
/// device with [`crate::Device::import_buffer_handle`], or into another graphics API that
/// understands the native handle. The handle refers to the same memory as the surface: whatever is
/// rendered to one is visible through the other, so access from different devices or APIs must be
/// ordered by the caller.
#[derive(Debug)]
pub enum BufferHandle {
    /// An `IOSurface`, on macOS.
    #[cfg(macos_platform)]
    IoSurface(CFRetained<IOSurfaceRef>),
    /// A Direct3D 11 texture, which other Direct3D 11 devices open through its DXGI share handle
    /// (`IDXGIResource::GetSharedHandle`). Holding it keeps the texture alive.
    #[cfg(windows_platform)]
    D3DTexture(ComPtr<ID3D11Texture2D>),
    /// An Android `AHardwareBuffer` or an OpenHarmony `OH_NativeBuffer`.
    #[cfg(any(android_platform, ohos_platform))]
    HardwareBuffer(NativeHardwareBuffer),
}

// Direct3D 11 textures and `IOSurface`s can be used, and released, from any thread.
unsafe impl Send for BufferHandle {}
