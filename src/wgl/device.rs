// surfman/src/platform/windows/wgl/device.rs
//
//! An implementation of the GPU device for Windows using the WGL API.

use crate::context::{current_context_uses_compatibility_profile, ContextID, CREATE_CONTEXT_MUTEX};
use crate::error::WindowingApiError;
use crate::renderbuffers::Renderbuffers;
use crate::surface::Framebuffer;
use crate::wgl::adapter::WglAdapter;
use crate::wgl::context::{
    ContextStatus, CurrentContextGuard, FramebufferGuard, NativeContext, WglContext,
    WglContextDescriptor, OPENGL_LIBRARY, WGL_EXTENSION_FUNCTIONS,
};
use crate::wgl::surface::{
    SurfaceDataGuard, WglBufferBinding, WglSurface, WglSurfaceTexture, WglWindowBinding,
};
use crate::windows::surface::{
    open_shared_texture, share_handle, Direct3dBinding, Direct3dSurface, Win32Binding, Win32Surface,
};
use crate::{
    gl, gl_utils, Adapter, AdapterPreferences, BufferHandle, Context, ContextAttributeFlags,
    ContextAttributes, ContextDescriptor, Error, GLApi, GLVersion, Gl, OffscreenSurface,
    PowerPreference, Surface, SurfaceAccess, SurfaceInfo, SurfaceTexture, WindowSurface,
};
use euclid::default::Size2D;
use glow::HasContext;
use libc::c_uint;
use raw_window_handle::{RawWindowHandle, WindowHandle};
use std::ffi::CString;
use std::marker::PhantomData;
use std::mem;
use std::os::raw::{c_int, c_void};
use std::ptr;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::{
    HANDLE, HMODULE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_FLAG,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC, COLOR_BACKGROUND, HBRUSH, HDC};
use windows::Win32::Graphics::OpenGL::{
    wglDeleteContext, wglGetCurrentContext, wglGetCurrentDC, wglGetProcAddress, wglMakeCurrent,
    DescribePixelFormat, GetPixelFormat, SetPixelFormat, HGLRC, PIXELFORMATDESCRIPTOR,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExA, DefWindowProcA, DispatchMessageA, GetClassInfoA, GetMessageA, GetWindowRect,
    PostMessageA, RegisterClassA, TranslateMessage, CS_OWNDC, MSG, WINDOW_EX_STYLE, WM_CLOSE,
    WNDCLASSA, WS_OVERLAPPEDWINDOW,
};

type GLenum = c_uint;
type GLint = c_int;

const SURFACE_GL_TEXTURE_TARGET: GLenum = gl::TEXTURE_2D;

const WGL_ACCESS_READ_ONLY_NV: GLenum = 0x0000;
const WGL_ACCESS_READ_WRITE_NV: GLenum = 0x0001;
const WGL_DRAW_TO_WINDOW_ARB: GLenum = 0x2001;
const WGL_ACCELERATION_ARB: GLenum = 0x2003;
const WGL_SUPPORT_OPENGL_ARB: GLenum = 0x2010;
const WGL_DOUBLE_BUFFER_ARB: GLenum = 0x2011;
const WGL_PIXEL_TYPE_ARB: GLenum = 0x2013;
const WGL_COLOR_BITS_ARB: GLenum = 0x2014;
const WGL_ALPHA_BITS_ARB: GLenum = 0x201b;
const WGL_DEPTH_BITS_ARB: GLenum = 0x2022;
const WGL_STENCIL_BITS_ARB: GLenum = 0x2023;
const WGL_FULL_ACCELERATION_ARB: GLenum = 0x2027;
const WGL_TYPE_RGBA_ARB: GLenum = 0x202b;
const WGL_CONTEXT_MAJOR_VERSION_ARB: GLenum = 0x2091;
const WGL_CONTEXT_MINOR_VERSION_ARB: GLenum = 0x2092;
const WGL_CONTEXT_PROFILE_MASK_ARB: GLenum = 0x9126;
const WGL_CONTEXT_CORE_PROFILE_BIT_ARB: GLenum = 0x00000001;
const WGL_CONTEXT_COMPATIBILITY_PROFILE_BIT_ARB: GLenum = 0x00000002;

pub(crate) const HIDDEN_WINDOW_SIZE: c_int = 16;

const INTEL_PCI_ID: u32 = 0x8086;

struct SendableHWND(HWND);

unsafe impl Send for SendableHWND {}

/// A thread-local handle to a device.
///
/// Devices contain most of the relevant surface management methods.
#[allow(dead_code)]
pub struct WglDevice {
    pub(crate) adapter: WglAdapter,
    pub(crate) d3d11_device: ID3D11Device,
    pub(crate) d3d11_device_context: ID3D11DeviceContext,
    pub(crate) gl_dx_interop_device: HANDLE,
    pub(crate) hidden_window: HiddenWindow,
}

/// Wraps a Direct3D 11 device and its associated GL/DX interop device.
#[derive(Clone)]
pub struct NativeDevice {
    /// The Direct3D 11 device.
    pub d3d11_device: ID3D11Device,

    /// The corresponding GL/DX interop device.
    ///
    /// The handle can be created by calling `wglDXOpenDeviceNV` from the `WGL_NV_DX_interop`
    /// extension.
    pub gl_dx_interop_device: HANDLE,
}

impl Drop for WglDevice {
    fn drop(&mut self) {
        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .unwrap();
        unsafe {
            let _ = (dx_interop_functions.DXCloseDeviceNV)(self.gl_dx_interop_device);
        }
    }
}

impl WglDevice {
    pub(crate) fn new(adapter: &WglAdapter) -> Result<WglDevice, Error> {
        adapter.set_exported_variables();

        let dx_interop_functions = match WGL_EXTENSION_FUNCTIONS.dx_interop_functions {
            Some(ref dx_interop_functions) => dx_interop_functions,
            None => return Err(Error::RequiredExtensionUnavailable),
        };

        unsafe {
            let mut d3d11_device = None;
            let mut d3d11_device_context = None;
            let result = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d11_device),
                None,
                Some(&mut d3d11_device_context),
            );
            let (Ok(()), Some(d3d11_device), Some(d3d11_device_context)) =
                (result, d3d11_device, d3d11_device_context)
            else {
                return Err(Error::DeviceOpenFailed);
            };

