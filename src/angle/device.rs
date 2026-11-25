//! A thread-local handle to the device.

use super::adapter::AngleAdapter;
use crate::angle::context::{AngleContext, NativeContext};
use crate::angle::surface::{
    AngleBufferBinding, AngleSurface, AngleSurfaceTexture, AngleWindowBinding, SurfaceDataGuard,
    Synchronization,
};
use crate::base::egl::context::{self, CurrentContextGuard};
use crate::base::egl::device::EGL_FUNCTIONS;
use crate::base::egl::error::ToWindowingApiError;
use crate::base::egl::ffi::{
    EGL_D3D11_DEVICE_ANGLE, EGL_D3D_TEXTURE_2D_SHARE_HANDLE_ANGLE, EGL_D3D_TEXTURE_ANGLE,
    EGL_DEVICE_EXT, EGL_DXGI_KEYED_MUTEX_ANGLE, EGL_EXTENSION_FUNCTIONS, EGL_NO_DEVICE_EXT,
    EGL_PLATFORM_DEVICE_EXT,
};
use crate::base::egl::surface::ExternalEGLSurfaces;
use crate::context::{ContextID, CREATE_CONTEXT_MUTEX};
use crate::egl::types::{
    EGLAttrib, EGLConfig, EGLDeviceEXT, EGLDisplay, EGLNativeWindowType, EGLSurface, EGLint,
};
use crate::surface::Framebuffer;
use crate::windows::surface::{Direct3dBinding, Direct3dSurface, Win32Binding, Win32Surface};
use crate::{
    egl, gl, Adapter, BufferHandle, Context, ContextAttributes, ContextDescriptor,
    EglContextDescriptor, Error, GLApi, Gl, OffscreenSurface, Surface, SurfaceAccess, SurfaceInfo,
    SurfaceTexture, WindowSurface, WindowingApiError,
};
use euclid::default::Size2D;
use glow::HasContext;
use raw_window_handle::{RawWindowHandle, WindowHandle};
use std::marker::PhantomData;
use std::mem;
use std::os::raw::c_void;
use std::ptr;
use winapi::shared::dxgi::IDXGIDevice;
use winapi::shared::dxgi::IDXGIKeyedMutex;
use winapi::shared::minwindef::UINT;
use winapi::shared::windef::HWND;
use winapi::shared::winerror::{self, S_OK};
use winapi::um::d3d11;
use winapi::um::d3d11::{D3D11CreateDevice, ID3D11Device, D3D11_SDK_VERSION};
use winapi::um::d3dcommon::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_9_3,
};
use winapi::um::handleapi::INVALID_HANDLE_VALUE;
use winapi::um::winbase::INFINITE;
use winapi::Interface;
use wio::com::ComPtr;

const SURFACE_GL_TEXTURE_TARGET: u32 = gl::TEXTURE_2D;

/// A thread-local handle to a device.
///
/// Devices contain most of the relevant surface management methods.
pub struct AngleDevice {
    pub(crate) egl_display: EGLDisplay,
    pub(crate) d3d11_device: ComPtr<ID3D11Device>,
    pub(crate) d3d_driver_type: D3D_DRIVER_TYPE,
    pub(crate) display_is_owned: bool,
}

pub(crate) enum VendorPreference {
    Prefer(UINT),
    Avoid(UINT),
}

/// Wraps a Direct3D 11 device and its associated EGL display.
#[derive(Clone)]
pub struct NativeDevice {
    /// The ANGLE EGL display.
    pub egl_display: EGLDisplay,
    /// The Direct3D 11 device that the ANGLE EGL display was created with.
    pub d3d11_device: *mut ID3D11Device,
    /// The Direct3D driver type that the device was created with.
    pub d3d_driver_type: D3D_DRIVER_TYPE,
}

