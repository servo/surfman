//! Represents a connection to a display server.

use super::device::{AngleMetalDevice, NativeDevice};
use crate::base::egl::device::egl_library_loaded;
use crate::base::io_surface::adapter::AppleAdapter;
use crate::egl::types::EGLDisplay;
use crate::info::GLApi;
use crate::Error;
use crate::{Adapter, AdapterPreferences, Device, PowerPreference, RenderingPreference};

/// A no-op connection.
///
/// Each device opens its own ANGLE display, since ANGLE's Metal backend cannot be used from
/// several threads through the same display.
#[derive(Clone)]
pub struct AngleMetalConnection;

/// An empty placeholder for native connections.
#[derive(Clone)]
pub struct NativeConnection;

impl AngleMetalConnection {
    /// Connects to ANGLE on Metal. Fails if ANGLE's `libEGL.dylib` cannot be loaded.
    #[inline]
    pub fn new() -> Result<AngleMetalConnection, Error> {
        if !egl_library_loaded() {
            return Err(Error::ConnectionFailed);
        }
        Ok(AngleMetalConnection)
    }

    /// An alias for `Connection::new()`, present for consistency with other backends.
    #[inline]
    pub unsafe fn from_native_connection(
        _: NativeConnection,
    ) -> Result<AngleMetalConnection, Error> {
        AngleMetalConnection::new()
    }

    /// Returns the underlying native connection.
    #[inline]
    pub fn native_connection(&self) -> NativeConnection {
        NativeConnection
    }

    /// Returns the OpenGL API flavor that this connection supports (OpenGL or OpenGL ES).
    #[inline]
    pub fn gl_api(&self) -> GLApi {
        GLApi::GLES
    }

    /// Returns an adapter on this system according to the provided preferences. ANGLE renders
    /// with the system's default Metal device whichever is asked for.
    #[inline]
    pub fn create_adapter(&self, preferences: AdapterPreferences) -> Result<Adapter, Error> {
        let is_low_power = matches!(preferences.power, PowerPreference::LowPower)
            || matches!(preferences.rendering, RenderingPreference::Software);
        Ok(AppleAdapter { is_low_power }.into())
    }

    /// Opens the hardware device corresponding to the given adapter.
    ///
    /// Device handles are local to a single thread.
    #[inline]
    pub fn create_device(&self, adapter: &Adapter) -> Result<Device, Error> {
        AngleMetalDevice::new(adapter).map(Device::from)
    }

    /// Wraps an existing ANGLE device.
    #[inline]
    pub unsafe fn create_device_from_native_device(
        &self,
        native_device: NativeDevice,
    ) -> Result<Device, Error> {
        Ok(AngleMetalDevice::from_native_device(native_device).into())
    }

    /// Wraps an ANGLE on Metal `EGLDisplay` the embedder already opened and initialized, which
    /// the device will not terminate.
    #[inline]
    pub unsafe fn create_device_from_egl_display(
        &self,
        egl_display: EGLDisplay,
    ) -> Result<Device, Error> {
        let adapter = self.create_adapter(Default::default())?;
        Ok(AngleMetalDevice::from_native_device(NativeDevice {
            egl_display,
            adapter: adapter.apple()?.clone(),
        })
        .into())
    }

    /// Opens the display connection corresponding to the given `DisplayHandle`.
    pub fn from_display_handle(
        _: raw_window_handle::DisplayHandle,
    ) -> Result<AngleMetalConnection, Error> {
        Err(Error::IncompatibleRawDisplayHandle)
    }
}
