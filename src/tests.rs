//! Unit tests.

// NB: If you add tests to this file, add them to the Android
// `Java_org_mozilla_surfmanthreadsexample_SurfmanThreadsExampleRenderer_runTests` function in
// `android-example/rust/src/lib.rs` too.

#![allow(missing_docs)]

use super::context::NativeContext;
use super::ConcreteDevice;
use super::Connection;
use crate::{
    gl, Adapter, AdapterPreferences, Context, ContextAttributeFlags, ContextAttributes,
    ContextDescriptor, Device, Error, GLApi, GLVersion, Gl, OffscreenSurface, PowerPreference,
    RenderingPreference, SurfaceAccess, WindowingApiError,
};

use euclid::default::Size2D;
use glow::{Framebuffer, HasContext, PixelPackData, Texture};
use std::sync::mpsc;
use std::thread;

static GL_VERSIONS: [GLVersion; 6] = [
    GLVersion { major: 2, minor: 0 },
    GLVersion { major: 3, minor: 0 },
    GLVersion { major: 3, minor: 1 },
    GLVersion { major: 3, minor: 2 },
    GLVersion { major: 4, minor: 0 },
    GLVersion { major: 4, minor: 1 },
];

static GL_ES_VERSIONS: [GLVersion; 4] = [
    GLVersion { major: 2, minor: 0 },
    GLVersion { major: 3, minor: 0 },
    GLVersion { major: 3, minor: 1 },
    GLVersion { major: 3, minor: 2 },
];

#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_adapter_creation() {
    let connection = Connection::new().unwrap();
    connection.create_adapter(Default::default()).unwrap();
    connection
        .create_adapter(AdapterPreferences {
            power: PowerPreference::LowPower,
            ..Default::default()
        })
        .unwrap();
    connection
        .create_adapter(AdapterPreferences {
            rendering: RenderingPreference::Software,
            ..Default::default()
        })
        .unwrap();
    connection
        .create_adapter(AdapterPreferences {
            rendering: RenderingPreference::Software,
            power: PowerPreference::LowPower,
        })
        .unwrap();
}

#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_device_creation() {
    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    match connection.create_device(&adapter) {
        Ok(_) => {}
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
        }
        Err(err) => panic!("Failed to create device: {:?}", err),
    }
}

#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_device_accessors() {
    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    let device = match connection.create_device(&adapter) {
        Ok(device) => device,
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
            return;
        }
        Err(err) => panic!("Failed to create device: {:?}", err),
    };
    drop(device.adapter());
}

// Tests that all combinations of flags result in the creation of valid context descriptors and
// contexts.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_context_creation() {
    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    let device = match connection.create_device(&adapter) {
        Ok(device) => device,
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
            return;
        }
        Err(err) => panic!("Failed to create device: {:?}", err),
    };

    let gl_api = device.gl_api();
    let versions = match gl_api {
        GLApi::GL => &GL_VERSIONS[..],
        GLApi::GLES => &GL_ES_VERSIONS[..],
    };

    #[cfg(not(angle))]
    let is_angle = false;
    #[cfg(angle)]
    let is_angle = device.angle().is_ok();

    for &version in versions {
        for flag_bits in 0..(ContextAttributeFlags::all().bits() + 1) {
            let flags = ContextAttributeFlags::from_bits_truncate(flag_bits);
            let attributes = ContextAttributes { version, flags };
            let descriptor = match device.create_context_descriptor(&attributes) {
                Ok(descriptor) => descriptor,
                Err(Error::UnsupportedGLProfile) | Err(Error::UnsupportedGLVersion) => {
                    // Nothing we can do about this. Go on to the next one.
                    continue;
                }
                Err(err) => panic!("Context descriptor creation failed: {:?}", err),
            };

            match device.create_context(&descriptor, None) {
                Ok(mut context) => {
                    // Verify that the attributes round-trip.
                    let actual_descriptor = device.context_descriptor(&context);
                    let actual_attributes =
                        device.context_descriptor_attributes(&actual_descriptor);
                    if !actual_attributes.flags.contains(attributes.flags) {
                        device.destroy_context(&mut context).unwrap();
                        panic!(
                            "Expected at least attribute flags {:?} for {:?} {:?} but got \
                                {:?}",
                            attributes.flags, gl_api, version, actual_attributes.flags
                        );
                    }
                    if actual_attributes.version.major < attributes.version.major
                        || (actual_attributes.version.major == attributes.version.major
                            && actual_attributes.version.minor < attributes.version.minor)
                    {
                        device.destroy_context(&mut context).unwrap();
                        panic!(
                            "Expected at least GL version {:?} but got version {:?}",
                            attributes, actual_attributes
                        );
                    }

                    device.destroy_context(&mut context).unwrap();
                }
                Err(Error::ContextCreationFailed(WindowingApiError::BadPixelFormat))
                | Err(Error::ContextCreationFailed(WindowingApiError::BadConfig))
                | Err(Error::ContextCreationFailed(WindowingApiError::BadMatch)) => {
                    // This is OK, as it just means the GL implementation didn't support the
                    // requested GL version.
                }
                Err(error) => {
                    let error =
                        format!("Failed to create context ({version:?}/{flags:?}): {error:?}");

                    // This always fails on ANGLE, so we must ignore the error
                    // when we are that kind of Device.
                    if is_angle
                        && (flags.contains(ContextAttributeFlags::COMPATIBILITY_PROFILE)
                            || version == *GL_ES_VERSIONS.last().unwrap())
                    {
                        println!("{error}");
                    } else {
                        panic!("{error}");
                    }
                }
            }
        }
    }
}