impl AngleDevice {
    #[allow(non_snake_case)]
    pub(crate) fn new(adapter: &AngleAdapter) -> Result<AngleDevice, Error> {
        let d3d_driver_type = adapter.d3d_driver_type;
        unsafe {
            let mut d3d11_device = ptr::null_mut();
            let mut d3d11_feature_level = 0;
            let d3d11_adapter = if d3d_driver_type == D3D_DRIVER_TYPE_WARP {
                ptr::null_mut()
            } else {
                adapter.dxgi_adapter.as_raw()
            };
            let result = D3D11CreateDevice(
                d3d11_adapter,
                d3d_driver_type,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                D3D11_SDK_VERSION,
                &mut d3d11_device,
                &mut d3d11_feature_level,
                ptr::null_mut(),
            );
            if !winerror::SUCCEEDED(result) {
                return Err(Error::DeviceOpenFailed);
            }
            debug_assert!(d3d11_feature_level >= D3D_FEATURE_LEVEL_9_3);
            let d3d11_device = ComPtr::from_raw(d3d11_device);

            let eglCreateDeviceANGLE = EGL_EXTENSION_FUNCTIONS
                .CreateDeviceANGLE
                .expect("Where's the `EGL_ANGLE_device_creation` extension?");
            let egl_device = eglCreateDeviceANGLE(
                EGL_D3D11_DEVICE_ANGLE as EGLint,
                d3d11_device.as_raw() as *mut c_void,
                ptr::null_mut(),
            );
            assert_ne!(egl_device, EGL_NO_DEVICE_EXT);

            EGL_FUNCTIONS.with(|egl| {
                let attribs = [egl::NONE as EGLAttrib, egl::NONE as EGLAttrib, 0, 0];
                let egl_display = egl.GetPlatformDisplay(
                    EGL_PLATFORM_DEVICE_EXT,
                    egl_device as *mut c_void,
                    &attribs[0],
                );
                assert_ne!(egl_display, egl::NO_DISPLAY);

                // I don't think this should ever fail.
                let (mut major_version, mut minor_version) = (0, 0);
                let result = egl.Initialize(egl_display, &mut major_version, &mut minor_version);
                assert_ne!(result, egl::FALSE);

                Ok(AngleDevice {
                    egl_display,
                    d3d11_device,
                    d3d_driver_type,
                    display_is_owned: true,
                })
            })
        }
    }

    pub(crate) fn from_native_device(native_device: NativeDevice) -> Result<AngleDevice, Error> {
        unsafe {
            (*native_device.d3d11_device).AddRef();
            Ok(AngleDevice {
                egl_display: native_device.egl_display,
                d3d11_device: ComPtr::from_raw(native_device.d3d11_device),
                d3d_driver_type: native_device.d3d_driver_type,
                display_is_owned: false,
            })
        }
    }

    #[allow(non_snake_case)]
    pub(crate) fn from_egl_display(egl_display: EGLDisplay) -> Result<AngleDevice, Error> {
        let eglQueryDisplayAttribEXT = EGL_EXTENSION_FUNCTIONS
            .QueryDisplayAttribEXT
            .expect("Where's the `EGL_EXT_device_query` extension?");
        let eglQueryDeviceAttribEXT = EGL_EXTENSION_FUNCTIONS
            .QueryDeviceAttribEXT
            .expect("Where's the `EGL_EXT_device_query` extension?");
        let mut angle_device: EGLAttrib = 0;
        let result = eglQueryDisplayAttribEXT(
            egl_display,
            EGL_DEVICE_EXT as EGLint,
            &mut angle_device as *mut EGLAttrib,
        );
        if result == egl::FALSE {
            return Err(Error::DeviceOpenFailed);
        }
        let mut device: EGLAttrib = 0;
        let result = eglQueryDeviceAttribEXT(
            angle_device as EGLDeviceEXT,
            EGL_D3D11_DEVICE_ANGLE as EGLint,
            &mut device as *mut EGLAttrib,
        );
        if result == egl::FALSE {
            return Err(Error::DeviceOpenFailed);
        }
        let d3d11_device = device as *mut ID3D11Device;

        unsafe {
            (*d3d11_device).AddRef();
            Ok(AngleDevice {
                egl_display: egl_display,
                d3d11_device: ComPtr::from_raw(d3d11_device),
                d3d_driver_type: D3D_DRIVER_TYPE_UNKNOWN,
                display_is_owned: false,
            })
        }
    }

    /// Returns the adapter that this device was created with.
    pub fn adapter(&self) -> Adapter {
        unsafe {
            let mut dxgi_device: *mut IDXGIDevice = ptr::null_mut();
            let result = (*self.d3d11_device).QueryInterface(
                &IDXGIDevice::uuidof(),
                &mut dxgi_device as *mut *mut IDXGIDevice as *mut *mut c_void,
            );
            assert!(winerror::SUCCEEDED(result));
            let dxgi_device = ComPtr::from_raw(dxgi_device);

            let mut dxgi_adapter = ptr::null_mut();
            let result = (*dxgi_device).GetAdapter(&mut dxgi_adapter);
            assert!(winerror::SUCCEEDED(result));
            let dxgi_adapter = ComPtr::from_raw(dxgi_adapter);

            AngleAdapter {
                dxgi_adapter,
                d3d_driver_type: self.d3d_driver_type,
            }
            .into()
        }
    }

    /// Returns the underlying native device type.
    ///
    /// The reference count on the underlying Direct3D device is increased before returning it.
    #[inline]
    pub fn native_device(&self) -> NativeDevice {
        NativeDevice {
            egl_display: self.egl_display,
            d3d11_device: self.d3d11_device.clone().into_raw(),
            d3d_driver_type: self.d3d_driver_type,
        }
    }

    /// Returns the OpenGL API flavor that this device supports (OpenGL or OpenGL ES).
    #[inline]
    pub fn gl_api(&self) -> GLApi {
        GLApi::GLES
    }

