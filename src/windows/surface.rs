//! Surfaces shared by the ANGLE and WGL backends.

#[cfg(angle)]
use crate::angle::surface::{AngleBufferBinding, AngleWindowBinding};
#[cfg(wgl)]
use crate::wgl::surface::{WglBufferBinding, WglWindowBinding};
use crate::{BufferHandle, ContextID, Error, SurfaceID, SurfaceInfo, WindowingApiError};

use euclid::default::Size2D;
use std::fmt::{self, Debug, Formatter};
use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIResource;

/// An offscreen surface backed by a Direct3D 11 texture.
///
/// The texture can be opened by other Direct3D 11 devices through its DXGI share handle.
pub struct Direct3dSurface {
    pub(crate) size: Size2D<i32>,
    pub(crate) context_id: ContextID,
    pub(crate) share_handle: HANDLE,
    pub(crate) binding: Direct3dBinding,
}

/// The objects that bind a [`Direct3dSurface`] to the context of the backend that created it.
pub(crate) enum Direct3dBinding {
    #[cfg(angle)]
    Angle(AngleBufferBinding),
    #[cfg(wgl)]
    Wgl(WglBufferBinding),
}

/// A surface displayed in a Win32 window.
pub struct Win32Surface {
    pub(crate) size: Size2D<i32>,
    pub(crate) context_id: ContextID,
    pub(crate) window: HWND,
    pub(crate) binding: Win32Binding,
}

/// The objects that bind a [`Win32Surface`] to the context of the backend that created it.
pub(crate) enum Win32Binding {
    #[cfg(angle)]
    Angle(AngleWindowBinding),
    #[cfg(wgl)]
    Wgl(WglWindowBinding),
}

unsafe impl Send for Direct3dSurface {}
unsafe impl Send for Win32Surface {}

/// Returns the DXGI share handle of a shareable Direct3D 11 texture.
pub(crate) fn share_handle(texture: &ID3D11Texture2D) -> Result<HANDLE, Error> {
    let share_handle = texture
        .cast::<IDXGIResource>()
        .and_then(|dxgi_resource| unsafe { dxgi_resource.GetSharedHandle() })
        .map_err(|_| Error::SurfaceExportFailed(WindowingApiError::Failed))?;
    if share_handle.is_invalid() {
        return Err(Error::SurfaceExportFailed(WindowingApiError::Failed));
    }
    Ok(share_handle)
}

/// Opens the Direct3D 11 texture behind a DXGI share handle on `device`, and returns it with its
/// size.
pub(crate) fn open_shared_texture(
    device: &ID3D11Device,
    share_handle: HANDLE,
) -> Result<(ID3D11Texture2D, Size2D<i32>), Error> {
    let mut texture: Option<ID3D11Texture2D> = None;
    let result = unsafe { device.OpenSharedResource(share_handle, &mut texture) };
    let Some(texture) = result.ok().and(texture) else {
        return Err(Error::SurfaceImportFailed(WindowingApiError::Failed));
    };
    let mut description = Default::default();
    unsafe { texture.GetDesc(&mut description) };
    let size = Size2D::new(description.Width as i32, description.Height as i32);
    Ok((texture, size))
}

impl Direct3dSurface {
    /// Returns the size of the surface.
    #[inline]
    pub fn size(&self) -> Size2D<i32> {
        self.size
    }

    /// Returns the DXGI share handle of the Direct3D 11 texture.
    #[inline]
    pub fn share_handle(&self) -> HANDLE {
        self.share_handle
    }

    /// Returns the Direct3D 11 texture the surface renders into, until it is destroyed.
    fn d3d11_texture(&self) -> Option<&ID3D11Texture2D> {
        match self.binding {
            #[cfg(angle)]
            Direct3dBinding::Angle(ref binding) => binding.texture.as_ref(),
            #[cfg(wgl)]
            Direct3dBinding::Wgl(ref binding) => Some(&binding.d3d11_texture),
        }
    }

    pub(crate) fn buffer_handle(&self) -> Result<BufferHandle, Error> {
        let texture = self.d3d11_texture().ok_or(Error::IncompatibleSurface)?;
        Ok(BufferHandle::D3DTexture(texture.clone()))
    }

    pub(crate) fn id(&self) -> SurfaceID {
        match self.binding {
            #[cfg(angle)]
            Direct3dBinding::Angle(ref binding) => SurfaceID(binding.egl_surface as usize),
            #[cfg(wgl)]
            Direct3dBinding::Wgl(ref binding) => SurfaceID(binding.d3d11_texture.as_raw() as usize),
        }
    }

    pub(crate) fn info(&self) -> SurfaceInfo {
        SurfaceInfo {
            size: self.size,
            id: self.id(),
            context_id: self.context_id,
            framebuffer_object: match self.binding {
                #[cfg(angle)]
                Direct3dBinding::Angle(_) => None,
                #[cfg(wgl)]
                Direct3dBinding::Wgl(ref binding) => binding.gl_framebuffer,
            },
        }
    }
}

impl Win32Surface {
    /// Returns the size of the surface.
    #[inline]
    pub fn size(&self) -> Size2D<i32> {
        self.size
    }

    /// Returns the window this surface is displayed in.
    #[inline]
    pub fn window(&self) -> HWND {
        self.window
    }

    pub(crate) fn resize(&mut self, size: Size2D<i32>) {
        self.size = size;
    }

    pub(crate) fn id(&self) -> SurfaceID {
        match self.binding {
            #[cfg(angle)]
            Win32Binding::Angle(ref binding) => SurfaceID(binding.egl_surface as usize),
            #[cfg(wgl)]
            Win32Binding::Wgl(_) => SurfaceID(self.window.0 as usize),
        }
    }

    pub(crate) fn info(&self) -> SurfaceInfo {
        SurfaceInfo {
            size: self.size,
            id: self.id(),
            context_id: self.context_id,
            framebuffer_object: None,
        }
    }
}

impl Debug for Direct3dSurface {
    fn fmt(&self, formatter: &mut Formatter) -> Result<(), fmt::Error> {
        write!(formatter, "Direct3dSurface({:x})", self.id().0)
    }
}

impl Debug for Win32Surface {
    fn fmt(&self, formatter: &mut Formatter) -> Result<(), fmt::Error> {
        write!(formatter, "Win32Surface({:x})", self.id().0)
    }
}