// Tests that newly-created contexts are made current (https://github.com/pcwalton/surfman/issues/7).
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_newly_created_contexts_are_current() {
    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    let mut device = match connection.create_device(&adapter) {
        Ok(device) => device,
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
            return;
        }
        Err(err) => panic!("Failed to create device: {:?}", err),
    };

    let context_descriptor = device
        .create_context_descriptor(&ContextAttributes {
            version: GLVersion::new(3, 0),
            flags: ContextAttributeFlags::empty(),
        })
        .unwrap();

    // Make no context current.
    device.make_no_context_current().unwrap();

    let mut context = device.create_context(&context_descriptor, None).unwrap();
    // This fails if context is not current
    let gl =
        unsafe { Gl::from_loader_function(|symbol| device.get_proc_address(&context, symbol)) };

    unsafe {
        // Make a context current with surface.
        let surface = make_surface(&mut device, &context);
        device
            .bind_surface_to_context(&mut context, surface)
            .unwrap();
        device.make_context_current(&context).unwrap();
        let framebuffer_object = device
            .context_surface_info(&context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);

        // Now that a context is current, GL calls should work.
        clear(&gl, &[0, 255, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&gl), [0, 255, 0, 255]);

        // Remove the surface.
        let mut surface: OffscreenSurface = device
            .unbind_surface_from_context(&mut context)
            .unwrap()
            .unwrap()
            .try_into()
            .unwrap();
        device.make_no_context_current().unwrap();

        // GL calls shouldn't work any longer.
        clear(&gl, &[255, 0, 0, 255]);
        assert_ne!(get_pixel_from_bottom_row(&gl), [255, 0, 0, 255]);

        // Clean up.
        device
            .destroy_offscreen_surface(&mut context, &mut surface)
            .unwrap();
        device.destroy_context(&mut context).unwrap();
    }
}

// Tests a simple case of one context being shared with another.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_context_sharing() {
    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    let device = match connection.create_device(&adapter) {
        Ok(device) => device,
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
            return;
        }
        Err(err) => panic!("Failed to create device: {:?}", err),
    };

    let context_descriptor = device
        .create_context_descriptor(&ContextAttributes {
            version: GLVersion::new(3, 0),
            flags: ContextAttributeFlags::empty(),
        })
        .unwrap();

    let mut parent_context = device.create_context(&context_descriptor, None).unwrap();
    let mut child1_context = device
        .create_context(&context_descriptor, Some(&parent_context))
        .unwrap();
    let mut child2_context = device
        .create_context(&context_descriptor, Some(&parent_context))
        .unwrap();
    let mut child3_context = device
        .create_context(&context_descriptor, Some(&child1_context))
        .unwrap();

    device.destroy_context(&mut child3_context).unwrap();
    device.destroy_context(&mut child2_context).unwrap();
    device.destroy_context(&mut child1_context).unwrap();
    device.destroy_context(&mut parent_context).unwrap();
}