    /// Creates a context descriptor with the given attributes.
    ///
    /// Context descriptors are local to this device.
    #[inline]
    pub fn create_context_descriptor(
        &self,
        attributes: &ContextAttributes,
    ) -> Result<ContextDescriptor, Error> {
        unsafe {
            EglContextDescriptor::new(
                self.egl_display,
                attributes,
                &[
                    egl::BIND_TO_TEXTURE_RGBA as EGLint,
                    1 as EGLint,
                    egl::SURFACE_TYPE as EGLint,
                    egl::PBUFFER_BIT as EGLint,
                    egl::RENDERABLE_TYPE as EGLint,
                    context::renderable_type(self.gl_api(), attributes.version),
                ],
            )
            .map(Into::into)
        }
    }

    /// Creates a new OpenGL context.
    ///
    /// The context initially has no surface attached. Until a surface is bound to it, rendering
    /// commands will fail or have no effect.
    pub fn create_context(
        &self,
        descriptor: &ContextDescriptor,
        share_with: Option<&Context>,
    ) -> Result<Context, Error> {
        let share_with = share_with.map(Context::angle).transpose()?;
        let (egl_context, id) = {
            let mut next_context_id_lock = CREATE_CONTEXT_MUTEX.lock().unwrap();
            let egl_context = unsafe {
                context::create_context(
                    self.egl_display,
                    descriptor.egl()?,
                    share_with.map_or(egl::NO_CONTEXT, |ctx| ctx.egl_context),
                    self.gl_api(),
                )?
            };
            next_context_id_lock.0 += 1;
            (egl_context, *next_context_id_lock)
        };

        unsafe {
            EGL_FUNCTIONS.with(|egl| {
                let result = egl.MakeCurrent(
                    self.egl_display,
                    egl::NO_SURFACE,
                    egl::NO_SURFACE,
                    egl_context,
                );
                if result == egl::FALSE {
                    let error = egl.GetError().to_windowing_api_error();
                    egl.DestroyContext(self.egl_display, egl_context);
                    return Err(Error::MakeCurrentFailed(error));
                }
                Ok(())
            })?;
        }

        Ok(AngleContext {
            egl_context,
            id,
            framebuffer: Framebuffer::None,
            context_is_owned: true,
            gl: unsafe { Gl::from_loader_function(context::get_proc_address) },
        }
        .into())
    }

    /// Wraps a native `EGLContext` in a context object.
    ///
    /// The underlying `EGLContext` is not retained, as there is no way to do this in the EGL API.
    /// Therefore, it is the caller's responsibility to keep it alive as long as this `Context`
    /// remains alive.
    pub unsafe fn create_context_from_native_context(
        &self,
        native_context: NativeContext,
    ) -> Result<Context, Error> {
        let mut next_context_id = CREATE_CONTEXT_MUTEX.lock().unwrap();

        // Create the context.
        let context = AngleContext {
            egl_context: native_context.egl_context,
            id: *next_context_id,
            framebuffer: Framebuffer::External(ExternalEGLSurfaces {
                draw: native_context.egl_draw_surface,
                read: native_context.egl_read_surface,
            }),
            context_is_owned: false,
            gl: Gl::from_loader_function(context::get_proc_address),
        };
        next_context_id.0 += 1;

        Ok(context.into())
    }

    /// Destroys a context.
    ///
    /// The context must have been created on this device.
    pub fn destroy_context(&self, context: &mut Context) -> Result<(), Error> {
        if context.angle()?.egl_context == egl::NO_CONTEXT {
            return Ok(());
        }

        if let Ok(Some(mut surface)) = self.unbind_surface_from_context(context) {
            self.destroy_surface(context, &mut surface)?;
        }

        let context: &mut AngleContext = context.try_into()?;
        EGL_FUNCTIONS.with(|egl| unsafe {
            egl.MakeCurrent(
                self.egl_display,
                egl::NO_SURFACE,
                egl::NO_SURFACE,
                egl::NO_CONTEXT,
            );

            if context.context_is_owned {
                let result = egl.DestroyContext(self.egl_display, context.egl_context);
                assert_ne!(result, egl::FALSE);
            }

            context.egl_context = egl::NO_CONTEXT;
        });

        Ok(())
    }

    /// Returns the descriptor that this context was created with.
    pub fn context_descriptor(&self, context: &Context) -> ContextDescriptor {
        let context = context.angle().expect("Passed incorrect context type");
        unsafe {
            EglContextDescriptor::from_egl_context(
                &context.gl,
                self.egl_display,
                context.egl_context,
            )
            .into()
        }
    }

