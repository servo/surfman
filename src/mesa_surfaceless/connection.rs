//! Represents a connection to a display server.

use super::device::{NativeDevice, SurfacelessMesaDevice};
use crate::base::egl::device::EGL_FUNCTIONS;
use crate::base::egl::ffi::EGL_PLATFORM_SURFACELESS_MESA;
use crate::egl::types::{EGLAttrib, EGLDisplay};
use crate::free_unix::adapter::FreeUnixAdapter;
use crate::info::GLApi;
use crate::{egl, Adapter, AdapterPreferences};
use crate::{Device, Error};

use std::os::raw::c_void;
use std::sync::Arc;

/// A no-op connection.
#[derive(Clone)]
pub struct SurfacelessMesaConnection {
    pub(crate) native_connection: Arc<NativeConnectionWrapper>,
}

/// Native connections.
#[derive(Clone)]
pub struct NativeConnection(Arc<NativeConnectionWrapper>);

/// Native connections.
pub struct NativeConnectionWrapper {
    pub(crate) egl_display: EGLDisplay,
}

unsafe impl Send for NativeConnectionWrapper {}
unsafe impl Sync for NativeConnectionWrapper {}

impl NativeConnection {
    /// Returns the current native connection, if applicable.
    #[inline]
    pub fn current() -> Result<NativeConnection, Error> {
        let egl_display = EGL_FUNCTIONS.with(|egl| unsafe { egl.GetCurrentDisplay() });
        if egl_display == egl::NO_DISPLAY {
            return Err(Error::NoCurrentConnection);
        }
        Ok(NativeConnection(Arc::new(NativeConnectionWrapper {
            egl_display,
        })))
    }
}

impl SurfacelessMesaConnection {
    /// Opens a surfaceless Mesa display.
    #[inline]
    pub fn new() -> Result<SurfacelessMesaConnection, Error> {
        unsafe {
            EGL_FUNCTIONS.with(|egl| {
                let egl_display_attributes = [egl::NONE as EGLAttrib];
                let egl_display = egl.GetPlatformDisplay(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    egl::DEFAULT_DISPLAY as *mut c_void,
                    egl_display_attributes.as_ptr(),
                );
                if egl_display == egl::NO_DISPLAY {
                    return Err(Error::ConnectionFailed);
                }

                let (mut egl_major_version, mut egl_minor_version) = (0, 0);
                let ok =
                    egl.Initialize(egl_display, &mut egl_major_version, &mut egl_minor_version);
                if ok == egl::FALSE {
                    return Err(Error::ConnectionFailed);
                }

                let native_connection =
                    NativeConnection(Arc::new(NativeConnectionWrapper { egl_display }));

                SurfacelessMesaConnection::from_native_connection(native_connection)
            })
        }
    }

    /// An alias for `Connection::new()`, present for consistency with other backends.
    #[inline]
    pub unsafe fn from_native_connection(
        native_connection: NativeConnection,
    ) -> Result<SurfacelessMesaConnection, Error> {
        Ok(SurfacelessMesaConnection {
            native_connection: native_connection.0,
        })
    }

    /// Returns the underlying native connection.
    #[inline]
    pub fn native_connection(&self) -> NativeConnection {
        NativeConnection(self.native_connection.clone())
    }

    /// Returns the OpenGL API flavor that this connection supports (OpenGL or OpenGL ES).
    #[inline]
    pub fn gl_api(&self) -> GLApi {
        crate::free_unix::gl_api()
    }

    /// Returns an adapter on this system according to the provided preferences.
    #[inline]
    pub fn create_adapter(&self, preferences: AdapterPreferences) -> Result<Adapter, Error> {
        Ok(FreeUnixAdapter::new(preferences).into())
    }

    /// Opens the hardware device corresponding to the given adapter.
    ///
    /// Device handles are local to a single thread.
    #[inline]
    pub fn create_device(&self, adapter: &Adapter) -> Result<Device, Error> {
        SurfacelessMesaDevice::new(self, adapter).map(Device::from)
    }

    /// An alias for `connection.create_device()` with the default adapter.
    #[inline]
    pub unsafe fn create_device_from_native_device(
        &self,
        _: NativeDevice,
    ) -> Result<Device, Error> {
        SurfacelessMesaDevice::new(self, &self.create_adapter(Default::default())?)
            .map(Device::from)
    }

    /// Opens the display connection corresponding to the given `DisplayHandle`.
    pub fn from_display_handle(
        _: raw_window_handle::DisplayHandle,
    ) -> Result<SurfacelessMesaConnection, Error> {
        Err(Error::IncompatibleRawDisplayHandle)
    }
}

#[cfg(test)]
mod tests {
    use super::{NativeConnection, SurfacelessMesaConnection};
    use crate::{ContextAttributeFlags, ContextAttributes, Error, GLVersion};
    use std::thread;

    #[test]
    fn test_connection_from_the_current_display_creates_contexts() {
        // A thread without a current context has no current display.
        thread::spawn(|| {
            assert!(matches!(
                NativeConnection::current(),
                Err(Error::NoCurrentConnection)
            ));
        })
        .join()
        .unwrap();

        let connection = SurfacelessMesaConnection::new().unwrap();
        let adapter = connection.create_adapter(Default::default()).unwrap();
        let device = match connection.create_device(&adapter) {
            Ok(device) => device,
            Err(Error::RequiredExtensionUnavailable) => {
                // Can't run this test on this hardware.
                return;
            }
            Err(error) => panic!("Failed to create device: {error:?}"),
        };
        let descriptor = device
            .create_context_descriptor(&ContextAttributes {
                version: GLVersion::new(3, 0),
                flags: ContextAttributeFlags::empty(),
            })
            .unwrap();
        let mut context = device.create_context(&descriptor, None).unwrap();
        device.make_context_current(&context).unwrap();

        let current_connection = NativeConnection::current().unwrap();
        assert_eq!(
            current_connection.0.egl_display,
            connection.native_connection.egl_display
        );

        // A connection made from the current display creates contexts on it.
        let current_connection =
            unsafe { SurfacelessMesaConnection::from_native_connection(current_connection) }
                .unwrap();
        let other_device = current_connection.create_device(&adapter).unwrap();
        let mut other_context = other_device.create_context(&descriptor, None).unwrap();
        other_device.make_context_current(&other_context).unwrap();

        other_device.destroy_context(&mut other_context).unwrap();
        device.destroy_context(&mut context).unwrap();
    }
}