// Tests that generic surfaces can be created.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_generic_surface_creation() {
    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    let device = match connection.create_device(&adapter) {
        Ok(device) => device,
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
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
    let context_id = device.context_id(&context);

    let surfaces: Vec<_> = [
        SurfaceAccess::GPUOnly,
        SurfaceAccess::GPUCPU,
        SurfaceAccess::GPUCPUWriteCombined,
    ]
    .iter()
    .map(|&access| {
        let surface = device
            .create_offscreen_surface(&context, access, Size2D::new(640, 480))
            .unwrap();
        let info = surface.info();
        assert_eq!(info.size, Size2D::new(640, 480));
        assert_eq!(info.context_id, context_id);
        surface
    })
    .collect();

    // Make sure all IDs for extant surfaces are distinct.
    for (surface_index, surface) in surfaces.iter().enumerate() {
        for (other_surface_index, other_surface) in surfaces.iter().enumerate() {
            if surface_index != other_surface_index {
                assert_ne!(surface.info().id, other_surface.info().id);
            }
        }
    }

    for mut surface in surfaces.into_iter() {
        device
            .destroy_offscreen_surface(&mut context, &mut surface)
            .unwrap();
    }

    device.destroy_context(&mut context).unwrap();
}

// Tests that resizing a bound offscreen surface fails and leaves its size alone, since offscreen
// surfaces cannot be resized.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_resize_bound_offscreen_surface() {
    let Some(mut environment) = BasicEnvironment::new() else {
        return;
    };

    match environment
        .device
        .resize_bound_surface(&mut environment.context, Size2D::new(320, 240))
    {
        Err(Error::NoWidgetAttached) => {}
        result => panic!("Expected a `NoWidgetAttached` error, got {result:?}"),
    }
    let info = environment
        .device
        .context_surface_info(&environment.context)
        .unwrap()
        .unwrap();
    assert_eq!(info.size, Size2D::new(640, 480));

    environment
        .device
        .destroy_context(&mut environment.context)
        .unwrap();
}

// Tests that basic GL commands work.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_gl() {
    let mut env = match BasicEnvironment::new() {
        None => return,
        Some(env) => env,
    };

    unsafe {
        // Check basic clear.
        env.gl.clear_color(0.0, 1.0, 0.0, 1.0);
        env.gl.clear(gl::COLOR_BUFFER_BIT);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Check that GL commands don't work after `make_no_context_current()`.
        //
        // The `glGetError()` calls are there to clear any errors.
        env.device.make_no_context_current().unwrap();
        env.gl.clear_color(1.0, 0.0, 0.0, 1.0);
        env.gl.get_error();
        env.gl.clear(gl::COLOR_BUFFER_BIT);
        env.gl.get_error();
        env.device.make_context_current(&env.context).unwrap();

        let framebuffer_object = env
            .device
            .context_surface_info(&env.context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Make sure GL commands don't work when no surface is attached.
        //
        // The `glGetError()` calls are there to clear any errors.
        let green_surface = env
            .device
            .unbind_surface_from_context(&mut env.context)
            .unwrap()
            .unwrap();
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, None);
        env.gl.clear_color(1.0, 0.0, 0.0, 1.0);
        env.gl.get_error();
        env.gl.clear(gl::COLOR_BUFFER_BIT);
        env.gl.get_error();
        env.device
            .bind_surface_to_context(&mut env.context, green_surface)
            .unwrap();
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Make sure GL commands go to the right surface.
        let green_surface = env
            .device
            .unbind_surface_from_context(&mut env.context)
            .unwrap()
            .unwrap();
        let red_surface = make_surface(&mut env.device, &env.context);
        env.device
            .bind_surface_to_context(&mut env.context, red_surface)
            .unwrap();
        let red_framebuffer_object = env
            .device
            .context_surface_info(&env.context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        env.gl
            .bind_framebuffer(gl::FRAMEBUFFER, red_framebuffer_object);
        env.gl.clear_color(1.0, 0.0, 0.0, 1.0);
        env.gl.clear(gl::COLOR_BUFFER_BIT);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let mut red_surface: OffscreenSurface = env
            .device
            .unbind_surface_from_context(&mut env.context)
            .unwrap()
            .unwrap()
            .try_into()
            .unwrap();
        env.device
            .bind_surface_to_context(&mut env.context, green_surface)
            .unwrap();
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Clean up.
        env.device
            .destroy_offscreen_surface(&mut env.context, &mut red_surface)
            .unwrap();
    }

    env.device.destroy_context(&mut env.context).unwrap();
}