            let gl_dx_interop_device = (dx_interop_functions.DXOpenDeviceNV)(d3d11_device.as_raw());
            assert!(!gl_dx_interop_device.is_invalid());

            let hidden_window = HiddenWindow::new();

            Ok(WglDevice {
                adapter: adapter.clone(),
                d3d11_device,
                d3d11_device_context,
                gl_dx_interop_device,
                hidden_window,
            })
        }
    }

    pub(crate) fn from_native_device(native_device: NativeDevice) -> Result<WglDevice, Error> {
        unsafe {
            let d3d11_device = native_device.d3d11_device;
            let dxgi_device: IDXGIDevice = d3d11_device.cast().unwrap();

            // Fetch the DXGI adapter.
            let dxgi_adapter = dxgi_device.GetAdapter().unwrap();

            // Turn that DXGI adapter into a `surfman` adapter.
            let adapter = Adapter::from_dxgi_adapter(&dxgi_adapter);

            // Fetch the device context.
            let d3d11_device_context = d3d11_device.GetImmediateContext().unwrap();

            let gl_dx_interop_device = native_device.gl_dx_interop_device;
            let hidden_window = HiddenWindow::new();

            Ok(WglDevice {
                adapter,
                d3d11_device,
                d3d11_device_context,
                gl_dx_interop_device,
                hidden_window,
            })
        }
    }

    /// Returns the associated Direct3D 11 device and GL/DX interop device handle.
    ///
    /// The reference count on the D3D 11 device is increased before returning.
    #[inline]
    pub fn native_device(&self) -> NativeDevice {
        NativeDevice {
            d3d11_device: self.d3d11_device.clone(),
            gl_dx_interop_device: self.gl_dx_interop_device,
        }
    }

    /// Returns the adapter that this device was created with.
    #[inline]
    pub fn adapter(&self) -> Adapter {
        self.adapter.clone().into()
    }

    /// Returns the OpenGL API flavor that this device supports (OpenGL or OpenGL ES).
    #[inline]
    pub fn gl_api(&self) -> GLApi {
        GLApi::GL
    }

    /// Creates a context descriptor with the given attributes.
    ///
    /// Context descriptors are local to this device.
    #[allow(non_snake_case)]
    pub fn create_context_descriptor(
        &self,
        attributes: &ContextAttributes,
    ) -> Result<ContextDescriptor, Error> {
        let flags = attributes.flags;
        let alpha_bits = if flags.contains(ContextAttributeFlags::ALPHA) {
            8
        } else {
            0
        };
        let depth_bits = if flags.contains(ContextAttributeFlags::DEPTH) {
            24
        } else {
            0
        };
        let stencil_bits = if flags.contains(ContextAttributeFlags::STENCIL) {
            8
        } else {
            0
        };
        let compatibility_profile = flags.contains(ContextAttributeFlags::COMPATIBILITY_PROFILE);

        let attrib_i_list = [
            WGL_DRAW_TO_WINDOW_ARB as c_int,
            gl::TRUE as c_int,
            WGL_SUPPORT_OPENGL_ARB as c_int,
            gl::TRUE as c_int,
            WGL_DOUBLE_BUFFER_ARB as c_int,
            gl::TRUE as c_int,
            WGL_PIXEL_TYPE_ARB as c_int,
            WGL_TYPE_RGBA_ARB as c_int,
            WGL_ACCELERATION_ARB as c_int,
            WGL_FULL_ACCELERATION_ARB as c_int,
            WGL_COLOR_BITS_ARB as c_int,
            32,
            WGL_ALPHA_BITS_ARB as c_int,
            alpha_bits,
            WGL_DEPTH_BITS_ARB as c_int,
            depth_bits,
            WGL_STENCIL_BITS_ARB as c_int,
            stencil_bits,
            0,
        ];

        let wglChoosePixelFormatARB = match WGL_EXTENSION_FUNCTIONS.pixel_format_functions {
            None => return Err(Error::RequiredExtensionUnavailable),
            Some(ref pixel_format_functions) => pixel_format_functions.ChoosePixelFormatARB,
        };

        let hidden_window_dc = self.hidden_window.get_dc();
        unsafe {
            let (mut pixel_format, mut pixel_format_count) = (0, 0);
            let ok = wglChoosePixelFormatARB(
                hidden_window_dc.dc,
                attrib_i_list.as_ptr(),
                ptr::null(),
                1,
                &mut pixel_format,
                &mut pixel_format_count,
            );
            if !ok.as_bool() {
                return Err(Error::PixelFormatSelectionFailed(WindowingApiError::Failed));
            }
            if pixel_format_count == 0 {
                return Err(Error::NoPixelFormatFound);
            }

            Ok(WglContextDescriptor {
                pixel_format,
                gl_version: attributes.version,
                compatibility_profile,
            }
            .into())
        }
    }

    /// Creates a new OpenGL context.
    ///
    /// The context initially has no surface attached. Until a surface is bound to it, rendering
    /// commands will fail or have no effect.
    #[allow(non_snake_case)]
    pub fn create_context(
        &self,
        descriptor: &ContextDescriptor,
        share_with: Option<&Context>,
    ) -> Result<Context, Error> {
        let share_with = share_with.map(Context::wgl).transpose()?;
        let wglCreateContextAttribsARB = match WGL_EXTENSION_FUNCTIONS.CreateContextAttribsARB {
            None => return Err(Error::RequiredExtensionUnavailable),
            Some(wglCreateContextAttribsARB) => wglCreateContextAttribsARB,
        };

        let mut next_context_id = CREATE_CONTEXT_MUTEX.lock().unwrap();
        let descriptor = descriptor.wgl()?;
        unsafe {
            let (glrc, gl);

            // Get a suitable DC.
            let hidden_window = HiddenWindow::new();

            {
                // Set the pixel format on the hidden window DC.
                let hidden_window_dc = hidden_window.get_dc();
                let dc = hidden_window_dc.dc;
                set_dc_pixel_format(dc, descriptor.pixel_format);

                // Make the context.
                let profile_mask = if descriptor.compatibility_profile {
                    WGL_CONTEXT_COMPATIBILITY_PROFILE_BIT_ARB
                } else {
                    WGL_CONTEXT_CORE_PROFILE_BIT_ARB
                };
                let wgl_attributes = [
                    WGL_CONTEXT_MAJOR_VERSION_ARB as c_int,
                    descriptor.gl_version.major as c_int,
                    WGL_CONTEXT_MINOR_VERSION_ARB as c_int,
                    descriptor.gl_version.minor as c_int,
                    WGL_CONTEXT_PROFILE_MASK_ARB as c_int,
                    profile_mask as c_int,
                    0,
                ];
                glrc = wglCreateContextAttribsARB(
                    dc,
                    share_with.map_or(HGLRC::default(), |ctx| ctx.glrc),
                    wgl_attributes.as_ptr(),
                );
                if glrc.is_invalid() {
                    return Err(Error::ContextCreationFailed(WindowingApiError::Failed));
                }

                // Temporarily make the context current.
                let _guard = CurrentContextGuard::new();
                if wglMakeCurrent(dc, glrc).is_err() {
                    let _ = wglDeleteContext(glrc);
                    return Err(Error::MakeCurrentFailed(WindowingApiError::Failed));
                }

                // Load the GL functions.
                gl = Gl::from_loader_function(get_proc_address);
            }

            // Create the initial context.
            let context = WglContext {
                glrc,
                id: *next_context_id,
                gl,
                hidden_window: Some(hidden_window),
                framebuffer: Framebuffer::None,
                status: ContextStatus::Owned,
            };
            next_context_id.0 += 1;
            Ok(context.into())
        }
    }

    /// Wraps an `HGLRC` in a `surfman` context and returns it.
    ///
    /// The `HGLRC` is not retained, as there is no way to do this in the Win32 API. Therefore, it
    /// is the caller's responsibility to make sure the OpenGL context is not destroyed before this
    /// `Context` is.
    pub unsafe fn create_context_from_native_context(
        &self,
        native_context: NativeContext,
    ) -> Result<Context, Error> {
        let mut next_context_id = CREATE_CONTEXT_MUTEX.lock().unwrap();
        let hidden_window = HiddenWindow::new();

        // Load the GL functions.
        let gl = {
            let hidden_window_dc = hidden_window.get_dc();
            let dc = hidden_window_dc.dc;
            // `wglMakeCurrent` needs the DC to have the context's pixel format.
            if wglGetCurrentContext() == native_context.0 {
                set_dc_pixel_format(dc, GetPixelFormat(wglGetCurrentDC()));
            }
            let _guard = CurrentContextGuard::new();
            wglMakeCurrent(dc, native_context.0).unwrap();
            Gl::from_loader_function(get_proc_address)
        };

        let context = WglContext {
            glrc: native_context.0,
            id: *next_context_id,
            gl,
            hidden_window: Some(hidden_window),
            framebuffer: Framebuffer::External(()),
            status: ContextStatus::Referenced,
        };
        next_context_id.0 += 1;
        Ok(context.into())
    }

    /// Destroys a context.
    ///
    /// The context must have been created on this device.
    pub fn destroy_context(&self, context: &mut Context) -> Result<(), Error> {
        if let Ok(Some(mut surface)) = self.unbind_surface_from_context(context) {
            self.destroy_surface(context, &mut surface)?;
        }

        let context: &mut WglContext = context.try_into()?;
        if context.status == ContextStatus::Destroyed {
            return Ok(());
        }

        unsafe {
            if wglGetCurrentContext() == context.glrc {
                let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            }

            if context.status == ContextStatus::Owned {
                let _ = wglDeleteContext(context.glrc);
            }
        }

        context.glrc = HGLRC::default();
        context.status = ContextStatus::Destroyed;
        Ok(())
    }

    /// Returns the descriptor that this context was created with.
    pub fn context_descriptor(&self, context: &Context) -> ContextDescriptor {
        let concrete_context = context.wgl().expect("Passed incorrect context type");
        unsafe {
            let dc_guard = self.get_context_dc(concrete_context);
            let pixel_format = GetPixelFormat(dc_guard.dc);

            let _guard = self.temporarily_make_context_current(context);
            let gl_version = GLVersion::current(&concrete_context.gl);
            let compatibility_profile =
                current_context_uses_compatibility_profile(&concrete_context.gl);

            WglContextDescriptor {
                pixel_format,
                gl_version,
                compatibility_profile,
            }
            .into()
        }
    }

    /// Returns the attributes that the context descriptor was created with.
    #[allow(non_snake_case)]
    pub fn context_descriptor_attributes(
        &self,
        context_descriptor: &ContextDescriptor,
    ) -> ContextAttributes {
        let wglGetPixelFormatAttribivARB = WGL_EXTENSION_FUNCTIONS
            .pixel_format_functions
            .as_ref()
            .expect(
                "How did you make a context descriptor without \
                                            pixel format extensions?",
            )
            .GetPixelFormatAttribivARB;

        let dc_guard = self.hidden_window.get_dc();
        let context_descriptor = context_descriptor
            .wgl()
            .expect("Passed incompatible context descriptor");

        unsafe {
            let attrib_name_i_list = [
                WGL_ALPHA_BITS_ARB as c_int,
                WGL_DEPTH_BITS_ARB as c_int,
                WGL_STENCIL_BITS_ARB as c_int,
            ];
            let mut attrib_value_i_list = [0; 3];
            let ok = wglGetPixelFormatAttribivARB(
                dc_guard.dc,
                context_descriptor.pixel_format,
                0,
                attrib_name_i_list.len() as u32,
                attrib_name_i_list.as_ptr(),
                attrib_value_i_list.as_mut_ptr(),
            );
            assert!(ok.as_bool());
            let (alpha_bits, depth_bits, stencil_bits) = (
                attrib_value_i_list[0],
                attrib_value_i_list[1],
                attrib_value_i_list[2],
            );

            let mut attributes = ContextAttributes {
                version: context_descriptor.gl_version,
                flags: ContextAttributeFlags::empty(),
            };
            if alpha_bits > 0 {
                attributes.flags.insert(ContextAttributeFlags::ALPHA);
            }
            if depth_bits > 0 {
                attributes.flags.insert(ContextAttributeFlags::DEPTH);
            }
            if stencil_bits > 0 {
                attributes.flags.insert(ContextAttributeFlags::STENCIL);
            }

            attributes
        }
    }

    pub(crate) fn temporarily_bind_framebuffer<'a>(
        &self,
        context: &'a WglContext,
        framebuffer: Option<glow::Framebuffer>,
    ) -> FramebufferGuard<'a> {
        unsafe {
            let guard = FramebufferGuard::new(context);
            context.gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer);
            guard
        }
    }

    pub(crate) fn temporarily_make_context_current(
        &self,
        context: &Context,
    ) -> Result<CurrentContextGuard, Error> {
        let guard = CurrentContextGuard::new();
        self.make_context_current(context)?;
        Ok(guard)
    }

    fn make_context_current_inner(&self, context: &WglContext) -> Result<(), Error> {
        unsafe {
            let dc_guard = self.get_context_dc(context);
            let ok = wglMakeCurrent(dc_guard.dc, context.glrc);
            if ok.is_ok() {
                Ok(())
            } else {
                Err(Error::MakeCurrentFailed(WindowingApiError::Failed))
            }
        }
    }

    /// Makes the context the current OpenGL context for this thread.
    ///
    /// After calling this function, it is valid to use OpenGL rendering commands.
    pub fn make_context_current(&self, context: &Context) -> Result<(), Error> {
        let context = context.wgl()?;
        self.make_context_current_inner(context)
    }

    /// Removes the current OpenGL context from this thread.
    ///
    /// After calling this function, OpenGL rendering commands will fail until a new context is
    /// made current.
    #[inline]
    pub fn make_no_context_current(&self) -> Result<(), Error> {
        unsafe {
            let ok = wglMakeCurrent(HDC::default(), HGLRC::default());
            if ok.is_ok() {
                Ok(())
            } else {
                Err(Error::MakeCurrentFailed(WindowingApiError::Failed))
            }
        }
    }

    /// Fetches the address of an OpenGL function associated with this context.
    ///
    /// OpenGL functions are local to a context. You should not use OpenGL functions on one context
    /// with any other context.
    ///
    /// This method is typically used with a function like `gl::load_with()` from the `gl` crate to
    /// load OpenGL function pointers.
    #[inline]
    pub fn get_proc_address(&self, _: &Context, symbol_name: &str) -> *const c_void {
        get_proc_address(symbol_name)
    }

    #[inline]
    fn context_is_current(&self, context: &WglContext) -> bool {
        unsafe { wglGetCurrentContext() == context.glrc }
    }

    /// See [`crate::Device::bind_surface_to_context`].
    pub fn bind_surface_to_context(
        &self,
        context: &mut Context,
        surface: Surface,
    ) -> Result<Option<Surface>, (Error, Surface)> {
        let context: &mut WglContext = match context.try_into() {
            Ok(context) => context,
            Err(error) => return Err((error, surface)),
        };
        #[allow(unreachable_patterns)]
        let surface = match surface {
            Surface::Window(WindowSurface::Win32(surface)) => WglSurface::Window(surface),
            Surface::Offscreen(OffscreenSurface::Direct3d(surface)) => WglSurface::Buffer(surface),
            surface => return Err((Error::IncompatibleSurface, surface)),
        };

        if context.id != surface.context_id() || !surface.is_wgl() {
            return Err((Error::IncompatibleSurface, surface.into()));
        }
        let previously_bound_surface = match self.unbind_surface_from_context_inner(context) {
            Ok(surface) => surface,
            Err(error) => return Err((error, surface.into())),
        };

        let is_current = self.context_is_current(context);

        self.lock_surface(&surface);
        context.framebuffer = Framebuffer::Surface(surface);

        if is_current {
            // We need to make ourselves current again, because the surface changed.
            drop(self.make_context_current_inner(context));
        }

        Ok(previously_bound_surface)
    }

    /// See [`crate::Device::unbind_surface_from_context`].
    pub fn unbind_surface_from_context(
        &self,
        context: &mut Context,
    ) -> Result<Option<Surface>, Error> {
        self.unbind_surface_from_context_inner(context.try_into()?)
    }

    fn unbind_surface_from_context_inner(
        &self,
        context: &mut WglContext,
    ) -> Result<Option<Surface>, Error> {
        match mem::replace(&mut context.framebuffer, Framebuffer::None) {
            Framebuffer::Surface(surface) => {
                self.unlock_surface(&surface);
                Ok(Some(surface.into()))
            }
            Framebuffer::External(()) => Err(Error::ExternalRenderTarget),
            Framebuffer::None => Ok(None),
        }
    }

    /// Displays the contents of the currently bound surface to the screen, if
    /// it is a widget surface.
    ///
    /// Widget surfaces are internally double-buffered, so changes to them don't
    /// show up in their associated widgets until this method is called.
    pub fn present_bound_surface(&self, context: &mut Context) -> Result<(), Error> {
        let context: &mut WglContext = context.try_into()?;
        match &context.framebuffer {
            Framebuffer::Surface(WglSurface::Window(surface)) => surface.present_wgl(),
            Framebuffer::Surface(WglSurface::Buffer(_)) => Err(Error::NoWidgetAttached),
            _ => Ok(()),
        }
    }

    /// If the currently bound surface is a widget surface, resize it,
    pub fn resize_bound_surface(
        &self,
        context: &mut Context,
        size: Size2D<i32>,
    ) -> Result<(), Error> {
        let context: &mut WglContext = context.try_into()?;
        match &mut context.framebuffer {
            Framebuffer::Surface(WglSurface::Window(surface)) => {
                surface.size = size;
                Ok(())
            }
            Framebuffer::Surface(WglSurface::Buffer(_)) => Err(Error::NoWidgetAttached),
            _ => Ok(()),
        }
    }

    pub(crate) fn get_context_dc<'a>(&self, context: &'a WglContext) -> DCGuard<'a> {
        match &context.framebuffer {
            Framebuffer::Surface(WglSurface::Buffer(_)) => {
                context.hidden_window.as_ref().unwrap().get_dc()
            }
            Framebuffer::Surface(WglSurface::Window(surface)) => {
                let dc = unsafe { GetDC(Some(surface.window)) };
                DCGuard::new(dc, Some(surface.window))
            }
            Framebuffer::External(()) | Framebuffer::None => {
                context.hidden_window.as_ref().unwrap().get_dc()
            }
        }
    }

    /// Returns a unique ID representing a context.
    ///
    /// This ID is unique to all currently-allocated contexts. If you destroy a context and create
    /// a new one, the new context might have the same ID as the destroyed one.
    #[inline]
    pub fn context_id(&self, context: &Context) -> ContextID {
        let context = context.wgl().expect("Passed incorrect context type");
        context.id
    }

    /// Returns various information about the surface attached to a context.
    ///
    /// This includes, most notably, the OpenGL framebuffer object needed to render to the surface.
    pub fn context_surface_info(&self, context: &Context) -> Result<Option<SurfaceInfo>, Error> {
        let context = context.wgl()?;
        match context.framebuffer {
            Framebuffer::None => Ok(None),
            Framebuffer::External(()) => Err(Error::ExternalRenderTarget),
            Framebuffer::Surface(ref surface) => Ok(Some(surface.info())),
        }
    }

    /// Given a context, returns its underlying `HGLRC`.
    #[inline]
    pub fn native_context(&self, context: &Context) -> NativeContext {
        let context = context.wgl().expect("Passed incorrect context type");
        NativeContext(context.glrc)
    }

    /// See [`crate::Device::create_window_surface`].
    pub fn create_window_surface(
        &self,
        context: &Context,
        _: SurfaceAccess,
        window_handle: WindowHandle<'_>,
        _: Size2D<i32>,
    ) -> Result<WindowSurface, Error> {
        let RawWindowHandle::Win32(handle) = window_handle.as_raw() else {
            return Err(Error::IncompatibleSurfaceType);
        };
        self.create_widget_surface(context, HWND(handle.hwnd.get() as *mut c_void))
    }

    /// See [`crate::Device::create_offscreen_surface`].
    pub fn create_offscreen_surface(
        &self,
        context: &Context,
        _: SurfaceAccess,
        size: Size2D<i32>,
    ) -> Result<OffscreenSurface, Error> {
        self.create_generic_surface(context, &size)
    }

    fn create_generic_surface(
        &self,
        context: &Context,
        size: &Size2D<i32>,
    ) -> Result<OffscreenSurface, Error> {
        if WGL_EXTENSION_FUNCTIONS.dx_interop_functions.is_none() {
            return Err(Error::RequiredExtensionUnavailable);
        }

        unsafe {
            let _guard = self.temporarily_make_context_current(context)?;

            // Create the Direct3D 11 texture.
            let d3d11_texture2d_desc = D3D11_TEXTURE2D_DESC {
                Width: size.width as u32,
                Height: size.height as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
            };
            let mut d3d11_texture = None;
            let result = self.d3d11_device.CreateTexture2D(
                &d3d11_texture2d_desc,
                None,
                Some(&mut d3d11_texture),
            );
            let Some(d3d11_texture) = result.ok().and(d3d11_texture) else {
                return Err(Error::SurfaceCreationFailed(WindowingApiError::Failed));
            };

            self.create_surface_from_texture(context, size, d3d11_texture)
                .map(Into::into)
        }
    }

    // Wraps a shareable Direct3D 11 texture in a surface that GL renders to through
    // `WGL_NV_DX_interop`. The context must be current.
    unsafe fn create_surface_from_texture(
        &self,
        context: &Context,
        size: &Size2D<i32>,
        d3d11_texture: ID3D11Texture2D,
    ) -> Result<Direct3dSurface, Error> {
        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .ok_or(Error::RequiredExtensionUnavailable)?;
        // Get the share handle. We'll need it both to bind to GL and to share the texture
        // across contexts.
        let dxgi_share_handle = share_handle(&d3d11_texture)?;

        unsafe {
            // Tell GL about the share handle.
            let ok = (dx_interop_functions.DXSetResourceShareHandleNV)(
                d3d11_texture.as_raw(),
                dxgi_share_handle,
            );
            assert!(ok.as_bool());

            // Make our texture object on the GL side.
            let concrete_context = context.wgl()?;
            let gl_texture = concrete_context.gl.create_texture().unwrap();

            // Bind the GL texture to the D3D11 texture.
            let gl_dx_interop_object = (dx_interop_functions.DXRegisterObjectNV)(
                self.gl_dx_interop_device,
                d3d11_texture.as_raw(),
                gl_texture.0.get(),
                gl::TEXTURE_2D,
                WGL_ACCESS_READ_WRITE_NV,
            );
            // Per the spec, and unlike other HANDLEs, null indicates an error.
            if gl_dx_interop_object.0.is_null() {
                let msg = std::io::Error::last_os_error(); // Equivalent to GetLastError().
                error!(
                    "Unable to share surface between OpenGL and DirectX. OS error '{}'.",
                    msg
                );
                return Err(Error::SurfaceCreationFailed(WindowingApiError::Failed));
            }

            // Build our FBO.
            let gl_framebuffer = concrete_context.gl.create_framebuffer().unwrap();
            let _guard = self.temporarily_bind_framebuffer(concrete_context, Some(gl_framebuffer));

            // Attach the reflected D3D11 texture to that FBO.
            concrete_context.gl.framebuffer_texture_2d(
                gl::FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                SURFACE_GL_TEXTURE_TARGET,
                Some(gl_texture),
                0,
            );

            // Create renderbuffers as appropriate, and attach them.
            let context_descriptor = self.context_descriptor(context);
            let context_attributes = self.context_descriptor_attributes(&context_descriptor);
            let renderbuffers = Renderbuffers::new(&concrete_context.gl, size, &context_attributes);
            renderbuffers.bind_to_current_framebuffer(&concrete_context.gl);

            // FIXME(pcwalton): Do we need to acquire the keyed mutex, or does the GL driver do
            // that?

            Ok(Direct3dSurface {
                size: *size,
                context_id: concrete_context.id,
                share_handle: dxgi_share_handle,
                binding: Direct3dBinding::Wgl(WglBufferBinding {
                    d3d11_texture,
                    gl_dx_interop_object,
                    gl_texture: Some(gl_texture),
                    gl_framebuffer: Some(gl_framebuffer),
                    renderbuffers,
                    destroyed: false,
                }),
            })
        }
    }

    fn create_widget_surface(
        &self,
        context: &Context,
        window_handle: HWND,
    ) -> Result<WindowSurface, Error> {
        let context = context.wgl()?;
        unsafe {
            // Get the bounds of the native HWND.
            let mut widget_rect = RECT::default();
            if GetWindowRect(window_handle, &mut widget_rect).is_err() {
                return Err(Error::InvalidWindow);
            }

            // Set its pixel format.
            {
                let context_dc_guard = self.get_context_dc(context);
                let pixel_format = GetPixelFormat(context_dc_guard.dc);
                let window_dc = GetDC(Some(window_handle));
                set_dc_pixel_format(window_dc, pixel_format);
            }

            Ok(Win32Surface {
                size: Size2D::new(
                    widget_rect.right - widget_rect.left,
                    widget_rect.bottom - widget_rect.top,
                ),
                context_id: context.id,
                window: window_handle,
                binding: Win32Binding::Wgl(WglWindowBinding { destroyed: false }),
            }
            .into())
        }
    }

    /// Destroys a surface.
    ///
    /// The supplied context must be the context the surface is associated with, or this returns
    /// an `IncompatibleSurface` error.
    ///
    /// You must explicitly call this method to dispose of a surface. Otherwise, a panic occurs in
    /// the `drop` method.
    pub fn destroy_window_surface(
        &self,
        context: &mut Context,
        surface: &mut WindowSurface,
    ) -> Result<(), Error> {
        let context_id = context.wgl()?.id;
        let surface: &mut Win32Surface = surface.try_into()?;
        if context_id != surface.context_id {
            return Err(Error::IncompatibleSurface);
        }
        surface.wgl_mut()?.destroyed = true;
        Ok(())
    }

    /// See [`crate::Device::destroy_offscreen_surface`].
    pub fn destroy_offscreen_surface(
        &self,
        context: &mut Context,
        surface: &mut OffscreenSurface,
    ) -> Result<(), Error> {
        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .expect("How did you make a surface without DX interop?");
        let context_id = context.wgl()?.id;
        let surface: &mut Direct3dSurface = surface.try_into()?;
        if context_id != surface.context_id {
            return Err(Error::IncompatibleSurface);
        }
        let binding = surface.wgl_mut()?;

        let _guard = self.temporarily_make_context_current(context)?;
        let context = context.wgl()?;

        binding.renderbuffers.destroy(&context.gl);

        if let Some(framebuffer) = binding.gl_framebuffer.take() {
            gl_utils::destroy_framebuffer(&context.gl, framebuffer);
        }

        if let Some(texture) = binding.gl_texture.take() {
            unsafe { context.gl.delete_texture(texture) };
        }

        let ok = unsafe {
            (dx_interop_functions.DXUnregisterObjectNV)(
                self.gl_dx_interop_device,
                binding.gl_dx_interop_object,
            )
        };
        assert!(ok.as_bool());
        binding.gl_dx_interop_object = INVALID_HANDLE_VALUE;

        binding.destroyed = true;
        Ok(())
    }

    fn destroy_surface(&self, context: &mut Context, surface: &mut Surface) -> Result<(), Error> {
        match surface {
            Surface::Window(surface) => self.destroy_window_surface(context, surface),
            Surface::Offscreen(surface) => self.destroy_offscreen_surface(context, surface),
        }
    }

    /// Creates a surface texture from an existing generic surface for use with the given context.
    ///
    /// The surface texture is local to the supplied context and takes ownership of the surface.
    /// Destroying the surface texture allows you to retrieve the surface again.
    ///
    /// *The supplied context does not have to be the same context that the surface is associated
    /// with.* This allows you to render to a surface in one context and sample from that surface
    /// in another context.
    pub fn create_surface_texture(
        &self,
        context: &mut Context,
        surface: OffscreenSurface,
    ) -> Result<SurfaceTexture, (Error, OffscreenSurface)> {
        let surface: Direct3dSurface = surface.try_into()?;
        let dxgi_share_handle = surface.share_handle;

        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .expect("How did you make a surface without DX interop?");

        let _guard = match self.temporarily_make_context_current(context) {
            Ok(guard) => guard,
            Err(error) => return Err((error, surface.into())),
        };
        let context = match context.wgl() {
            Ok(context) => context,
            Err(error) => return Err((error, surface.into())),
        };

        // Create a new texture wrapping the shared handle.
        let mut local_d3d11_texture: Option<ID3D11Texture2D> = None;
        let result = unsafe {
            self.d3d11_device
                .OpenSharedResource(dxgi_share_handle, &mut local_d3d11_texture)
        };
        let Some(local_d3d11_texture) = result.ok().and(local_d3d11_texture) else {
            return Err((
                Error::SurfaceImportFailed(WindowingApiError::Failed),
                surface.into(),
            ));
        };

        // Make GL aware of the connection between the share handle and the texture.
        let ok = unsafe {
            (dx_interop_functions.DXSetResourceShareHandleNV)(
                local_d3d11_texture.as_raw(),
                dxgi_share_handle,
            )
        };
        assert!(ok.as_bool());

        // Create a GL texture.
        let gl_texture = unsafe { context.gl.create_texture() }.unwrap();

        // Register that texture with GL/DX interop.
        let mut local_gl_dx_interop_object = unsafe {
            (dx_interop_functions.DXRegisterObjectNV)(
                self.gl_dx_interop_device,
                local_d3d11_texture.as_raw(),
                gl_texture.0.get(),
                gl::TEXTURE_2D,
                WGL_ACCESS_READ_ONLY_NV,
            )
        };

        // Lock the texture so that we can use it.
        let ok = unsafe {
            (dx_interop_functions.DXLockObjectsNV)(
                self.gl_dx_interop_device,
                1,
                &mut local_gl_dx_interop_object,
            )
        };
        assert!(ok.as_bool());

        // Initialize the texture, for convenience.
        // FIXME(pcwalton): We should probably reset the bound texture after this.
        let gl = &context.gl;
        unsafe {
            gl.bind_texture(gl::TEXTURE_2D, Some(gl_texture));
            gl.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as GLint);
            gl.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as GLint);
            gl.tex_parameter_i32(
                gl::TEXTURE_2D,
                gl::TEXTURE_WRAP_S,
                gl::CLAMP_TO_EDGE as GLint,
            );
            gl.tex_parameter_i32(
                gl::TEXTURE_2D,
                gl::TEXTURE_WRAP_T,
                gl::CLAMP_TO_EDGE as GLint,
            );
        }

        // Finish up.
        Ok(WglSurfaceTexture {
            surface,
            local_d3d11_texture,
            local_gl_dx_interop_object,
            gl_texture: Some(gl_texture),
            phantom: PhantomData,
        }
        .into())
    }

    /// Destroys a surface texture and returns the underlying surface.
    ///
    /// The supplied context must be the same context the surface texture was created with, or an
    /// `IncompatibleSurfaceTexture` error is returned.
    ///
    /// All surface textures must be explicitly destroyed with this function, or a panic will
    /// occur.
    pub fn destroy_surface_texture(
        &self,
        context: &mut Context,
        surface_texture: SurfaceTexture,
    ) -> Result<OffscreenSurface, (Error, SurfaceTexture)> {
        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .expect("How did you make a surface without DX interop?");

        let _guard = match self.temporarily_make_context_current(context) {
            Ok(guard) => guard,
            Err(error) => return Err((error, surface_texture)),
        };
        let context = match context.wgl() {
            Ok(context) => context,
            Err(error) => return Err((error, surface_texture)),
        };
        let mut surface_texture: WglSurfaceTexture = surface_texture.try_into()?;

        // Unlock the texture.
        let ok = unsafe {
            (dx_interop_functions.DXUnlockObjectsNV)(
                self.gl_dx_interop_device,
                1,
                &mut surface_texture.local_gl_dx_interop_object,
            )
        };
        assert!(ok.as_bool());

        // Unregister the texture from GL/DX interop.
        let ok = unsafe {
            (dx_interop_functions.DXUnregisterObjectNV)(
                self.gl_dx_interop_device,
                surface_texture.local_gl_dx_interop_object,
            )
        };
        assert!(ok.as_bool());
        surface_texture.local_gl_dx_interop_object = INVALID_HANDLE_VALUE;

        // Destroy the GL texture.
        if let Some(texture) = surface_texture.gl_texture.take() {
            unsafe { context.gl.delete_texture(texture) };
        }

        Ok(surface_texture.surface.into())
    }

    pub(crate) fn lock_surface(&self, surface: &WglSurface) {
        let mut gl_dx_interop_object = match surface {
            WglSurface::Buffer(surface) => match surface.wgl() {
                Ok(binding) => binding.gl_dx_interop_object,
                Err(_) => return,
            },
            WglSurface::Window(_) => return,
        };

        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .expect("How did you make a surface without DX interop?");

        let ok = unsafe {
            (dx_interop_functions.DXLockObjectsNV)(
                self.gl_dx_interop_device,
                1,
                &mut gl_dx_interop_object,
            )
        };
        assert!(ok.as_bool());
    }

    pub(crate) fn unlock_surface(&self, surface: &WglSurface) {
        let mut gl_dx_interop_object = match surface {
            WglSurface::Buffer(surface) => match surface.wgl() {
                Ok(binding) => binding.gl_dx_interop_object,
                Err(_) => return,
            },
            WglSurface::Window(_) => return,
        };

        let dx_interop_functions = WGL_EXTENSION_FUNCTIONS
            .dx_interop_functions
            .as_ref()
            .expect("How did you make a surface without DX interop?");

        let ok = unsafe {
            (dx_interop_functions.DXUnlockObjectsNV)(
                self.gl_dx_interop_device,
                1,
                &mut gl_dx_interop_object,
            )
        };
        assert!(ok.as_bool());
    }

    /// Returns a pointer to the underlying surface data for reading or writing by the CPU.
    #[inline]
    pub fn lock_surface_data<'s>(
        &self,
        _surface: &'s mut Surface,
    ) -> Result<SurfaceDataGuard<'s>, Error> {
        Err(Error::Unimplemented)
    }

    /// Returns the OpenGL texture target needed to read from this surface texture.
    ///
    /// This will be `GL_TEXTURE_2D` or `GL_TEXTURE_RECTANGLE`, depending on platform.
    #[inline]
    pub fn surface_gl_texture_target(&self) -> GLenum {
        gl::TEXTURE_2D
    }

    /// Displays the contents of a widget surface on screen.
    ///
    /// Widget surfaces are internally double-buffered, so changes to them don't show up in their
    /// associated widgets until this method is called.
    ///
    /// The supplied context must match the context the surface was created with, or an
    /// `IncompatibleSurface` error is returned.
    pub fn present_surface(&self, _: &Context, surface: &mut WindowSurface) -> Result<(), Error> {
        let surface: &mut Win32Surface = surface.try_into()?;
        surface.present_wgl()
    }

    /// Resizes a widget surface.
    pub fn resize_surface(
        &self,
        _scontext: &Context,
        surface: &mut WindowSurface,
        size: Size2D<i32>,
    ) -> Result<(), Error> {
        let surface: &mut Win32Surface = surface.try_into()?;
        surface.resize(size);
        Ok(())
    }

    /// Returns the OpenGL texture object containing the contents of this surface.
    ///
    /// It is only legal to read from, not write to, this texture object.
    #[inline]
    pub fn surface_texture_object(
        &self,
        surface_texture: &SurfaceTexture,
    ) -> Option<glow::Texture> {
        surface_texture.wgl().ok()?.gl_texture
    }

    /// Creates a buffer surface of the given context that renders into a Direct3D 11 texture.
    pub fn import_buffer_handle(
        &self,
        context: &Context,
        handle: &BufferHandle,
    ) -> Result<OffscreenSurface, Error> {
        let BufferHandle::D3DTexture(texture) = handle;
        let (d3d11_texture, size) =
            open_shared_texture(&self.d3d11_device, share_handle(texture)?)?;
        let _guard = self.temporarily_make_context_current(context)?;
        unsafe { self.create_surface_from_texture(context, &size, d3d11_texture) }.map(Into::into)
    }
}