    fn make_context_current_inner(&self, context: &AngleContext) -> Result<(), Error> {
        let (egl_draw_surface, egl_read_surface) = match context.framebuffer {
            Framebuffer::Surface(ref surface) => {
                let egl_surface = surface.egl_surface()?;
                (egl_surface, egl_surface)
            }
            Framebuffer::None => (egl::NO_SURFACE, egl::NO_SURFACE),
            Framebuffer::External(ref surfaces) => (surfaces.draw, surfaces.read),
        };

        EGL_FUNCTIONS.with(|egl| {
            let result = unsafe {
                egl.MakeCurrent(
                    self.egl_display,
                    egl_draw_surface,
                    egl_read_surface,
                    context.egl_context,
                )
            };
            if result == egl::FALSE {
                let err = unsafe { egl.GetError() }.to_windowing_api_error();
                return Err(Error::MakeCurrentFailed(err));
            }
            Ok(())
        })
    }

    /// Makes the context the current OpenGL context for this thread.
    ///
    /// After calling this function, it is valid to use OpenGL rendering commands.
    pub fn make_context_current(&self, context: &Context) -> Result<(), Error> {
        self.make_context_current_inner(context.angle()?)
    }

    /// Removes the current OpenGL context from this thread.
    ///
    /// After calling this function, OpenGL rendering commands will fail until a new context is
    /// made current.
    pub fn make_no_context_current(&self) -> Result<(), Error> {
        unsafe { context::make_no_context_current(self.egl_display) }
    }

    pub(crate) fn temporarily_make_context_current(
        &self,
        context: &AngleContext,
    ) -> Result<CurrentContextGuard, Error> {
        let guard = CurrentContextGuard::new();
        self.make_context_current_inner(context)?;
        Ok(guard)
    }

    pub(crate) fn context_is_current(&self, context: &AngleContext) -> bool {
        EGL_FUNCTIONS.with(|egl| unsafe { egl.GetCurrentContext() == context.egl_context })
    }

    /// Returns the attributes that the context descriptor was created with.
    #[inline]
    pub fn context_descriptor_attributes(
        &self,
        context_descriptor: &ContextDescriptor,
    ) -> ContextAttributes {
        let context_descriptor = context_descriptor
            .egl()
            .expect("Passed incompatible context descriptor");
        unsafe { context_descriptor.attributes(self.egl_display) }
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
        context::get_proc_address(symbol_name)
    }

    #[inline]
    pub(crate) fn context_descriptor_to_egl_config(
        &self,
        context_descriptor: &EglContextDescriptor,
    ) -> EGLConfig {
        unsafe { context::egl_config_from_id(self.egl_display, context_descriptor.egl_config_id) }
    }

    /// See [`crate::Device::bind_surface_to_context`].
    pub fn bind_surface_to_context(
        &self,
        context: &mut Context,
        surface: Surface,
    ) -> Result<Option<Surface>, (Error, Surface)> {
        let context: &mut AngleContext = match context.try_into() {
            Ok(context) => context,
            Err(error) => return Err((error, surface)),
        };
        #[allow(unreachable_patterns)]
        let surface = match surface {
            Surface::Window(WindowSurface::Win32(surface)) => AngleSurface::Window(surface),
            Surface::Offscreen(OffscreenSurface::Direct3d(surface)) => {
                AngleSurface::Buffer(surface)
            }
            surface => return Err((Error::IncompatibleSurface, surface)),
        };
        if context.id != surface.context_id() || surface.egl_surface().is_err() {
            return Err((Error::IncompatibleSurface, surface.into()));
        }
        let previously_bound_surface = match self.unbind_surface_from_context_inner(context) {
            Ok(surface) => surface,
            Err(error) => return Err((error, surface.into())),
        };

        // If the surface is synchronized with GLFinish, then finish.
        // FIXME(pcwalton): Is this necessary and sufficient?
        if let Some(Synchronization::GLFinish) = surface.synchronization() {
            if let Ok(_guard) = self.temporarily_make_context_current(context) {
                unsafe {
                    context.gl.finish();
                }
            }
        }

        let is_current = self.context_is_current(context);

        if let Some(Synchronization::KeyedMutex(keyed_mutex)) = surface.synchronization() {
            unsafe {
                let result = keyed_mutex.AcquireSync(0, INFINITE);
                assert_eq!(result, S_OK);
            }
        }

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
        context: &mut AngleContext,
    ) -> Result<Option<Surface>, Error> {
        match context.framebuffer {
            Framebuffer::None => return Ok(None),
            Framebuffer::External(_) => return Err(Error::ExternalRenderTarget),
            Framebuffer::Surface(_) => {}
        }

        let surface = match mem::replace(&mut context.framebuffer, Framebuffer::None) {
            Framebuffer::Surface(surface) => surface,
            Framebuffer::None | Framebuffer::External(_) => unreachable!(),
        };

        if let Some(Synchronization::KeyedMutex(keyed_mutex)) = surface.synchronization() {
            unsafe {
                let result = keyed_mutex.ReleaseSync(0);
                assert_eq!(result, S_OK);
            }
        }

        Ok(Some(surface.into()))
    }

