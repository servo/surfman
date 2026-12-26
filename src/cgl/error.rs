//! Translation of errors from the CGL API to `surfman` errors.

use objc2_open_gl::CGLError;

use crate::WindowingApiError;

pub(crate) trait ToWindowingApiError {
    fn to_windowing_api_error(self) -> WindowingApiError;
}

impl ToWindowingApiError for CGLError {
    fn to_windowing_api_error(self) -> WindowingApiError {
        match self {
            Self::BadAttribute => WindowingApiError::BadAttribute,
            Self::BadProperty => WindowingApiError::BadProperty,
            Self::BadPixelFormat => WindowingApiError::BadPixelFormat,
            Self::BadRendererInfo => WindowingApiError::BadRendererInfo,
            Self::BadContext => WindowingApiError::BadContext,
            Self::BadDrawable => WindowingApiError::BadDrawable,
            Self::BadDisplay => WindowingApiError::BadDisplay,
            Self::BadState => WindowingApiError::BadState,
            Self::BadValue => WindowingApiError::BadValue,
            Self::BadMatch => WindowingApiError::BadMatch,
            Self::BadEnumeration => WindowingApiError::BadEnumeration,
            Self::BadOffScreen => WindowingApiError::BadOffScreen,
            Self::BadFullScreen => WindowingApiError::BadFullScreen,
            Self::BadWindow => WindowingApiError::BadWindow,
            Self::BadAddress => WindowingApiError::BadAddress,
            Self::BadCodeModule => WindowingApiError::BadCodeModule,
            Self::BadAlloc => WindowingApiError::BadAlloc,
            Self::BadConnection => WindowingApiError::BadConnection,
            _ => WindowingApiError::Failed,
        }
    }
}