impl Adapter {
    fn from_dxgi_adapter(dxgi_adapter: &IDXGIAdapter) -> WglAdapter {
        unsafe {
            let adapter_desc = dxgi_adapter.GetDesc().unwrap();

            let power = if adapter_desc.VendorId == INTEL_PCI_ID {
                PowerPreference::LowPower
            } else {
                PowerPreference::HighPerformance
            };

            WglAdapter::new(AdapterPreferences {
                power,
                ..Default::default()
            })
        }
    }
}

pub(crate) struct HiddenWindow {
    window: HWND,
    join_handle: Option<JoinHandle<()>>,
}

pub(crate) struct DCGuard<'a> {
    pub(crate) dc: HDC,
    window: Option<HWND>,
    phantom: PhantomData<&'a HWND>,
}

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageA(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0));
            if let Some(join_handle) = self.join_handle.take() {
                drop(join_handle.join());
            }
        }
    }
}

impl<'a> Drop for DCGuard<'a> {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            if let Some(window) = self.window {
                ReleaseDC(Some(window), self.dc);
            }
        }
    }
}

impl HiddenWindow {
    pub(crate) fn new() -> HiddenWindow {
        let (sender, receiver) = mpsc::channel();
        let join_handle = thread::spawn(|| HiddenWindow::thread(sender));
        let window = receiver.recv().unwrap().0;
        HiddenWindow {
            window,
            join_handle: Some(join_handle),
        }
    }