    /// Displays the contents of the currently bound surface to the screen, if
    /// it is a widget surface.
    ///
    /// Widget surfaces are internally double-buffered, so changes to them don't
    /// show up in their associated widgets until this method is called.
    pub fn present_bound_surface(&self, context: &mut Context) -> Result<(), Error> {
        let context: &mut AngleContext = context.try_into()?;
        match &context.framebuffer {
            Framebuffer::Surface(AngleSurface::Window(surface)) => surface.present_angle(self),
            Framebuffer::Surface(AngleSurface::Buffer(_)) => Err(Error::NoWidgetAttached),
            _ => Ok(()),
        }
    }

    /// If the currently bound surface is a widget surface, resize it,
    pub fn resize_bound_surface(
        &self,
        context: &mut Context,
        size: Size2D<i32>,
    ) -> Result<(), Error> {
        let context: &mut AngleContext = context.try_into()?;
        match &mut context.framebuffer {
            Framebuffer::Surface(AngleSurface::Window(surface)) => {
                surface.size = size;
                Ok(())
            }
            Framebuffer::Surface(AngleSurface::Buffer(_)) => Err(Error::NoWidgetAttached),
            _ => Ok(()),
        }
    }

    /// Returns a unique ID representing a context.
    ///
    /// This ID is unique to all currently-allocated contexts. If you destroy a context and create
    /// a new one, the new context might have the same ID as the destroyed one.
    #[inline]
    pub fn context_id(&self, context: &Context) -> ContextID {
        let context = context.angle().expect("Passed incorrect context type");
        context.id
    }

    /// Returns various information about the surface attached to a context.
    ///
    /// This includes, most notably, the OpenGL framebuffer object needed to render to the surface.
    pub fn context_surface_info(&self, context: &Context) -> Result<Option<SurfaceInfo>, Error> {
        let context = context.angle()?;
        match context.framebuffer {
            Framebuffer::None => Ok(None),
            Framebuffer::External(_) => Err(Error::ExternalRenderTarget),
            Framebuffer::Surface(ref surface) => Ok(Some(surface.info())),
        }
    }

    /// Given a context, returns its underlying EGL context and attached surfaces.
    pub fn native_context(&self, context: &Context) -> NativeContext {
        let context = context.angle().expect("Passed incorrect context type");
        let (egl_draw_surface, egl_read_surface) = match context.framebuffer {
            Framebuffer::Surface(ref surface) => {
                let egl_surface = surface.egl_surface().unwrap_or(egl::NO_SURFACE);
                (egl_surface, egl_surface)
            }
            Framebuffer::External(ExternalEGLSurfaces { draw, read }) => (draw, read),
            Framebuffer::None => (egl::NO_SURFACE, egl::NO_SURFACE),
        };

        NativeContext {
            egl_context: context.egl_context,
            egl_draw_surface,
            egl_read_surface,
        }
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
        self.create_hwnd_surface(context, handle.hwnd.get() as HWND)
    }

    /// See [`crate::Device::create_offscreen_surface`].
    pub fn create_offscreen_surface(
        &self,
        context: &Context,
        _: SurfaceAccess,
        size: Size2D<i32>,
    ) -> Result<OffscreenSurface, Error> {
        self.create_pbuffer_surface(context, &size, None)
            .map(OffscreenSurface::from)
    }

    #[allow(non_snake_case)]
    fn create_pbuffer_surface(
        &self,
        context: &Context,
        size: &Size2D<i32>,
        texture: Option<ComPtr<d3d11::ID3D11Texture2D>>,
    ) -> Result<Direct3dSurface, Error> {
        let context_descriptor = self.context_descriptor(context);
        let context_descriptor = context_descriptor.egl()?.clone();
        let egl_config = self.context_descriptor_to_egl_config(&context_descriptor);
        let context = context.angle()?;

        unsafe {
            let attributes = [
                egl::WIDTH as EGLint,
                size.width as EGLint,
                egl::HEIGHT as EGLint,
                size.height as EGLint,
                egl::TEXTURE_FORMAT as EGLint,
                egl::TEXTURE_RGBA as EGLint,
                egl::TEXTURE_TARGET as EGLint,
                egl::TEXTURE_2D as EGLint,
                egl::NONE as EGLint,
                0,
                0,
                0,
            ];

            EGL_FUNCTIONS.with(|egl| {
                let egl_surface = if let Some(ref texture) = texture {
                    let surface = egl.CreatePbufferFromClientBuffer(
                        self.egl_display,
                        EGL_D3D_TEXTURE_ANGLE,
                        texture.as_raw() as *const _,
                        egl_config,
                        attributes.as_ptr(),
                    );
                    assert_ne!(surface, egl::NO_SURFACE);
                    surface
                } else {
                    let surface =
                        egl.CreatePbufferSurface(self.egl_display, egl_config, attributes.as_ptr());
                    assert_ne!(surface, egl::NO_SURFACE);
                    surface
                };

                let eglQuerySurfacePointerANGLE =
                    EGL_EXTENSION_FUNCTIONS.QuerySurfacePointerANGLE.expect(
                        "Where's the `EGL_ANGLE_query_surface_pointer` \
                                                 extension?",
                    );

                let mut share_handle = INVALID_HANDLE_VALUE;
                let result = eglQuerySurfacePointerANGLE(
                    self.egl_display,
                    egl_surface,
                    EGL_D3D_TEXTURE_2D_SHARE_HANDLE_ANGLE as EGLint,
                    &mut share_handle,
                );
                assert_ne!(result, egl::FALSE);
                assert_ne!(share_handle, INVALID_HANDLE_VALUE);

                // `mozangle` builds ANGLE with keyed mutexes for sharing. Use the
                // `EGL_ANGLE_keyed_mutex` extension to fetch the keyed mutex so we can grab it.
                let mut keyed_mutex: *mut IDXGIKeyedMutex = ptr::null_mut();
                let result = eglQuerySurfacePointerANGLE(
                    self.egl_display,
                    egl_surface,
                    EGL_DXGI_KEYED_MUTEX_ANGLE as EGLint,
                    &mut keyed_mutex as *mut *mut IDXGIKeyedMutex as *mut *mut c_void,
                );
                let synchronization = if result != egl::FALSE && !keyed_mutex.is_null() {
                    let keyed_mutex = ComPtr::from_raw(keyed_mutex);
                    keyed_mutex.AddRef();
                    Synchronization::KeyedMutex(keyed_mutex)
                } else if texture.is_none() {
                    Synchronization::GLFinish
                } else {
                    Synchronization::None
                };

                Ok(Direct3dSurface {
                    size: *size,
                    context_id: context.id,
                    share_handle,
                    binding: Direct3dBinding::Angle(AngleBufferBinding {
                        egl_surface,
                        context_descriptor,
                        synchronization,
                        texture,
                    }),
                })
            })
        }
    }

