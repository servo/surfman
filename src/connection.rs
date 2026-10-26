//! A connection to the display server, which wraps a platform-specific backend connection.

use crate::adapter::AdapterPreferences;
use crate::macros::{dispatch, enum_conversion};
use crate::{Adapter, Device, Error, GLApi};
use raw_window_handle::DisplayHandle;
#[cfg(x11_platform)]
use raw_window_handle::RawDisplayHandle;

#[cfg(all(windows_platform, feature = "sm-angle"))]
use crate::angle::connection::AngleConnection;
#[cfg(angle_metal)]
use crate::angle_metal::connection::AngleMetalConnection;
#[cfg(macos_platform)]
use crate::cgl::connection::CglConnection;
#[cfg(any(android_platform, ohos_platform))]
use crate::hardware_buffer::connection::HardwareBufferConnection;
#[cfg(free_unix)]
use crate::mesa_surfaceless::connection::SurfacelessMesaConnection;
#[cfg(wayland_platform)]
use crate::wayland::connection::WaylandConnection;
#[cfg(wgl)]
use crate::wgl::connection::WglConnection;
#[cfg(x11_platform)]
use crate::x11::connection::X11Connection;

/// A connection to the display server.
#[derive(Clone)]
pub enum Connection {
    /// An ANGLE connection for Windows systems.
    #[cfg(all(windows_platform, feature = "sm-angle"))]
    Angle(AngleConnection),
    /// An ANGLE on Metal connection for macOS systems.
    #[cfg(angle_metal)]
    AngleMetal(AngleMetalConnection),
    /// A connection for Apple systems.
    #[cfg(macos_platform)]
    Cgl(CglConnection),
    /// A hardware buffer connection for OHOS and Android systems.
    #[cfg(any(android_platform, ohos_platform))]
    HardwareBuffer(HardwareBufferConnection),
    /// A surfaceless Mesa connection for X11 / Wayland systems.
    #[cfg(free_unix)]
    SurfacelessMesa(SurfacelessMesaConnection),
    /// A connection to a Wayland server.
    #[cfg(wayland_platform)]
    Wayland(WaylandConnection),
    /// A WGL connection for Windows systems.
    #[cfg(wgl)]
    Wgl(WglConnection),
    /// A connection to an X11 server.
    #[cfg(x11_platform)]
    X11(X11Connection),
}

#[cfg(all(windows_platform, feature = "sm-angle"))]
enum_conversion!(
    Connection,
    Angle,
    AngleConnection,
    angle,
    IncompatibleConnection
);
#[cfg(angle_metal)]
enum_conversion!(
    Connection,
    AngleMetal,
    AngleMetalConnection,
    angle_metal,
    IncompatibleConnection
);
#[cfg(macos_platform)]
enum_conversion!(Connection, Cgl, CglConnection, cgl, IncompatibleConnection);
#[cfg(any(android_platform, ohos_platform))]
enum_conversion!(
    Connection,
    HardwareBuffer,
    HardwareBufferConnection,
    hardware_buffer,
    IncompatibleConnection
);
#[cfg(free_unix)]
enum_conversion!(
    Connection,
    SurfacelessMesa,
    SurfacelessMesaConnection,
    surfaceless_mesa,
    IncompatibleConnection
);
#[cfg(wayland_platform)]
enum_conversion!(
    Connection,
    Wayland,
    WaylandConnection,
    wayland,
    IncompatibleConnection
);
#[cfg(wgl)]
enum_conversion!(Connection, Wgl, WglConnection, wgl, IncompatibleConnection);
#[cfg(x11_platform)]
enum_conversion!(Connection, X11, X11Connection, x11, IncompatibleConnection);