    #[inline]
    pub(crate) fn get_dc(&self) -> DCGuard<'_> {
        unsafe { DCGuard::new(GetDC(Some(self.window)), Some(self.window)) }
    }

    // The thread that creates the window for off-screen contexts.
    fn thread(sender: Sender<SendableHWND>) {
        unsafe {
            let instance = GetModuleHandleA(PCSTR::null()).unwrap_or_default();
            let window_class_name = s!("SurfmanHiddenWindow");
            let mut window_class = WNDCLASSA::default();
            if GetClassInfoA(Some(instance.into()), window_class_name, &mut window_class).is_err() {
                window_class = WNDCLASSA {
                    style: CS_OWNDC,
                    lpfnWndProc: Some(hidden_window_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: instance.into(),
                    hIcon: Default::default(),
                    hCursor: Default::default(),
                    hbrBackground: HBRUSH(COLOR_BACKGROUND.0 as *mut c_void),
                    lpszMenuName: PCSTR::null(),
                    lpszClassName: window_class_name,
                };
                let window_class_atom = RegisterClassA(&window_class);
                assert_ne!(window_class_atom, 0);
            }

            let window = CreateWindowExA(
                WINDOW_EX_STYLE(0),
                window_class_name,
                window_class_name,
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                HIDDEN_WINDOW_SIZE,
                HIDDEN_WINDOW_SIZE,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();

            sender.send(SendableHWND(window)).unwrap();

            let mut msg = MSG::default();
            while GetMessageA(&mut msg, Some(window), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageA(&msg);
                if msg.message & 0xffff == WM_CLOSE {
                    break;
                }
            }
        }
    }
}

extern "system" fn hidden_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcA(hwnd, message, wparam, lparam) }
}

