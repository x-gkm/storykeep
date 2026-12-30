//! Keeps the scene smooth: gives up some of its finish where drawing is slow, and spares
//! the browser shaders that would only be used for the first few frames.

use bevy::prelude::*;

use crate::camera::OrbitCamera;

pub struct QualityPlugin;

impl Plugin for QualityPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostStartup, wait_for_light)
            .add_systems(Update, (start_drawing, keep_up));
    }
}

/// Frames before the scene is drawn. Its environment map takes a few to reach the GPU, and
/// without it every material needs another shader, seconds to compile each.
const WAIT: u32 = 5;

fn wait_for_light(mut camera: Single<&mut Camera, With<OrbitCamera>>) {
    camera.is_active = false;
}

fn start_drawing(mut camera: Single<&mut Camera, With<OrbitCamera>>, mut frames: Local<u32>) {
    if *frames <= WAIT {
        *frames += 1;
        if *frames > WAIT {
            camera.is_active = true;
        }
    } else if *frames < WAIT + 4 {
        // The first of these compiles the shaders; only then is there something to see.
        *frames += 1;
        if *frames == WAIT + 4 {
            crate::web::started();
        }
    }
}

/// How the last second or so went.
#[derive(Default)]
struct Pace {
    frames: u32,
    secs: f32,
    /// Slow stretches in a row.
    slow: u32,
    /// What was given up so far.
    step: u32,
}

/// Slower than this on average (48 fps) isn't smooth.
const SLOW: f32 = 1.0 / 48.0;
const STRETCH: f32 = 1.5;

/// While it is slow, gives up smooth edges first, then the lamp's shadow (the soft patch
/// under each box stays). Never takes anything back: it would only go to and fro.
fn keep_up(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut pace: Local<Pace>,
    cameras: Query<Entity, With<Camera3d>>,
    mut lamps: Query<&mut SpotLight>,
) {
    let dt = time.delta_secs();
    // Not drawing slowly: compiling, loading, or a tab in the background.
    if pace.step >= 2 || dt > 0.25 {
        return;
    }
    pace.frames += 1;
    pace.secs += dt;
    if pace.secs < STRETCH {
        return;
    }
    let slow = pace.secs / pace.frames as f32 > SLOW;
    pace.slow = if slow { pace.slow + 1 } else { 0 };
    pace.frames = 0;
    pace.secs = 0.0;
    if pace.slow < 2 {
        return;
    }
    pace.slow = 0;
    pace.step += 1;
    info!("drawing is slow: quality step {}", pace.step);
    if pace.step == 1 {
        for camera in &cameras {
            commands.entity(camera).insert(Msaa::Off);
        }
    } else {
        for mut lamp in &mut lamps {
            lamp.shadow_maps_enabled = false;
        }
    }
}