impl Connection {
    /// Connects to the default display with the default backend of the platform. Preference
    /// is given as follows for platforms that support more than one backend:
    ///
    /// - Linux and BSD: Wayland, X11 (if `sm-x11` is enabled), surfaceless Mesa.
    /// - Windows: ANGLE (if `sm-angle` is enabled), WGL (if `sm-wgl` is enabled)
    /// - macOS: ANGLE on Metal (if `sm-angle` is enabled), CGL
    pub fn new() -> Result<Connection, Error> {
        #[cfg(windows_platform)]
        {
            let connection = Err(Error::ConnectionFailed);
            #[cfg(angle)]
            let connection = connection.or_else(|_| AngleConnection::new().map(Into::into));
            #[cfg(wgl)]
            let connection = connection.or_else(|_| WglConnection::new().map(Into::into));
            connection
        }
        #[cfg(macos_platform)]
        {
            let connection = Err(Error::ConnectionFailed);
            #[cfg(angle_metal)]
            let connection = connection.or_else(|_| AngleMetalConnection::new().map(Into::into));
            connection.or_else(|_| CglConnection::new().map(Into::into))
        }
        #[cfg(any(android_platform, ohos_platform))]
        return HardwareBufferConnection::new().map(Into::into);
        #[cfg(free_unix)]
        {
            let connection = WaylandConnection::new().map(Into::into);
            #[cfg(x11_platform)]
            let connection = connection.or_else(|_| X11Connection::new().map(Into::into));
            connection.or_else(|_| SurfacelessMesaConnection::new().map(Into::into))
        }
    }

    /// Opens the display connection corresponding to the given `DisplayHandle`. When more than one
    /// backend is supported, this will examine the type of the handle to return the correct
    /// [`Connection`] type.
    pub fn from_display_handle(handle: DisplayHandle) -> Result<Connection, Error> {
        #[cfg(windows_platform)]
        {
            let connection = Err(Error::ConnectionFailed);
            #[cfg(angle)]
            let connection = connection
                .or_else(|_| AngleConnection::from_display_handle(handle).map(Into::into));
            #[cfg(wgl)]
            let connection =
                connection.or_else(|_| WglConnection::from_display_handle(handle).map(Into::into));
            return connection;
        }
        #[cfg(macos_platform)]
        return CglConnection::from_display_handle(handle).map(Into::into);
        #[cfg(any(android_platform, ohos_platform))]
        return HardwareBufferConnection::from_display_handle(handle).map(Into::into);
        #[cfg(x11_platform)]
        {
            if matches!(
                handle.as_raw(),
                RawDisplayHandle::Xlib(..) | RawDisplayHandle::Xcb(..)
            ) {
                return X11Connection::from_display_handle(handle).map(Into::into);
            }
        }
        #[cfg(free_unix)]
        return WaylandConnection::from_display_handle(handle).map(Into::into);
    }

    /// Returns the OpenGL API flavor that this connection supports (OpenGL or OpenGL ES).
    pub fn gl_api(&self) -> GLApi {
        dispatch!(Connection, self, connection => connection.gl_api())
    }

    /// Returns an adapter on this system according to the provided preferences.
    pub fn create_adapter(&self, preferences: AdapterPreferences) -> Result<Adapter, Error> {
        dispatch!(Connection, self, connection => connection.create_adapter(preferences))
    }

    /// Opens the hardware device corresponding to the given adapter.
    ///
    /// Device handles are local to a single thread.
    pub fn create_device(&self, adapter: &Adapter) -> Result<Device, Error> {
        dispatch!(Connection, self, connection => connection.create_device(adapter))
    }
}

#[cfg(test)]
mod tests {
    use super::Connection;
    use crate::{ContextAttributeFlags, ContextAttributes, Error, GLVersion};

    #[test]
    fn test_default_connection_creates_contexts() {
        let connection = Connection::new().unwrap();
        let adapter = connection.create_adapter(Default::default()).unwrap();
        let device = match connection.create_device(&adapter) {
            Ok(device) => device,
            Err(Error::RequiredExtensionUnavailable) => {
                // Can't run this test on this hardware.
                return;
            }
            Err(err) => panic!("Failed to create device: {:?}", err),
        };
        let descriptor = device
            .create_context_descriptor(&ContextAttributes {
                version: GLVersion::new(3, 0),
                flags: ContextAttributeFlags::empty(),
            })
            .unwrap();
        let mut context = device.create_context(&descriptor, None).unwrap();
        device.make_context_current(&context).unwrap();
        device.destroy_context(&mut context).unwrap();
    }
}