#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_surface_texture_blit_framebuffer() {
    let mut env = match BasicEnvironment::new() {
        None => return,
        Some(env) => env,
    };

    unsafe {
        clear(&env.gl, &[0, 255, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        let green_surface = env
            .device
            .unbind_surface_from_context(&mut env.context)
            .unwrap()
            .unwrap();
        let green_surface_texture = env
            .device
            .create_surface_texture(&mut env.context, green_surface.try_into().unwrap())
            .unwrap();

        let main_surface = make_surface(&mut env.device, &env.context);
        env.device
            .bind_surface_to_context(&mut env.context, main_surface)
            .unwrap();

        let main_framebuffer_object = env
            .device
            .context_surface_info(&env.context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        env.gl
            .bind_framebuffer(gl::FRAMEBUFFER, main_framebuffer_object);
        clear(&env.gl, &[255, 0, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let green_framebuffer_object = make_fbo(
            &env.gl,
            env.device.surface_gl_texture_target(),
            env.device.surface_texture_object(&green_surface_texture),
        );

        // Blit to main framebuffer.
        blit_fbo(
            &env.gl,
            main_framebuffer_object,
            Some(green_framebuffer_object),
        );
        env.gl
            .bind_framebuffer(gl::FRAMEBUFFER, main_framebuffer_object);
        check_gl(&env.gl);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Clean up.
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, None);
        check_gl(&env.gl);
        env.gl.delete_framebuffer(green_framebuffer_object);

        let mut green_surface = env
            .device
            .destroy_surface_texture(&mut env.context, green_surface_texture)
            .unwrap();
        env.device
            .destroy_offscreen_surface(&mut env.context, &mut green_surface)
            .unwrap();
        env.device.destroy_context(&mut env.context).unwrap();
    }
}

// This test is currently disabled due to: #349
#[ignore]
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_cross_device_surface_texture_blit_framebuffer() {
    let mut env = match BasicEnvironment::new() {
        None => return,
        Some(env) => env,
    };

    let mut other_device = env.connection.create_device(&env.adapter).unwrap();

    unsafe {
        clear(&env.gl, &[255, 0, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let mut other_context = other_device
            .create_context(&env.context_descriptor, None)
            .unwrap();
        let other_surface = make_surface(&mut other_device, &other_context);
        other_device
            .bind_surface_to_context(&mut other_context, other_surface)
            .unwrap();
        other_device.make_context_current(&other_context).unwrap();
        bind_context_fbo(&env.gl, &other_device, &other_context);

        clear(&env.gl, &[0, 255, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        let green_surface = other_device
            .unbind_surface_from_context(&mut other_context)
            .unwrap()
            .unwrap();
        let green_surface_texture = env
            .device
            .create_surface_texture(&mut env.context, green_surface.try_into().unwrap())
            .unwrap();

        env.device.make_context_current(&env.context).unwrap();
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let green_framebuffer_object = make_fbo(
            &env.gl,
            env.device.surface_gl_texture_target(),
            env.device.surface_texture_object(&green_surface_texture),
        );

        // Blit to main framebuffer.
        blit_fbo(
            &env.gl,
            context_fbo(&env.device, &env.context),
            Some(green_framebuffer_object),
        );
        bind_context_fbo(&env.gl, &env.device, &env.context);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Clean up.
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, None);
        check_gl(&env.gl);
        env.gl.delete_framebuffer(green_framebuffer_object);

        let mut green_surface = env
            .device
            .destroy_surface_texture(&mut env.context, green_surface_texture)
            .unwrap();
        other_device
            .destroy_offscreen_surface(&mut other_context, &mut green_surface)
            .unwrap();
        other_device.destroy_context(&mut other_context).unwrap();
        env.device.destroy_context(&mut env.context).unwrap();
    }
}

#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_cross_thread_surface_texture_blit_framebuffer() {
    let mut env = match BasicEnvironment::new() {
        None => return,
        Some(env) => env,
    };

    let (to_main_sender, to_main_receiver) = mpsc::channel();
    let (to_worker_sender, to_worker_receiver) = mpsc::channel();

    let other_connection = env.connection.clone();
    let other_adapter = env.adapter.clone();
    let other_context_descriptor = env.context_descriptor.clone();
    let worker_thread = thread::spawn(move || {
        let mut device = other_connection.create_device(&other_adapter).unwrap();
        let mut context = device
            .create_context(&other_context_descriptor, None)
            .unwrap();

        let surface = make_surface(&mut device, &context);
        device
            .bind_surface_to_context(&mut context, surface)
            .unwrap();
        device.make_context_current(&context).unwrap();
        let gl =
            unsafe { Gl::from_loader_function(|symbol| device.get_proc_address(&context, symbol)) };
        bind_context_fbo(&gl, &device, &context);

        clear(&gl, &[0, 255, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&gl), [0, 255, 0, 255]);

        let surface: OffscreenSurface = device
            .unbind_surface_from_context(&mut context)
            .unwrap()
            .unwrap()
            .try_into()
            .unwrap();
        to_main_sender.send(surface).unwrap();

        let mut surface = to_worker_receiver.recv().unwrap();
        device
            .destroy_offscreen_surface(&mut context, &mut surface)
            .unwrap();
        device.destroy_context(&mut context).unwrap();
    });

    unsafe {
        clear(&env.gl, &[255, 0, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let green_surface: OffscreenSurface = to_main_receiver.recv().unwrap();
        let green_surface_texture = env
            .device
            .create_surface_texture(&mut env.context, green_surface)
            .unwrap();

        env.device.make_context_current(&env.context).unwrap();
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let green_framebuffer_object = make_fbo(
            &env.gl,
            env.device.surface_gl_texture_target(),
            env.device.surface_texture_object(&green_surface_texture),
        );

        // Blit to main framebuffer.
        blit_fbo(
            &env.gl,
            context_fbo(&env.device, &env.context),
            Some(green_framebuffer_object),
        );
        bind_context_fbo(&env.gl, &env.device, &env.context);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        // Clean up.
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, None);
        check_gl(&env.gl);
        env.gl.delete_framebuffer(green_framebuffer_object);

        let green_surface = env
            .device
            .destroy_surface_texture(&mut env.context, green_surface_texture)
            .unwrap();
        to_worker_sender.send(green_surface).unwrap();

        env.device.destroy_context(&mut env.context).unwrap();
    }

    worker_thread
        .join()
        .expect("Worker thread should successfully join.");
}

// Tests that surface textures are not upside-down.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_surface_texture_right_side_up() {
    let mut env = match BasicEnvironment::new() {
        None => return,
        Some(env) => env,
    };

    unsafe {
        clear(&env.gl, &[255, 0, 0, 255]);
        clear_bottom_row(&env.gl, &[0, 255, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        let subsurface = env
            .device
            .unbind_surface_from_context(&mut env.context)
            .unwrap()
            .unwrap();
        let subsurface_texture = env
            .device
            .create_surface_texture(&mut env.context, subsurface.try_into().unwrap())
            .unwrap();

        let main_surface = make_surface(&mut env.device, &env.context);
        env.device
            .bind_surface_to_context(&mut env.context, main_surface)
            .unwrap();

        let main_framebuffer_object = env
            .device
            .context_surface_info(&env.context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        env.gl
            .bind_framebuffer(gl::FRAMEBUFFER, main_framebuffer_object);
        clear(&env.gl, &[255, 0, 0, 255]);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [255, 0, 0, 255]);

        let subframebuffer_object = make_fbo(
            &env.gl,
            env.device.surface_gl_texture_target(),
            env.device.surface_texture_object(&subsurface_texture),
        );

        // Blit to main framebuffer.
        blit_fbo(
            &env.gl,
            main_framebuffer_object,
            Some(subframebuffer_object),
        );
        env.gl
            .bind_framebuffer(gl::FRAMEBUFFER, main_framebuffer_object);
        check_gl(&env.gl);
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);
        assert_eq!(
            get_pixel_from_second_from_bottom_row(&env.gl),
            [255, 0, 0, 255]
        );

        // Clean up.
        env.gl.bind_framebuffer(gl::FRAMEBUFFER, None);
        check_gl(&env.gl);
        env.gl.delete_framebuffer(subframebuffer_object);

        let mut subsurface = env
            .device
            .destroy_surface_texture(&mut env.context, subsurface_texture)
            .unwrap();
        env.device
            .destroy_offscreen_surface(&mut env.context, &mut subsurface)
            .unwrap();
        env.device.destroy_context(&mut env.context).unwrap();
    }
}

// Tests that a surface imported from another surface's buffer handle shows its pixels.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_buffer_handle_import() {
    let Some(mut environment) = BasicEnvironment::new() else {
        return;
    };

    unsafe {
        clear(&environment.gl, &[0, 255, 0, 255]);
        environment.gl.finish();

        let green_surface: OffscreenSurface = environment
            .device
            .unbind_surface_from_context(&mut environment.context)
            .unwrap()
            .unwrap()
            .try_into()
            .unwrap();
        let handle = match environment.device.buffer_handle(&green_surface) {
            Ok(handle) => Some(handle),
            Err(Error::RequiredExtensionUnavailable | Error::UnsupportedOnThisPlatform) => None,
            Err(error) => panic!("Failed to export the surface: {error:?}"),
        };

        if let Some(handle) = handle {
            let mut other_context = environment
                .device
                .create_context(&environment.context_descriptor, None)
                .unwrap();
            let imported_surface = environment
                .device
                .import_buffer_handle(&other_context, &handle)
                .unwrap();
            environment
                .device
                .bind_surface_to_context(&mut other_context, imported_surface)
                .unwrap();
            environment
                .device
                .make_context_current(&other_context)
                .unwrap();
            let other_gl = Gl::from_loader_function(|symbol| {
                environment.device.get_proc_address(&other_context, symbol)
            });
            bind_context_fbo(&other_gl, &environment.device, &other_context);
            assert_eq!(get_pixel_from_bottom_row(&other_gl), [0, 255, 0, 255]);

            let mut imported_surface = environment
                .device
                .unbind_surface_from_context(&mut other_context)
                .unwrap()
                .unwrap();
            environment
                .device
                .destroy_surface(&mut other_context, &mut imported_surface)
                .unwrap();
            environment
                .device
                .destroy_context(&mut other_context)
                .unwrap();
        }

        environment
            .device
            .make_context_current(&environment.context)
            .unwrap();
        environment
            .device
            .destroy_surface(&mut environment.context, &mut green_surface.into())
            .unwrap();
        environment
            .device
            .destroy_context(&mut environment.context)
            .unwrap();
    }
}

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_depth_and_stencil() {
    use core::slice;
    use std::ptr::addr_of_mut;

    use glow::PixelPackData;

    let connection = Connection::new().unwrap();
    let adapter = low_power_adapter(&connection);
    let mut device = match connection.create_device(&adapter) {
        Ok(device) => device,
        Err(Error::RequiredExtensionUnavailable) => {
            // Can't run these tests on this hardware.
            return;
        }
        Err(err) => panic!("Failed to create device: {:?}", err),
    };

    // Can't readback from the depth or stencil buffer on OpenGL ES, so just disable this test.
    if device.gl_api() == GLApi::GLES {
        return;
    }

    // Check depth.

    let depth_context_descriptor = device
        .create_context_descriptor(&ContextAttributes {
            version: GLVersion::new(3, 0),
            flags: ContextAttributeFlags::DEPTH,
        })
        .unwrap();

    let mut depth_context = device
        .create_context(&depth_context_descriptor, None)
        .unwrap();
    let depth_surface = make_surface(&mut device, &depth_context);
    device
        .bind_surface_to_context(&mut depth_context, depth_surface)
        .unwrap();
    device.make_context_current(&depth_context).unwrap();

    let gl = unsafe {
        Gl::from_loader_function(|symbol| device.get_proc_address(&depth_context, symbol))
    };

    unsafe {
        let framebuffer_object = device
            .context_surface_info(&depth_context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);
        gl.viewport(0, 0, 640, 480);

        gl.clear_depth(0.5);
        gl.clear(gl::DEPTH_BUFFER_BIT);

        let mut depth_value: f32 = -1.0;
        gl.read_pixels(
            0,
            0,
            1,
            1,
            gl::DEPTH_COMPONENT,
            gl::FLOAT,
            PixelPackData::Slice(Some(slice::from_raw_parts_mut(
                addr_of_mut!(depth_value) as *mut u8,
                size_of_val(&depth_value),
            ))),
        );
        assert!(
            approx_eq(depth_value, 0.5),
            "actual depth value was {}, but expected 0.5",
            depth_value
        );
    }

    device.destroy_context(&mut depth_context).unwrap();

    // Check stencil.

    let stencil_context_descriptor = device
        .create_context_descriptor(&ContextAttributes {
            version: GLVersion::new(3, 0),
            flags: ContextAttributeFlags::STENCIL,
        })
        .unwrap();

    let mut stencil_context = device
        .create_context(&stencil_context_descriptor, None)
        .unwrap();
    let stencil_surface = make_surface(&mut device, &stencil_context);
    device
        .bind_surface_to_context(&mut stencil_context, stencil_surface)
        .unwrap();
    device.make_context_current(&stencil_context).unwrap();

    let gl = unsafe {
        Gl::from_loader_function(|symbol| device.get_proc_address(&stencil_context, symbol))
    };

    unsafe {
        let framebuffer_object = device
            .context_surface_info(&stencil_context)
            .unwrap()
            .unwrap()
            .framebuffer_object;
        gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);
        gl.viewport(0, 0, 640, 480);

        gl.clear_stencil(99);
        gl.clear(gl::STENCIL_BUFFER_BIT);

        let mut stencil_value: u8 = 200;
        gl.read_pixels(
            0,
            0,
            1,
            1,
            gl::STENCIL_INDEX,
            gl::UNSIGNED_BYTE,
            PixelPackData::Slice(Some(slice::from_raw_parts_mut(&mut stencil_value, 1))),
        );
        assert_eq!(stencil_value, 99);
    }

    device.destroy_context(&mut stencil_context).unwrap();
}

// Make sure that the current native context can be fetched and that they can be correctly wrapped
// in `surfman` contexts.
#[cfg_attr(not(feature = "sm-test"), test)]
pub fn test_get_native_context() {
    let mut env = match BasicEnvironment::new() {
        None => return,
        Some(env) => env,
    };

    let native_context = NativeContext::current().unwrap();

    unsafe {
        clear(&env.gl, &[0, 255, 0, 255]);

        let concrete_device: &mut ConcreteDevice = (&mut env.device)
            .try_into()
            .expect("Device should belong to this backend");
        let mut other_context = concrete_device
            .create_context_from_native_context(native_context)
            .unwrap();

        env.device.make_context_current(&other_context).unwrap();
        assert_eq!(get_pixel_from_bottom_row(&env.gl), [0, 255, 0, 255]);

        env.device.destroy_context(&mut other_context).unwrap();
    }

    env.device.destroy_context(&mut env.context).unwrap();
}

fn bind_context_fbo(gl: &Gl, device: &Device, context: &Context) {
    unsafe {
        gl.bind_framebuffer(gl::FRAMEBUFFER, context_fbo(device, context));
        check_gl(gl);
    }
}

fn context_fbo(device: &Device, context: &Context) -> Option<Framebuffer> {
    device
        .context_surface_info(context)
        .unwrap()
        .unwrap()
        .framebuffer_object
}

fn make_surface(device: &mut Device, context: &Context) -> OffscreenSurface {
    device
        .create_offscreen_surface(context, SurfaceAccess::GPUOnly, Size2D::new(640, 480))
        .unwrap()
}

fn blit_fbo(gl: &Gl, dest_fbo: Option<Framebuffer>, src_fbo: Option<Framebuffer>) {
    unsafe {
        gl.bind_framebuffer(gl::DRAW_FRAMEBUFFER, dest_fbo);
        check_gl(gl);
        gl.bind_framebuffer(gl::READ_FRAMEBUFFER, src_fbo);
        check_gl(gl);
        gl.blit_framebuffer(
            0,
            0,
            640,
            480,
            0,
            0,
            640,
            480,
            gl::COLOR_BUFFER_BIT,
            gl::NEAREST,
        );
        check_gl(gl);
    }
}

fn make_fbo(gl: &Gl, texture_target: u32, texture: Option<Texture>) -> Framebuffer {
    unsafe {
        let framebuffer_object = gl.create_framebuffer().unwrap();
        check_gl(gl);
        gl.bind_framebuffer(gl::FRAMEBUFFER, Some(framebuffer_object));
        check_gl(gl);
        gl.framebuffer_texture_2d(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            texture_target,
            texture,
            0,
        );
        check_gl(gl);
        assert_eq!(
            gl.check_framebuffer_status(gl::FRAMEBUFFER),
            gl::FRAMEBUFFER_COMPLETE
        );
        framebuffer_object
    }
}

fn low_power_adapter(connection: &Connection) -> Adapter {
    connection
        .create_adapter(AdapterPreferences {
            power: PowerPreference::LowPower,
            ..Default::default()
        })
        .expect("Could not create low power adapter")
}

struct BasicEnvironment {
    connection: Connection,
    adapter: Adapter,
    device: Device,
    context_descriptor: ContextDescriptor,
    context: Context,
    gl: Gl,
}

impl BasicEnvironment {
    fn new() -> Option<BasicEnvironment> {
        let connection = Connection::new().unwrap();
        let adapter = connection
            .create_adapter(AdapterPreferences {
                power: PowerPreference::LowPower,
                ..Default::default()
            })
            .unwrap();
        let mut device = match connection.create_device(&adapter) {
            Ok(device) => device,
            Err(Error::RequiredExtensionUnavailable) => {
                // Can't run these tests on this hardware.
                return None;
            }
            Err(err) => panic!("Failed to create device: {:?}", err),
        };

        let context_descriptor = device
            .create_context_descriptor(&ContextAttributes {
                version: GLVersion::new(3, 0),
                flags: ContextAttributeFlags::empty(),
            })
            .unwrap();

        let mut context = device.create_context(&context_descriptor, None).unwrap();
        let surface = make_surface(&mut device, &context);
        device
            .bind_surface_to_context(&mut context, surface)
            .unwrap();
        device.make_context_current(&context).unwrap();

        let gl =
            unsafe { Gl::from_loader_function(|symbol| device.get_proc_address(&context, symbol)) };

        unsafe {
            let framebuffer_object = device
                .context_surface_info(&context)
                .unwrap()
                .unwrap()
                .framebuffer_object;
            gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);
            gl.viewport(0, 0, 640, 480);
        }

        Some(BasicEnvironment {
            connection,
            adapter,
            device,
            context_descriptor,
            context,
            gl,
        })
    }
}

fn clear(gl: &Gl, color: &[u8; 4]) {
    unsafe {
        gl.clear_color(
            color[0] as f32 / 255.0,
            color[1] as f32 / 255.0,
            color[2] as f32 / 255.0,
            color[3] as f32 / 255.0,
        );
        gl.clear(gl::COLOR_BUFFER_BIT);
    }
}

fn clear_bottom_row(gl: &Gl, color: &[u8; 4]) {
    unsafe {
        gl.scissor(0, 0, 640, 1);
        gl.enable(gl::SCISSOR_TEST);
        gl.clear_color(
            color[0] as f32 / 255.0,
            color[1] as f32 / 255.0,
            color[2] as f32 / 255.0,
            color[3] as f32 / 255.0,
        );
        gl.clear(gl::COLOR_BUFFER_BIT);
        gl.disable(gl::SCISSOR_TEST);
        gl.scissor(0, 0, 640, 480);
    }
}

fn get_pixel_from_bottom_row(gl: &Gl) -> [u8; 4] {
    unsafe {
        let mut pixel: [u8; 4] = [0; 4];
        gl.read_pixels(
            0,
            0,
            1,
            1,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            PixelPackData::Slice(Some(&mut pixel)),
        );
        pixel
    }
}

fn get_pixel_from_second_from_bottom_row(gl: &Gl) -> [u8; 4] {
    unsafe {
        let mut pixel: [u8; 4] = [0; 4];
        gl.read_pixels(
            0,
            1,
            1,
            1,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            PixelPackData::Slice(Some(&mut pixel)),
        );
        pixel
    }
}

fn check_gl(gl: &Gl) {
    unsafe {
        assert_eq!(gl.get_error(), gl::NO_ERROR);
    }
}

fn approx_eq(a: f32, b: f32) -> bool {
    f32::abs(a - b) < 0.001
}