    /// Given a D3D11 texture, create a surface that wraps that texture. This method is unsafe
    /// in that the resulting surface is only valid on the current thread.
    pub unsafe fn create_surface_from_texture(
        &self,
        context: &Context,
        size: &Size2D<i32>,
        texture: ComPtr<d3d11::ID3D11Texture2D>,
    ) -> Result<OffscreenSurface, Error> {
        self.create_pbuffer_surface(context, size, Some(texture))
            .map(OffscreenSurface::from)
    }

    fn create_hwnd_surface(&self, context: &Context, window: HWND) -> Result<WindowSurface, Error> {
        let context_descriptor = self.context_descriptor(context).egl()?.clone();
        let egl_config = self.context_descriptor_to_egl_config(&context_descriptor);
        let context = context.angle()?;

        unsafe {
            EGL_FUNCTIONS.with(|egl| {
                let attributes = [egl::NONE as EGLint];
                let egl_surface = egl.CreateWindowSurface(
                    self.egl_display,
                    egl_config,
                    window as EGLNativeWindowType,
                    attributes.as_ptr(),
                );
                assert_ne!(egl_surface, egl::NO_SURFACE);

                let mut width = 0;
                let mut height = 0;
                egl.QuerySurface(
                    self.egl_display,
                    egl_surface,
                    egl::WIDTH as EGLint,
                    &mut width,
                );
                egl.QuerySurface(
                    self.egl_display,
                    egl_surface,
                    egl::HEIGHT as EGLint,
                    &mut height,
                );
                assert_ne!(width, 0);
                assert_ne!(height, 0);

                Ok(Win32Surface {
                    size: Size2D::new(width, height),
                    context_id: context.id,
                    window,
                    binding: Win32Binding::Angle(AngleWindowBinding { egl_surface }),
                }
                .into())
            })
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
    #[allow(non_snake_case)]
    pub fn create_surface_texture(
        &self,
        context: &mut Context,
        surface: OffscreenSurface,
    ) -> Result<SurfaceTexture, (Error, OffscreenSurface)> {
        let surface: Direct3dSurface = surface.try_into()?;
        let local_egl_config = match surface.angle() {
            Ok(binding) => self.context_descriptor_to_egl_config(&binding.context_descriptor),
            Err(error) => return Err((error, surface.into())),
        };
        let share_handle = surface.share_handle;

        EGL_FUNCTIONS.with(|egl| {
            // First, create an EGL surface local to this thread.
            let pbuffer_attributes = [
                egl::WIDTH as EGLint,
                surface.size.width,
                egl::HEIGHT as EGLint,
                surface.size.height,
                egl::TEXTURE_FORMAT as EGLint,
                egl::TEXTURE_RGBA as EGLint,
                egl::TEXTURE_TARGET as EGLint,
                egl::TEXTURE_2D as EGLint,
                egl::NONE as EGLint,
                0,
                0,
                0,
            ];

            let local_egl_surface = unsafe {
                egl.CreatePbufferFromClientBuffer(
                    self.egl_display,
                    EGL_D3D_TEXTURE_2D_SHARE_HANDLE_ANGLE,
                    share_handle,
                    local_egl_config,
                    pbuffer_attributes.as_ptr(),
                )
            };
            if local_egl_surface == egl::NO_SURFACE {
                let windowing_api_error = unsafe { egl.GetError() }.to_windowing_api_error();
                return Err((
                    Error::SurfaceImportFailed(windowing_api_error),
                    surface.into(),
                ));
            }

            let mut local_keyed_mutex: *mut IDXGIKeyedMutex = ptr::null_mut();
            let eglQuerySurfacePointerANGLE =
                EGL_EXTENSION_FUNCTIONS.QuerySurfacePointerANGLE.unwrap();
            let result = eglQuerySurfacePointerANGLE(
                self.egl_display,
                local_egl_surface,
                EGL_DXGI_KEYED_MUTEX_ANGLE as EGLint,
                &mut local_keyed_mutex as *mut *mut IDXGIKeyedMutex as *mut *mut c_void,
            );
            let local_keyed_mutex = if result != egl::FALSE && !local_keyed_mutex.is_null() {
                let local_keyed_mutex = unsafe { ComPtr::from_raw(local_keyed_mutex) };
                unsafe { local_keyed_mutex.AddRef() };

                let result = unsafe { local_keyed_mutex.AcquireSync(0, INFINITE) };
                assert_eq!(result, S_OK);

                Some(local_keyed_mutex)
            } else {
                None
            };
            self.create_surface_texture_from_local_surface(
                context,
                surface,
                local_egl_surface,
                local_keyed_mutex,
            )
        })
    }

    fn create_surface_texture_from_local_surface(
        &self,
        context: &Context,
        surface: Direct3dSurface,
        local_egl_surface: EGLSurface,
        local_keyed_mutex: Option<ComPtr<IDXGIKeyedMutex>>,
    ) -> Result<SurfaceTexture, (Error, OffscreenSurface)> {
        let context = match context.angle() {
            Ok(context) => context,
            Err(error) => return Err((error, surface.into())),
        };

        EGL_FUNCTIONS.with(|egl| {
            let _guard = self.temporarily_make_context_current(context);

            let gl = &context.gl;
            // Then bind that surface to the texture.
            let texture = unsafe { gl.create_texture() }.unwrap();

            unsafe { gl.bind_texture(gl::TEXTURE_2D, Some(texture)) };
            let bound = unsafe {
                egl.BindTexImage(self.egl_display, local_egl_surface, egl::BACK_BUFFER as _)
            };
            if bound == egl::FALSE {
                let windowing_api_error = unsafe { egl.GetError() }.to_windowing_api_error();
                return Err((
                    Error::SurfaceTextureCreationFailed(windowing_api_error),
                    surface.into(),
                ));
            }

            // Initialize the texture, for convenience.
            unsafe {
                gl.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as _);
                gl.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as _);
                gl.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as _);
                gl.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as _);
                gl.bind_texture(gl::TEXTURE_2D, None);
            }
            debug_assert_eq!(unsafe { gl.get_error() }, gl::NO_ERROR);

            Ok(AngleSurfaceTexture {
                surface,
                local_egl_surface,
                local_keyed_mutex,
                gl_texture: Some(texture),
                phantom: PhantomData,
            }
            .into())
        })
    }

    /// Given a D3D11 texture, create a surface texture that wraps that texture. This method is unsafe
    /// in that the resulting surface is only valid on the current thread, for the lifetime of `texture`.
    /// It is the caller's responsibility to ensure that `texture` is not freed while the `SurfaceTexture` is live.
    pub unsafe fn create_surface_texture_from_texture(
        &self,
        context: &mut Context,
        size: &Size2D<i32>,
        texture: ComPtr<d3d11::ID3D11Texture2D>,
    ) -> Result<SurfaceTexture, Error> {
        let surface = self.create_pbuffer_surface(context, size, Some(texture))?;
        let local_egl_surface = surface.angle()?.egl_surface;
        self.create_surface_texture_from_local_surface(context, surface, local_egl_surface, None)
            .map_err(|(error, surface)| {
                let _ = self.destroy_surface(context, &mut surface.into());
                error
            })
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
        let context_id = context.angle()?.id;
        let surface: &mut Win32Surface = surface.try_into()?;
        let surface_context_id = surface.context_id;
        let egl_surface = &mut surface.angle_mut()?.egl_surface;
        self.destroy_egl_surface(context_id, surface_context_id, egl_surface, None)
    }

    /// See [`crate::Device::destroy_offscreen_surface`].
    pub fn destroy_offscreen_surface(
        &self,
        context: &mut Context,
        surface: &mut OffscreenSurface,
    ) -> Result<(), Error> {
        let context_id = context.angle()?.id;
        let surface: &mut Direct3dSurface = surface.try_into()?;
        let surface_context_id = surface.context_id;
        let AngleBufferBinding {
            egl_surface,
            texture,
            ..
        } = surface.angle_mut()?;
        self.destroy_egl_surface(context_id, surface_context_id, egl_surface, Some(texture))
    }

    fn destroy_surface(&self, context: &mut Context, surface: &mut Surface) -> Result<(), Error> {
        match surface {
            Surface::Window(surface) => self.destroy_window_surface(context, surface),
            Surface::Offscreen(surface) => self.destroy_offscreen_surface(context, surface),
        }
    }

    fn destroy_egl_surface(
        &self,
        context_id: ContextID,
        surface_context_id: ContextID,
        egl_surface: &mut EGLSurface,
        texture: Option<&mut Option<ComPtr<d3d11::ID3D11Texture2D>>>,
    ) -> Result<(), Error> {
        if context_id != surface_context_id {
            return Err(Error::IncompatibleSurface);
        }

        EGL_FUNCTIONS.with(|egl| {
            // If the surface is currently bound, unbind it.
            let bound = unsafe {
                egl.GetCurrentSurface(egl::READ as EGLint) == *egl_surface
                    || egl.GetCurrentSurface(egl::DRAW as EGLint) == *egl_surface
            };
            if bound {
                self.make_no_context_current()?;
            }

            unsafe { egl.DestroySurface(self.egl_display, *egl_surface) };
            *egl_surface = egl::NO_SURFACE;
            if let Some(texture) = texture {
                texture.take();
            }
            Ok(())
        })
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
        let context = match context.angle() {
            Ok(context) => context,
            Err(error) => return Err((error, surface_texture)),
        };
        let mut surface_texture: AngleSurfaceTexture = surface_texture.try_into()?;

        if let Some(texture) = surface_texture.gl_texture.take() {
            unsafe { context.gl.delete_texture(texture) };
        }

        if let Some(ref local_keyed_mutex) = surface_texture.local_keyed_mutex {
            let result = unsafe { local_keyed_mutex.ReleaseSync(0) };
            assert_eq!(result, S_OK);
        }

        EGL_FUNCTIONS.with(|egl| unsafe {
            egl.ReleaseTexImage(
                self.egl_display,
                surface_texture.local_egl_surface,
                egl::BACK_BUFFER as _,
            );
            egl.DestroySurface(self.egl_display, surface_texture.local_egl_surface);
        });

        Ok(surface_texture.surface.into())
    }

    /// Returns the OpenGL texture target needed to read from this surface texture.
    ///
    /// This will be `GL_TEXTURE_2D` or `GL_TEXTURE_RECTANGLE`, depending on platform.
    #[inline]
    pub fn surface_gl_texture_target(&self) -> u32 {
        SURFACE_GL_TEXTURE_TARGET
    }

    /// Returns a pointer to the underlying surface data for reading or writing by the CPU.
    #[inline]
    pub fn lock_surface_data<'s>(
        &self,
        _surface: &'s mut Surface,
    ) -> Result<SurfaceDataGuard<'s>, Error> {
        Err(Error::Unimplemented)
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
        surface.present_angle(self)
    }

    /// Resizes a widget surface.
    pub fn resize_surface(
        &self,
        _context: &Context,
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
        surface_texture.angle().ok()?.gl_texture
    }

    /// Returns the DXGI share handle of the Direct3D 11 texture behind a buffer surface, which
    /// other devices, graphics APIs or processes can open.
    pub fn buffer_handle(&self, surface: &OffscreenSurface) -> Result<BufferHandle, Error> {
        Ok(BufferHandle::D3DTexture(surface.direct3d()?.share_handle))
    }

    /// Creates a buffer surface of the given context that renders into the Direct3D 11 texture
    /// behind a DXGI share handle.
    pub fn import_buffer_handle(
        &self,
        context: &Context,
        handle: &BufferHandle,
    ) -> Result<OffscreenSurface, Error> {
        let BufferHandle::D3DTexture(share_handle) = *handle;
        unsafe {
            let mut texture = ptr::null_mut();
            let result = self.d3d11_device.OpenSharedResource(
                share_handle,
                &d3d11::ID3D11Texture2D::uuidof(),
                &mut texture,
            );
            if !winerror::SUCCEEDED(result) || texture.is_null() {
                return Err(Error::SurfaceImportFailed(WindowingApiError::Failed));
            }
            let texture = ComPtr::from_raw(texture as *mut d3d11::ID3D11Texture2D);
            let mut texture_desc = mem::zeroed();
            texture.GetDesc(&mut texture_desc);
            let size = Size2D::new(texture_desc.Width as i32, texture_desc.Height as i32);
            self.create_pbuffer_surface(context, &size, Some(texture))
                .map(Into::into)
        }
    }
}

impl Drop for AngleDevice {
    fn drop(&mut self) {
        unsafe {
            if self.display_is_owned {
                EGL_FUNCTIONS.with(|egl| {
                    let result = egl.Terminate(self.egl_display);
                    assert_ne!(result, egl::FALSE);
                    self.egl_display = egl::NO_DISPLAY;
                })
            }
        }
    }
}