impl<'a> DCGuard<'a> {
    pub(crate) fn new(dc: HDC, window: Option<HWND>) -> DCGuard<'a> {
        DCGuard {
            dc,
            window,
            phantom: PhantomData,
        }
    }
}

fn get_proc_address(symbol_name: &str) -> *const c_void {
    unsafe {
        // https://www.khronos.org/opengl/wiki/Load_OpenGL_Functions#Windows
        let symbol_name: CString = CString::new(symbol_name).unwrap();
        let symbol_ptr = symbol_name.as_ptr();
        if let Some(addr) = wglGetProcAddress(PCSTR(symbol_ptr.cast())) {
            return addr as *const c_void;
        }
        OPENGL_LIBRARY.with(|opengl_library| {
            match GetProcAddress(*opengl_library, PCSTR(symbol_ptr.cast())) {
                Some(addr) => addr as *const c_void,
                None => ptr::null(),
            }
        })
    }
}

pub(crate) fn set_dc_pixel_format(dc: HDC, pixel_format: c_int) {
    unsafe {
        let mut pixel_format_descriptor = PIXELFORMATDESCRIPTOR::default();
        let pixel_format_count = DescribePixelFormat(
            dc,
            pixel_format,
            mem::size_of::<PIXELFORMATDESCRIPTOR>() as u32,
            Some(&mut pixel_format_descriptor),
        );
        assert_ne!(pixel_format_count, 0);
        SetPixelFormat(dc, pixel_format, &pixel_format_descriptor).unwrap();
    }
}
