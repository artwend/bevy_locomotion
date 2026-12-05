use avian3d::prelude::*;
use bevy::prelude::*;
use bevy_enhanced_input::prelude::*;

use super::audio::*;
use super::crouch::*;
use super::forceslide::*;
use super::input::{
    clear_look_input, handle_crouch_end, handle_crouch_start, handle_jump_end, handle_jump_start,
    handle_look_input, handle_move_end, handle_move_input, handle_sprint_end, handle_sprint_start,
    CrouchAction, CrouchInput, JumpAction, JumpHeld, JumpPressed, LookAction, LookInput,
    MoveAction, MoveInput, SprintAction, SprintInput,
};
use super::jump::*;
use super::ladder::*;
use super::ledge::*;
use super::movement::*;
use super::state::*;
use super::stepup::*;
use crate::camera::{CameraConfig, CameraPitch, CameraYaw, FpsCamera, PitchAngle};

/// Ordered phases of a locomotion step in [`FixedUpdate`].
///
/// Systems that read input and write [`LinearVelocity`] belong to
/// [`LocomotionSet::Intent`]; move-and-slide and the ground state it produces are
/// [`LocomotionSet::Integrate`]; anything that must observe the fresh ground
/// state belongs to [`LocomotionSet::Post`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocomotionSet {
    /// Reads input and writes velocity.
    Intent,
    /// Runs move-and-slide and updates [`Grounded`].
    Integrate,
    /// Reads the state produced by [`LocomotionSet::Integrate`].
    Post,
}

/// Plugin for first-person player controller
pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(
            FixedUpdate,
            (
                LocomotionSet::Intent,
                LocomotionSet::Integrate,
                LocomotionSet::Post,
            )
                .chain(),
        );

        if !app.is_plugin_added::<EnhancedInputPlugin>() {
            app.add_plugins(EnhancedInputPlugin);
        }

        // Register input context for player
        app.add_input_context::<DefaultInputContext>();

        // Audio messages
        app.add_message::<PlayerAudioMessage>();
        app.init_resource::<AudioTracker>();

        // Input observers
        app.add_observer(handle_move_input);
        app.add_observer(handle_move_end);
        app.add_observer(handle_look_input);
        app.add_observer(handle_sprint_start);
        app.add_observer(handle_sprint_end);
        app.add_observer(handle_crouch_start);
        app.add_observer(handle_crouch_end);
        app.add_observer(handle_jump_start);
        app.add_observer(handle_jump_end);

        // Everything that reads input or writes velocity. The virtual character
        // step that consumes the velocity runs after this set, and the feedback
        // systems that read the fresh ground state run after that one.
        app.add_systems(
            FixedUpdate,
            (
                (
                    update_grounded_state,
                    detect_forced_slide,
                    update_sprint_state,
                    update_crouch_state,
                    update_last_slide,
                    detect_ladder,
                    detect_ledge_grab,
                    apply_ledge_grab,
                    animate_ledge_climb,
                    handle_jump,
                )
                    .chain(),
                (
                    variable_jump_height,
                    ground_movement,
                    apply_forced_slide,
                    apply_ladder_movement,
                    apply_step_up,
                    air_movement,
                    apply_slide,
                    apply_gravity,
                    apply_velocity,
                    update_collider_height,
                )
                    .chain(),
            )
                .chain()
                .in_set(LocomotionSet::Intent),
        );

        app.add_systems(
            FixedUpdate,
            (emit_player_audio_messages).in_set(LocomotionSet::Post),
        );

        // Clear look input at end of frame (jump is cleared in FixedUpdate)
        app.add_systems(Last, clear_look_input);
    }
}

/// Spawns the player entity with all required components
pub fn spawn_player(commands: &mut Commands, config: CharacterMovementSettings, position: Vec3) {
    // Spawn yaw entity (rotates on Y axis for left/right look)
    let yaw_entity = commands
        .spawn((
            CameraYaw,
            Transform::from_translation(position),
            Visibility::default(),
        ))
        .id();

    // Spawn pitch entity as child (rotates on X axis for up/down look)
    let pitch_entity = commands
        .spawn((
            CameraPitch,
            PitchAngle::default(),
            CameraConfig::default(),
            Transform::from_translation(Vec3::new(0.0, config.stand_height / 2.0 - 0.1, 0.0)),
            Visibility::default(),
        ))
        .id();

    // Spawn camera as child of pitch
    let camera_entity = commands
        .spawn((
            FpsCamera::default(),
            Camera3d::default(),
            Projection::Perspective(PerspectiveProjection {
                fov: 90.0_f32.to_radians(),
                ..default()
            }),
            Transform::default(),
        ))
        .id();

    // Set up hierarchy: yaw -> pitch -> camera
    commands.entity(yaw_entity).add_child(pitch_entity);
    commands.entity(pitch_entity).add_child(camera_entity);

    // Spawn player body
    let capsule_height = config.stand_height - config.radius * 2.0;

    commands
        .spawn((
            CharacterController,
            config,
            CoyoteTime::default(),
            JumpBuffer::default(),
            AirTime::default(),
            SprintGrace::default(),
            LastSlide::default(),
            LedgeCooldown::default(),
        ))
        .insert((
            // Input state
            MoveInput::default(),
            LookInput::default(),
            SprintInput::default(),
            CrouchInput::default(),
            JumpPressed::default(),
            JumpHeld::default(),
        ))
        .insert((
            Collider::capsule(config.radius, capsule_height),
            CollisionLayers::new(config.player_layer, config.collision_mask),
            TranslationInterpolation,
            Friction::new(0.0),  // No friction - we handle movement ourselves
            Restitution::new(0.0),  // No bounce
            GravityScale(0.0),  // We handle gravity ourselves for more control
        ))
        .insert((
            // Transform
            Transform::from_translation(position),
            Visibility::default(),
        ))
        .insert((
            DefaultInputContext,
            // Input bindings
            actions!(DefaultInputContext[
                (
                    Action::<MoveAction>::new(),
                    bindings![
                        (KeyCode::KeyW, SwizzleAxis::YXZ),
                        (KeyCode::KeyS, SwizzleAxis::YXZ, Negate::all()),
                        KeyCode::KeyD,
                        (KeyCode::KeyA, Negate::all()),
                    ],
                ),
                (
                    Action::<LookAction>::new(),
                    bindings![
                        Binding::mouse_motion(),
                    ],
                ),
                (
                    Action::<JumpAction>::new(),
                    bindings![KeyCode::Space, GamepadButton::South],
                ),
                (
                    Action::<SprintAction>::new(),
                    bindings![KeyCode::ShiftLeft, GamepadButton::LeftTrigger],
                ),
                (
                    Action::<CrouchAction>::new(),
                    bindings![KeyCode::ControlLeft, GamepadButton::RightThumb],
                ),
            ]),
        ));
}
