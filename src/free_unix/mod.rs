/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Functionality common to Wayland / X11 backends.

pub mod adapter;
pub mod surface;

use crate::info::GLApi;
use std::env;

static FORCE_GLES_ENV_VAR: &str = "SURFMAN_FORCE_GLES";

/// Returns OpenGL ES if `SURFMAN_FORCE_GLES` is set, OpenGL otherwise.
pub(crate) fn gl_api() -> GLApi {
    if env::var(FORCE_GLES_ENV_VAR).is_ok() {
        GLApi::GLES
    } else {
        GLApi::GL
    }
}
